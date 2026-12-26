//! Recombine character evidence without requiring a previously observed edge.
use super::{Pool, is_hanzi, merge_candidates, sentence_scores};
use anyhow::{Context, Result};
use ort::session::Session;
use std::collections::{BTreeMap, HashMap};

fn proposals(pool: &Pool, input: &str, dictionary: &mandarin::Dictionary) -> Result<Vec<String>> {
    let units = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let units = units.first().context("Missing token alignment")?;
    let seed = pool.wide_ranked.first().context("Missing seed")?;
    let mut columns = vec![BTreeMap::<char, f64>::new(); seed.chars().count()];
    let peak = pool
        .scores
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    // Marginalize over sentences so a rare character can borrow support
    // from several different continuations.
    for (text, score) in pool.candidates.iter().zip(&pool.scores) {
        let mass = (f64::from(score - peak) / 3.0).exp();
        for (column, c) in columns.iter_mut().zip(text.chars()) {
            *column.entry(c).or_default() += mass;
        }
    }
    let mut evidence = vec![HashMap::new(); units.len()];
    let mut offset = 0;
    for (unit, votes) in units.iter().zip(&mut evidence) {
        if unit.value.starts_with(is_hanzi) {
            let col = columns.get(offset).context("Missing aligned character")?;
            let best = col.values().copied().fold(0.0, f64::max);
            for (&c, &mass) in col {
                votes.insert(
                    c.to_string(),
                    2.0_f64.mul_add((mass / best).ln(), 10.0).max(0.0),
                );
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let mut result = dictionary.context_candidates(input, &evidence);
    // Include alternatives licensed by the dictionary even if none of
    // the original paths contained that character.
    for text in &result {
        for (column, c) in columns.iter_mut().zip(text.chars()) {
            column.entry(c).or_insert(0.05);
        }
    }
    let width = if peak < 0.0 { 64 } else { 12 };
    let mut paths = vec![(String::new(), None, 0.0)];
    for column in columns {
        let mut next = Vec::new();
        for (c, mass) in column {
            for (prefix, last, value) in &paths {
                let pair = last.map_or(0.0, |a| dictionary.pair_support(a, c));
                next.push((
                    format!("{prefix}{c}"),
                    Some(c),
                    value + 0.35_f64.mul_add(pair, mass.ln()),
                ));
            }
        }
        next.sort_by(|a, b| b.2.total_cmp(&a.2));
        next.truncate(width);
        paths = next;
    }
    result.extend(paths.into_iter().map(|(text, _, _)| text));
    Ok(result)
}

pub(super) fn expand(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    ranker: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    for (i, (group, chunk)) in pools.chunks_mut(256).zip(inputs.chunks(256)).enumerate() {
        for (pool, input) in group.iter_mut().zip(chunk) {
            pool.wide_ranked = pool
                .rank_with(Some(dictionary))
                .into_iter()
                .cloned()
                .collect();
            pool.wide_size = pool.candidates.len();
            let additions = proposals(pool, input, dictionary)?;
            merge_candidates(&mut pool.candidates, &additions);
        }
        let texts = group
            .iter()
            .flat_map(|p| &p.candidates[p.wide_size..])
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut scores = sentence_scores(ranker, vocab, &texts)?.into_iter();
        for pool in group {
            pool.scores
                .extend(scores.by_ref().take(pool.candidates.len() - pool.wide_size));
        }
        if inputs.len() > 256 {
            use std::io::Write;
            writeln!(
                std::io::stderr(),
                "Combined {} of {} inputs",
                ((i + 1) * 256).min(inputs.len()),
                inputs.len()
            )?;
        }
    }
    Ok(())
}

// Keep the previous alternatives unless a challenger has independent
// evidence. Later swaps preserve the winner and shared alternatives.
pub(super) fn reconcile<'a>(
    pool: &'a Pool,
    order: &[(&'a String, f64)],
    dictionary: &mandarin::Dictionary,
) -> Vec<&'a String> {
    let mut selected = vec![order[0].0];
    for prior in &pool.wide_ranked {
        if selected.len() == 5 {
            break;
        }
        if prior != selected[0]
            && let Some(&(text, _)) = order.iter().find(|(s, _)| *s == prior)
        {
            selected.push(text);
        }
    }
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    let position = |text: &String| {
        order
            .iter()
            .position(|(s, _)| *s == text)
            .unwrap_or(order.len())
    };
    let votes = |text: &String| super::beam::votes(pool, text);
    let phrase = |text: &String| {
        text.chars()
            .zip(text.chars().skip(1))
            .map(|(a, b)| dictionary.pair_support(a, b))
            .sum::<f64>()
    };
    let mut promote = |candidate: &'a String, strong: bool| {
        if selected.contains(&candidate) {
            return;
        }
        let slot = selected
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, s)| {
                !pool.beam_ranked.contains(s)
                    && (strong
                        || votes(s) < 2
                        || (votes(candidate) >= votes(s) && phrase(candidate) >= phrase(s)))
            })
            .max_by_key(|(_, s)| position(s))
            .map(|(i, _)| i);
        if let Some(i) = slot {
            selected[i] = candidate;
        }
    };
    for prior in &pool.beam_ranked {
        let pos = position(prior);
        if pos < 5 || (pos < 10 && raw.iter().take(5).any(|&i| pool.candidates[i] == *prior)) {
            promote(order[pos].0, false);
        }
    }
    if let [first, second, ..] = raw.as_slice()
        && pool.scores[*first] > 0.0
        && pool.scores[*first] - pool.scores[*second] > 2.0
    {
        promote(&pool.candidates[*first], true);
    }
    for &i in raw.iter().take(3) {
        let text = &pool.candidates[i];
        if position(text) < 10 && votes(text) >= 2 {
            promote(text, false);
        }
    }
    selected
}

