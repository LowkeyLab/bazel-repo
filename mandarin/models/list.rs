//! Rerank competing hypotheses using the independent listwise encoder.
use super::{Pool, beam, merge_candidates, sentence_scores};
use anyhow::{Context, Result};
use ort::session::Session;
use std::collections::HashMap;

fn shortlist(pool: &Pool) -> Vec<String> {
    let mut texts = pool.mask_ranked.clone();
    let mut order = pool.base_order();
    beam::adjust(pool, &mut order);
    let uncertain = pool.scores.iter().all(|&v| v < 0.0);
    let count = if pool.scores.iter().all(|&v| v < -8.0) {
        order.len()
    } else if uncertain {
        32
    } else {
        8
    };
    for (text, _) in order.into_iter().take(count) {
        if !texts.contains(text) {
            texts.push(text.clone());
        }
    }
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    for i in raw.into_iter().take(5) {
        merge_candidates(&mut texts, &pool.candidates[i..=i]);
    }
    texts
}

fn alternatives(
    input: &str,
    texts: &[String],
    scores: &[f32],
    dictionary: &mandarin::Dictionary,
) -> Result<Vec<String>> {
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let units = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let units = units.first().context("Missing alignment")?;
    let mut evidence = vec![HashMap::new(); units.len()];
    let mut offset = 0;
    for (unit, votes) in units.iter().zip(&mut evidence) {
        if unit.value.starts_with(super::is_hanzi) {
            for (i, &j) in order.iter().take(8).enumerate() {
                if let Some(c) = texts[j].chars().nth(offset) {
                    *votes.entry(c.to_string()).or_default() +=
                        6.0 / (1.0 + f64::from(u32::try_from(i)?));
                }
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let mut result = dictionary.context_candidates(input, &evidence);
    // Prefix and suffix may come from different segmentations of the same
    // input. Cross only at matching offsets between Hanzi.
    for &i in order.iter().take(5) {
        for &j in order.iter().take(8) {
            let (left, right) = (&texts[i], &texts[j]);
            if left.chars().count() != right.chars().count() {
                continue;
            }
            for ((a, c), (b, d)) in left.char_indices().zip(right.char_indices()).skip(1) {
                if c != d && super::is_hanzi(c) && super::is_hanzi(d) {
                    let text = format!("{}{}", &left[..a], &right[b..]);
                    if !texts.contains(&text) && !result.contains(&text) {
                        result.push(text);
                    }
                }
            }
        }
    }
    // Try homophones that may never have appeared in a retained path.
    let mut offset = 0;
    for unit in units {
        if unit.value.starts_with(super::is_hanzi) {
            for &i in order.iter().take(2) {
                let seed = &texts[i];
                if let Some((start, old)) = seed.char_indices().nth(offset) {
                    for c in dictionary.homophones(unit.source).take(10) {
                        let mut text = seed.clone();
                        text.replace_range(start..start + old.len_utf8(), c);
                        if !texts.contains(&text) && !result.contains(&text) {
                            result.push(text);
                        }
                    }
                }
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    Ok(result)
}

fn choose(texts: &[String], scores: &[f32], pool: &Pool, existing: usize) -> Vec<String> {
    let prior = &pool.mask_ranked;
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let mut selected = prior.clone();
    let Some((&first, rest)) = order.split_first() else {
        return selected;
    };
    let Some(&second) = rest.first() else {
        return selected;
    };
    let lead = scores[first] - scores[second];
    if lead >= 3.0 && first < prior.len() {
        selected.swap(0, first);
    }
    // Compare existing candidates separately. Many similar new spellings
    // can otherwise crowd out a phrase supported by both searches.
    let best_prior = scores[..prior.len()]
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    let challenger = if first >= existing && lead >= 2.0 && scores[first] - best_prior >= 3.0 {
        Some(first)
    } else {
        order
            .into_iter()
            .find(|&i| i < existing)
            .filter(|&i| scores[i] - best_prior >= 1.5)
    };
    if let Some(i) = challenger
        && let Some(slot) = (1..selected.len())
            .filter(|&i| beam::votes(pool, &selected[i]) < 2)
            .min_by(|&a, &b| scores[a].total_cmp(&scores[b]))
    {
        selected[slot].clone_from(&texts[i]);
    }
    selected
}
pub(super) fn apply(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    for (i, (chunk, group)) in pools.chunks_mut(256).zip(inputs.chunks(256)).enumerate() {
        for pool in &mut *chunk {
            pool.mask_size = pool.candidates.len();
            pool.mask_ranked = pool
                .rank_with(Some(dictionary))
                .into_iter()
                .cloned()
                .collect();
        }
        let mut lists = chunk.iter().map(shortlist).collect::<Vec<_>>();
        let texts = lists
            .iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut scores = sentence_scores(session, vocab, &texts)?.into_iter();
        let mut values = Vec::new();
        let mut extra = Vec::new();
        for ((pool, list), input) in chunk.iter_mut().zip(&mut lists).zip(group) {
            let row = scores.by_ref().take(list.len()).collect::<Vec<_>>();
            let additions = alternatives(input, list, &row, dictionary)?;
            let limit = if pool.scores.iter().all(|&v| v < 0.0) {
                96
            } else {
                8
            };
            let additions = additions
                .into_iter()
                .filter(|x| !pool.candidates.contains(x))
                .take(limit)
                .collect::<Vec<_>>();
            merge_candidates(&mut pool.candidates, &additions);
            extra.push(additions);
            values.push(row);
        }
        let texts = extra
            .iter()
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut scores = sentence_scores(session, vocab, &texts)?.into_iter();
        for (((pool, mut list), mut row), new) in chunk.iter_mut().zip(lists).zip(values).zip(extra)
        {
            row.extend(scores.by_ref().take(new.len()));
            let existing = list.len();
            list.extend(new);
            pool.list_ranked = choose(&list, &row, pool, existing);
        }
        if inputs.len() > 256 {
            use std::io::Write;
            writeln!(
                std::io::stderr(),
                "Reranked {} of {} inputs",
                ((i + 1) * 256).min(inputs.len()),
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
    fn compares_old_phrases_separately_from_near_duplicate_edits() {
        let mut pool = Search::default().finish(&[]);
        let texts = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛"].map(str::to_owned);
        pool.mask_ranked = texts[..5].to_vec();
        pool.beams = vec![vec![texts[1].clone()]; 2];
        let selected = super::choose(
            &texts,
            &[0.0, -6.0, -4.0, -1.0, -2.0, 2.0, 3.0, 2.9],
            &pool,
            6,
        );
        assert_that!(
            selected,
            eq([0, 1, 5, 3, 4].map(|i| texts[i].clone()).to_vec())
        );
    }

    #[test]
    fn changes_winner_only_with_a_clear_lead() {
        let mut pool = Search::default().finish(&[]);
        let texts = ["河北", "喝杯"].map(str::to_owned);
        pool.mask_ranked = texts.to_vec();
        assert_that!(
            super::choose(&texts, &[1.0, 2.0], &pool, 2),
            eq(texts.to_vec())
        );
        assert_that!(
            super::choose(&texts, &[1.0, 5.0], &pool, 2),
            eq(vec![texts[1].clone(), texts[0].clone()])
        );
    }
}
