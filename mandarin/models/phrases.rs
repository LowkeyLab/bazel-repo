//! Reconsider complete dictionary words in uncertain reconstructions.
use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use ort::session::Session;

use super::{Pool, beam, is_hanzi, merge_candidates, sentence_scores};

pub(super) fn spans(
    input: &str,
    dictionary: &mandarin::Dictionary,
) -> Result<BTreeMap<String, Vec<usize>>> {
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let units = paths.first().context("Missing word alignment")?;
    let mut offset = 0;
    let mut result = BTreeMap::<String, Vec<usize>>::new();
    for (i, unit) in units.iter().enumerate() {
        let mut sounds = Vec::new();
        for next in units[i..].iter().take(4) {
            if !next.value.starts_with(is_hanzi) {
                break;
            }
            sounds.push(next.source);
            if sounds.len() > 1 {
                let key = sounds.iter().rev().copied().collect::<Vec<_>>().join(" ");
                result.entry(key).or_default().push(offset);
            }
            if !next.gap.is_empty() {
                break;
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    Ok(result)
}

pub(super) fn alternatives(
    seed: &str,
    spans: &BTreeMap<String, Vec<usize>>,
    dictionary: &mandarin::Dictionary,
) -> Vec<String> {
    let original = seed.chars().collect::<Vec<_>>();
    let mut changes = Vec::new();
    for (key, starts) in spans {
        for (rank, word) in dictionary.phrases(key).take(8).enumerate() {
            let replacement = word.chars().collect::<Vec<_>>();
            let mut together = original.clone();
            let mut end = 0;
            for &start in starts {
                let range = start..start + replacement.len();
                if range.end > original.len() || original[range.clone()] == replacement {
                    continue;
                }
                let mut single = original.clone();
                single[range.clone()].copy_from_slice(&replacement);
                changes.push((rank + 1, single.into_iter().collect::<String>()));
                if start >= end {
                    end = range.end;
                    together[range].copy_from_slice(&replacement);
                }
            }
            if starts.len() > 1 && together != original {
                changes.push((0, together.into_iter().collect()));
            }
        }
    }
    changes.sort_by_key(|x| x.0);
    changes.into_iter().map(|x| x.1).collect()
}

fn propose(
    pool: &Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    texts: &[String],
    scores: &[f32],
) -> Result<Vec<String>> {
    let mut order = (0..scores.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let peak = scores[order[0]];
    if peak >= 4.0 {
        return Ok(Vec::new());
    }
    let limit = if peak < 1.0 { 96 } else { 32 };
    let spans = spans(input, dictionary)?;
    let mut seen = texts.iter().cloned().collect::<HashSet<_>>();
    let mut more = Vec::new();
    let mut seeds = vec![pool.expanded[0].clone()];
    for i in order.into_iter().take(4) {
        merge_candidates(&mut seeds, &texts[i..=i]);
    }
    for seed in &seeds {
        for text in alternatives(seed, &spans, dictionary) {
            if seen.insert(text.clone()) {
                more.push(text);
            }
            if more.len() == limit {
                return Ok(more);
            }
        }
    }
    Ok(more)
}

fn select(pool: &Pool, texts: &[String], scores: &[f32], previous: usize) -> Vec<String> {
    let mut out = pool.expanded.clone();
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let score = |x: &String| {
        texts
            .iter()
            .position(|t| t == x)
            .map_or(f32::NEG_INFINITY, |i| scores[i])
    };
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    let strong = |x: &String| raw.iter().take(3).any(|&i| pool.candidates[i] == *x);
    // An earlier rejection needs corroboration. A newly scored word
    // can compete on its own if it is among the two leading scores.
    let Some(&i) = order.iter().take(5).find(|&&i| {
        let x = &texts[i];
        !out.contains(x)
            && ((i >= previous
                && scores[i] >= scores[order[1]]
                && scores[order[0]] - scores[i] <= 1.5)
                || (i == order[0]
                    && beam::votes(pool, x) > 0
                    && scores[i] - out.iter().map(score).fold(f32::NEG_INFINITY, f32::max) >= 3.0)
                || beam::votes(pool, x) >= 2
                || raw.first().is_some_and(|&j| pool.candidates[j] == *x))
    }) else {
        return out;
    };
    let confirmed = raw.first().is_some_and(|&j| pool.candidates[j] == texts[i]);
    let margin = if confirmed { 1.0 } else { 2.0 };
    let slots = out.iter().enumerate().skip(1);
    let weak = slots
        .clone()
        .filter(|(_, s)| beam::votes(pool, s) < 2 && !strong(s))
        .min_by(|(_, a), (_, b)| score(a).total_cmp(&score(b)));
    let decisive = scores[i] - out.iter().map(score).fold(f32::NEG_INFINITY, f32::max) >= 3.0;
    let slot = weak
        .filter(|(_, s)| scores[i] - score(s) >= margin)
        .or_else(|| {
            if !decisive && !confirmed {
                return None;
            }
            slots
                .filter(|(_, s)| beam::votes(pool, s) < 3 && !strong(s))
                .min_by(|(_, a), (_, b)| score(a).total_cmp(&score(b)))
        });
    if let Some((slot, old)) = slot
        && scores[i] - score(old) >= margin
    {
        out[slot].clone_from(&texts[i]);
    }
    out
}

fn reserves(pool: &Pool, texts: &[String], scores: &[f32]) -> Vec<String> {
    let mut more = Vec::new();
    let mut seen = texts.iter().collect::<HashSet<_>>();
    let first = pool
        .scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| &pool.candidates[i]);
    let width = if scores.iter().all(|&s| s < 3.) {
        16
    } else {
        0
    };
    for text in first
        .into_iter()
        .chain(
            pool.beams
                .iter()
                .flat_map(|b| b.iter().take(5))
                .filter(|s| beam::votes(pool, s) >= 2),
        )
        .chain(pool.candidates.iter().take(width))
    {
        if seen.insert(text) {
            more.push(text.clone());
        }
    }
    more
}
// Distinct rare words can collapse to identical unknown-token sequences.
// Never use such a score to displace an earlier alternative.
fn encodable(text: &str, vocab: &HashMap<String, i64>) -> bool {
    text.chars()
        .all(|c| !is_hanzi(c) || vocab.contains_key(&c.to_string()))
}

pub(super) fn apply(
    pool: &mut Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    texts: &mut Vec<String>,
    scores: &mut Vec<f32>,
) -> Result<()> {
    pool.expanded_size = pool.candidates.len();
    let previous = texts.len();
    let mut more = propose(pool, input, dictionary, texts, scores)?;
    more.retain(|s| encodable(s, vocab));
    let refs = more.iter().map(String::as_str).collect::<Vec<_>>();
    scores.extend(sentence_scores(session, vocab, &refs)?);
    merge_candidates(&mut pool.candidates, &more);
    texts.extend(more);
    let mut more = reserves(pool, texts, &scores[..previous]);
    more.retain(|s| encodable(s, vocab));
    let refs = more.iter().map(String::as_str).collect::<Vec<_>>();
    scores.extend(sentence_scores(session, vocab, &refs)?);
    texts.extend(more);
    pool.phrases = select(pool, texts, scores, previous);
    pool.shortlist = std::mem::take(texts);
    pool.logits = std::mem::take(scores);
    Ok(())
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};
    #[test]
    fn unknown_hanzi_cannot_displace_an_alternative() {
        let vocab = std::collections::HashMap::from([(String::from("人"), 1010)]);
        assert_that!(super::encodable("A人？", &vocab), eq(true));
        assert_that!(super::encodable("人甲", &vocab), eq(false));
    }
    #[test]
    fn prior_rejection_needs_independent_support() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(String::from);
        let mut pool = super::super::Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.expanded = texts[..5].to_vec();
        let values = [3., 2., 1., 0., -2., 4.];
        pool.scores = vec![4., 3., 2., 1., 0., -1.];
        assert_that!(super::select(&pool, &texts, &values, 6), eq(&pool.expanded));
        let mut expected = pool.expanded.clone();
        expected[4].clone_from(&texts[5]);
        assert_that!(super::select(&pool, &texts, &values, 5), eq(&expected));
        pool.scores[5] = 5.;
        assert_that!(super::select(&pool, &texts, &values, 6), eq(&expected));
    }

    #[test]
    fn replaces_repeated_words_together_and_separately() -> anyhow::Result<()> {
        let dict = mandarin::Dictionary::new(
            "工 工 [gong1] /work/\n人 人 [ren2] /person/\n工人 工人 [gong1 ren2] /worker/",
            "",
        );
        let spans = super::spans("gong ren，gong ren", &dict)?;
        let changes = super::alternatives("公认，公认", &spans, &dict);
        assert_that!(
            changes,
            eq(&["工人，工人", "工人，公认", "公认，工人"]
                .map(String::from)
                .to_vec())
        );
        Ok(())
    }
}
