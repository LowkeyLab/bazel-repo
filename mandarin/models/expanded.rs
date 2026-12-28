//! A second `MacBERT` encoder trained on all agreed reverse answers.
use super::{Pool, beam, merge_candidates, sentence_scores};
use anyhow::{Context, Result};
use ort::session::Session;
use std::collections::{BTreeMap, HashMap};

pub(super) fn shortlist(pool: &Pool, texts: &[String], values: &[f32]) -> Vec<String> {
    let mut list = pool.reviewed.clone();
    merge_candidates(&mut list, &pool.list_ranked);
    merge_candidates(&mut list, &pool.mask_ranked);
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| values[b].total_cmp(&values[a]));
    let best = values[..pool.mask_ranked.len()]
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let limit = if best < 0.0 {
        48
    } else if best < 2.0 {
        20
    } else {
        8
    };
    for i in order.into_iter().take(limit) {
        merge_candidates(&mut list, &texts[i..=i]);
    }
    if best < 2.0 {
        let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
        raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
        for i in raw.into_iter().take(limit / 2) {
            merge_candidates(&mut list, &pool.candidates[i..=i]);
        }
    }
    list
}

// A weak score can reflect errors in several places. Estimate support
// independently at each offset, then search whole paths instead of
// changing only one syllable or joining two complete halves.
fn propose(
    pool: &Pool,
    input: &str,
    scores: &[f32],
    dictionary: &mandarin::Dictionary,
) -> Result<Vec<String>> {
    let peak = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if peak >= 3.0 {
        return Ok(Vec::new());
    }
    let width = if peak < 0.0 { 256 } else { 64 };
    let seed = pool.reviewed.first().context("Missing prior winner")?;
    let mut columns = vec![BTreeMap::<char, f64>::new(); seed.chars().count()];
    for (text, &score) in pool.shortlist.iter().zip(scores) {
        let weight = (f64::from(score - peak) / 1.5).exp();
        for (column, c) in columns.iter_mut().zip(text.chars()) {
            *column.entry(c).or_default() += weight;
        }
    }
    let alignment = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut offset = 0;
    for unit in alignment.first().context("Missing alignment")? {
        if unit.value.starts_with(super::is_hanzi) {
            let column = columns.get_mut(offset).context("Missing syllable")?;
            for word in dictionary.homophones(unit.source).take(24) {
                if let Some(c) = word.chars().next() {
                    column.entry(c).or_insert(0.025);
                }
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let mut paths = vec![(String::new(), None, 0.0)];
    for column in columns {
        let mut next = Vec::new();
        for (c, mass) in column {
            for (prefix, last, value) in &paths {
                let pair = last.map_or(0.0, |prev| dictionary.pair_support(prev, c));
                next.push((
                    format!("{prefix}{c}"),
                    Some(c),
                    value + 0.6_f64.mul_add(pair, mass.ln()),
                ));
            }
        }
        next.sort_by(|a, b| b.2.total_cmp(&a.2));
        next.truncate(width);
        paths = next;
    }
    Ok(paths
        .into_iter()
        .map(|path| path.0)
        .filter(|text| !pool.candidates.contains(text))
        .collect())
}

// Try the dictionary's most frequent homophone in each context.
// Pair scores can favor a word that crosses a true word boundary.
fn local_edits(pool: &Pool, input: &str, dictionary: &mandarin::Dictionary) -> Result<Vec<String>> {
    let alignment = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut offset = 0;
    let mut common = Vec::new();
    for unit in alignment.first().context("Missing alignment")? {
        if unit.value.starts_with(super::is_hanzi)
            && let Some(c) = dictionary
                .homophones(unit.source)
                .find_map(|s| s.chars().next())
        {
            common.push((offset, c));
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let mut seen = pool
        .candidates
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut edits = Vec::new();
    for text in &pool.candidates {
        let mut chars = text.chars().collect::<Vec<_>>();
        for &(i, c) in &common {
            if i >= chars.len() || chars[i] == c || !super::is_hanzi(chars[i]) {
                continue;
            }
            let old = std::mem::replace(&mut chars[i], c);
            let candidate = chars.iter().collect::<String>();
            chars[i] = old;
            if seen.insert(candidate.clone()) {
                edits.push(candidate);
                if edits.len() == 768 {
                    return Ok(edits);
                }
            }
        }
    }
    Ok(edits)
}

fn refine(
    pool: &mut Pool,
    input: &str,

    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    texts: &mut Vec<String>,
    scores: &mut Vec<f32>,
) -> Result<()> {
    if scores.iter().all(|&s| s < 0.0) {
        let more = local_edits(pool, input, dictionary)?;
        let refs = more.iter().map(String::as_str).collect::<Vec<_>>();
        scores.extend(sentence_scores(session, vocab, &refs)?);
        merge_candidates(&mut pool.candidates, &more);
        texts.extend(more);
    }
    pool.expanded = choose(pool, texts, scores);
    Ok(())
}

fn choose(pool: &Pool, texts: &[String], scores: &[f32]) -> Vec<String> {
    let mut out = pool.reviewed.clone();
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let [first, second, ..] = order.as_slice() else {
        return out;
    };
    let gap = scores[*first] - scores[*second];
    let score = |x: &String| scores[texts.iter().position(|s| s == x).unwrap_or_default()];
    // Keep both sides of a disputed swap when possible. A close
    // MacBERT score is not enough to undo a classifier win or agreement
    // between two independent search directions.
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    let strong = |x: &String| raw.iter().take(3).any(|&i| pool.candidates[i] == *x);
    for x in &pool.list_ranked {
        if scores[*first] < 0.0
            || out.contains(x)
            || !out
                .iter()
                .any(|s| !pool.list_ranked.contains(s) && pool.mask_ranked.contains(s))
        {
            continue;
        }
        if beam::votes(pool, x) < 2 && raw.first().is_none_or(|&i| pool.candidates[i] != *x) {
            continue;
        }
        let weak = out
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, s)| beam::votes(pool, s) < 2 && !strong(s))
            .min_by(|(_, a), (_, b)| score(a).total_cmp(&score(b)))
            .map(|(i, _)| i);
        if let Some(slot) = weak.or_else(|| {
            out.iter()
                .position(|s| !pool.list_ranked.contains(s) && beam::votes(pool, s) < 2)
                .filter(|&i| i > 0)
        }) {
            out[slot].clone_from(x);
            return out;
        }
    }
    let winner = &texts[*first];
    if !out.contains(winner)
        && gap >= 0.75
        && scores[*first] - out.iter().map(score).fold(f32::NEG_INFINITY, f32::max) >= 1.0
        && let Some(slot) = out
            .iter_mut()
            .skip(1)
            .filter(|s| beam::votes(pool, s) < 2 && !strong(s))
            .min_by(|a, b| score(a).total_cmp(&score(b)))
    {
        slot.clone_from(winner);
    }
    out
}

pub(super) fn apply(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    phrases: bool,
) -> Result<()> {
    for (i, (chunk, group)) in pools.chunks_mut(128).zip(inputs.chunks(128)).enumerate() {
        let texts = chunk
            .iter()
            .flat_map(|p| p.shortlist.iter().map(String::as_str))
            .collect::<Vec<_>>();
        let mut values = sentence_scores(session, vocab, &texts)?.into_iter();
        let mut rows = Vec::new();
        for (pool, input) in chunk.iter_mut().zip(group) {
            pool.review_size = pool.candidates.len();
            let scores = values
                .by_ref()
                .take(pool.shortlist.len())
                .collect::<Vec<_>>();
            let extra = propose(pool, input, &scores, dictionary)?;
            merge_candidates(&mut pool.candidates, &extra);
            rows.push(scores);
        }
        let texts = chunk
            .iter()
            .flat_map(|p| p.candidates[p.review_size..].iter().map(String::as_str))
            .collect::<Vec<_>>();
        let mut values = sentence_scores(session, vocab, &texts)?.into_iter();
        for ((pool, mut scores), input) in chunk.iter_mut().zip(rows).zip(group) {
            let extra = &pool.candidates[pool.review_size..];
            scores.extend(values.by_ref().take(extra.len()));
            let mut texts = std::mem::take(&mut pool.shortlist);
            texts.extend_from_slice(extra);
            refine(
                pool,
                input,
                dictionary,
                session,
                vocab,
                &mut texts,
                &mut scores,
            )?;
            if phrases {
                super::phrases::apply(
                    pool,
                    input,
                    dictionary,
                    session,
                    vocab,
                    &mut texts,
                    &mut scores,
                )?;
            }
        }
        if inputs.len() > 128 {
            use std::io::Write;
            writeln!(
                std::io::stderr(),
                "Rescored {} of {} inputs",
                ((i + 1) * 128).min(inputs.len()),
                inputs.len()
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Search;
    use googletest::prelude::{assert_that, eq};

    #[test]
    fn close_swap_preserves_search_agreement_and_classifier_wins() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(String::from);
        let mut pool = Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.list_ranked = texts[..5].to_vec();
        pool.reviewed = pool.list_ranked.clone();
        pool.reviewed[4].clone_from(&texts[5]);
        pool.mask_ranked = pool.reviewed.clone();
        let scores = [5., 4., 3., 2., 1., 0.];
        pool.scores = scores.to_vec();
        assert_that!(super::choose(&pool, &texts, &scores), eq(&pool.reviewed));
        pool.beams = vec![vec![texts[4].clone()]; 2];
        assert_that!(super::choose(&pool, &texts, &scores), eq(&pool.list_ranked));
        pool.beams.clear();
        pool.scores[4] = 6.;
        assert_that!(super::choose(&pool, &texts, &scores), eq(&pool.list_ranked));
    }
}