// Veto a late swap against the classifier winner instead of redirecting
// that swap to another incumbent. Never replace the first choice.
pub(super) fn finalize<'a>(pool: &'a Pool, order: &[(&'a String, f64)]) -> Vec<&'a String> {
    let mut selected = pool.mix_ranked.iter().collect::<Vec<_>>();
    let leader = |size: usize| (0..size).max_by(|&a, &b| pool.scores[a].total_cmp(&pool.scores[b]));
    let rank = |text: &String| {
        order
            .iter()
            .position(|(s, _)| *s == text)
            .unwrap_or(order.len())
    };
    if let Some(i) = leader(pool.mix_size) {
        let text = &pool.candidates[i];
        if !selected.contains(&text)
            && pool.wide_ranked.contains(text)
            && rank(text) < 5
            && let Some(slot) = selected
                .iter()
                .enumerate()
                .skip(1)
                .filter(|(_, s)| !pool.wide_ranked.contains(s))
                .max_by_key(|(_, s)| rank(s))
                .map(|(i, _)| i)
        {
            selected[slot] = text;
        }
    }
    // Require both rankings to support a newly generated sentence.
    if let Some(i) = leader(pool.scores.len())
        && i >= pool.mix_size
        && pool.scores[i] > 0.0
        && rank(&pool.candidates[i]) < 5
        && let Some(slot) = selected
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, s)| {
                rank(s) >= 5 && super::beam::votes(pool, s) < 2 && !pool.wide_ranked.contains(s)
            })
            .max_by_key(|(_, s)| rank(s))
            .map(|(i, _)| i)
    {
        selected[slot] = &pool.candidates[i];
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::super::Search;
    use googletest::prelude::{assert_that, eq};

    #[test]
    fn protects_classifier_winner_from_a_late_swap() {
        let mut pool = Search {
            single: ["甲", "乙", "丙", "丁", "戊", "己"]
                .map(str::to_owned)
                .to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        let c = &pool.candidates;
        pool.wide_ranked = c[..5].to_vec();
        pool.beam_ranked = vec![c[5].clone()];
        pool.scores = vec![-3.0, -4.0, -5.0, -6.0, -1.0, -2.0];
        pool.mix_size = c.len();
        pool.mix_ranked = [0, 5, 1, 2, 3].map(|i| c[i].clone()).to_vec();
        let order = [0, 5, 1, 2, 4, 3].map(|i| (&c[i], 0.0));
        let ranked = super::finalize(&pool, &order);
        assert_that!(ranked.contains(&&c[4]), eq(true));
        assert_that!(ranked.contains(&&c[5]), eq(false));
        assert_that!(ranked[0], eq(&c[0]));
    }

    #[test]
    fn joins_characters_without_an_observed_pair() -> anyhow::Result<()> {
        let dictionary =
            mandarin::Dictionary::new("河 河 [he2]\n喝 喝 [he1]\n北 北 [bei3]\n杯 杯 [bei1]", "");
        let mut pool = Search {
            single: vec!["河北".to_owned(), "喝杯".to_owned()],
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.wide_ranked.clone_from(&pool.candidates);
        pool.scores = vec![1.0, 1.0];
        let candidates = super::proposals(&pool, "he bei", &dictionary)?;
        assert_that!(candidates.contains(&"河杯".to_owned()), eq(true));
        Ok(())
    }

    #[test]
    fn restores_a_displaced_beam_result_without_losing_consensus() {
        let mut pool = Search {
            single: ["甲", "乙", "丙", "丁", "戊", "己"]
                .map(str::to_owned)
                .to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        let c = &pool.candidates;
        pool.wide_ranked = c[..5].to_vec();
        pool.beam_ranked = c[..4].to_vec();
        pool.beam_ranked.push(c[5].clone());
        pool.scores = vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let order = [0, 1, 2, 5, 3, 4].map(|i| (&c[i], 0.0));
        let ranked = super::reconcile(&pool, &order, &mandarin::Dictionary::new("", ""));
        assert_that!(ranked, eq(vec![&c[0], &c[1], &c[2], &c[3], &c[5]]));
    }
}
