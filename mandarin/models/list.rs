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

// Search for compatible sentence halves even when neither source made
// the first five. Score each half by its best complete context.
fn splice(
    pool: &Pool,
    texts: &[String],
    scores: &[f32],
    dictionary: &mandarin::Dictionary,
    limit: usize,
) -> Vec<String> {
    let mut seeds = Vec::new();
    for (list, values) in [
        (texts, scores),
        (
            &pool.candidates[..pool.scores.len()],
            pool.scores.as_slice(),
        ),
    ] {
        let mut order = (0..values.len()).collect::<Vec<_>>();
        order.sort_by(|&a, &b| values[b].total_cmp(&values[a]));
        for (rank, &i) in order.iter().take(32).enumerate() {
            seeds.push((list[i].as_str(), super::rank_cost(rank)));
        }
    }
    let known = pool
        .candidates
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    let mut options = std::collections::BTreeMap::<String, f64>::new();
    let mut offsets = seeds
        .iter()
        .map(|(s, _)| s.char_indices())
        .collect::<Vec<_>>();
    for iter in &mut offsets {
        iter.next();
    }
    for _ in 1..texts[0].chars().count() {
        let mut left = std::collections::BTreeMap::<&str, f64>::new();
        let mut right = std::collections::BTreeMap::<&str, f64>::new();
        for ((text, cost), iter) in seeds.iter().zip(&mut offsets) {
            if let Some((i, _)) = iter.next() {
                for (map, part) in [(&mut left, &text[..i]), (&mut right, &text[i..])] {
                    let value = map.entry(part).or_insert(*cost);
                    *value = value.min(*cost);
                }
            }
        }
        for (prefix, a) in left {
            for (suffix, b) in &right {
                if let (Some(x), Some(y)) = (prefix.chars().next_back(), suffix.chars().next())
                    && super::is_hanzi(x)
                    && super::is_hanzi(y)
                {
                    let text = format!("{prefix}{suffix}");
                    if !known.contains(text.as_str()) {
                        let cost = (-0.25_f64).mul_add(dictionary.pair_support(x, y), a + b);
                        let value = options.entry(text).or_insert(cost);
                        *value = value.min(cost);
                    }
                }
            }
        }
    }
    let mut sorted = options.into_iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
    sorted
        .into_iter()
        .take(limit)
        .map(|(text, _)| text)
        .collect()
}

// Split the edit budget across positions instead of spending it on
// the first syllables. Include characters seen in other completions.
fn edits(
    input: &str,
    pool: &Pool,
    texts: &[String],
    scores: &[f32],
    dictionary: &mandarin::Dictionary,
) -> Result<Vec<String>> {
    let best = scores[..pool.mask_ranked.len()]
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    if best >= 2.0 {
        return Ok(Vec::new());
    }
    let mut order = (0..texts.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut offset = 0;
    let mut columns = Vec::new();
    for unit in paths.first().context("Missing edit alignment")? {
        if unit.value.starts_with(super::is_hanzi) {
            let mut choices = Vec::new();
            for &i in order.iter().take(24) {
                if let Some(c) = texts[i].chars().nth(offset)
                    && !choices.contains(&c)
                {
                    choices.push(c);
                }
            }
            for c in dictionary
                .homophones(unit.source)
                .take(20)
                .filter_map(|s| s.chars().next())
            {
                if !choices.contains(&c) {
                    choices.push(c);
                }
            }
            columns.push((offset, choices));
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let limit = if best < 0.0 { 256 } else { 48 };
    let mut result = splice(pool, texts, scores, dictionary, limit / 2);
    let mut known = pool
        .candidates
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    known.extend(result.iter().cloned());
    for rank in 0..columns
        .iter()
        .map(|(_, c)| c.len())
        .max()
        .unwrap_or_default()
    {
        for &i in order.iter().take(5) {
            let seed = &texts[i];
            for (pos, choices) in &columns {
                if let Some(&c) = choices.get(rank)
                    && let Some((start, old)) = seed.char_indices().nth(*pos)
                    && old != c
                {
                    let mut text = seed.clone();
                    text.replace_range(start..start + old.len_utf8(), c.encode_utf8(&mut [0; 4]));
                    if known.insert(text.clone()) {
                        result.push(text);
                        if result.len() == limit {
                            return Ok(result);
                        }
                    }
                }
            }
        }
    }
    Ok(result)
}

fn review(pool: &Pool, texts: &[String], scores: &[f32]) -> Vec<String> {
    let mut selected = pool.list_ranked.clone();
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    let protected = |x: &String| raw.iter().take(3).any(|&i| pool.candidates[i] == *x);
    let mut order = (0..scores.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let [first, second, ..] = order.as_slice() else {
        return selected;
    };
    let lead = scores[*first] - scores[*second];
    // A near tie between challengers is weak evidence for dropping
    // a phrase both the previous search and classifier supported.
    if lead < 0.5 {
        for x in &pool.mask_ranked {
            if protected(x)
                && !selected.contains(x)
                && let Some(slot) = selected
                    .iter_mut()
                    .skip(1)
                    .find(|s| !pool.mask_ranked.contains(s))
            {
                slot.clone_from(x);
                return selected;
            }
        }
    }
    let score = |text: &String| {
        texts
            .iter()
            .position(|s| s == text)
            .map_or(f32::NEG_INFINITY, |i| scores[i])
    };
    let best = selected.iter().map(score).fold(f32::NEG_INFINITY, f32::max);
    let winner = &texts[*first];
    if !selected.contains(winner)
        && lead >= 0.75
        && scores[*first] - best >= 1.0
        && let Some(slot) = selected
            .iter_mut()
            .skip(1)
            .filter(|s| !protected(s) && beam::votes(pool, s) == 0)
            .min_by(|a, b| score(a).total_cmp(&score(b)))
    {
        slot.clone_from(winner);
    }
    selected
}

fn second_pass(
    chunk: &mut [Pool],
    group: &[&str],
    mut rows: Vec<(Vec<String>, Vec<f32>)>,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    expanded: bool,
) -> Result<()> {
    let mut added = Vec::new();
    for ((pool, input), (texts, scores)) in chunk.iter_mut().zip(group).zip(&rows) {
        pool.list_size = pool.candidates.len();
        let mut candidates = edits(input, pool, texts, scores, dictionary)?;
        let best = scores[..pool.mask_ranked.len()]
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        if best < 2.0 {
            let mut order = pool.base_order();
            beam::adjust(pool, &mut order);
            let limit = if best < 0.0 { order.len() } else { 48 };
            candidates.extend(
                order
                    .into_iter()
                    .take(limit)
                    .filter(|(s, _)| !texts.contains(s))
                    .map(|(s, _)| s.clone()),
            );
        }
        merge_candidates(&mut pool.candidates, &candidates);
        added.push(candidates);
    }
    let batch = added
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let mut values = sentence_scores(session, vocab, &batch)?.into_iter();
    for ((pool, (texts, scores)), extra) in chunk.iter_mut().zip(&mut rows).zip(added) {
        scores.extend(values.by_ref().take(extra.len()));
        texts.extend(extra);
        pool.reviewed = review(pool, texts, scores);
        if expanded {
            pool.shortlist = super::expanded::shortlist(pool, texts, scores);
        }
    }
    Ok(())
}

pub(super) fn apply(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    expanded: bool,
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
        let mut rows = Vec::new();
        for (((pool, mut list), mut row), new) in chunk.iter_mut().zip(lists).zip(values).zip(extra)
        {
            row.extend(scores.by_ref().take(new.len()));
            let existing = list.len();
            list.extend(new);
            pool.list_ranked = choose(&list, &row, pool, existing);
            rows.push((list, row));
        }
        second_pass(chunk, group, rows, dictionary, session, vocab, expanded)?;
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
    fn combines_different_model_leaders_at_a_hanzi_boundary() {
        let mut pool = Search {
            single: vec!["河北".to_owned()],
            pair: Vec::new(),
        }
        .finish(&[]);

        pool.scores = vec![1.0];
        let candidates = super::splice(
            &pool,
            &["喝杯".to_owned()],
            &[1.0],
            &mandarin::Dictionary::new("", ""),
            10,
        );
        assert_that!(candidates.contains(&"喝北".to_owned()), eq(true));
        assert_that!(candidates.contains(&"河北".to_owned()), eq(false));
    }

    #[test]
    fn preserves_the_previous_classifier_pick_in_a_close_race() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己", "庚"].map(str::to_owned);
        let mut pool = Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.scores = vec![0.0, -3.0, -4.0, -1.0, -2.0, -5.0, -6.0];
        pool.mask_ranked = texts[..5].to_vec();
        pool.list_ranked = [0, 1, 2, 5, 4].map(|i| texts[i].clone()).to_vec();
        let result = super::review(&pool, &texts, &[-4.0, -4.1, -3.3, -3.9, -4.0, -1.5, -1.7]);
        assert_that!(result, eq(pool.mask_ranked));
    }

    #[test]
    fn considers_a_previously_unscored_candidate() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(str::to_owned);
        let mut pool = Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.scores = vec![0.0, -1.0, -2.0, -3.0, -4.0, -5.0];
        pool.mask_ranked = texts[..5].to_vec();
        pool.list_ranked.clone_from(&pool.mask_ranked);
        let result = super::review(&pool, &texts, &[-1.0, -3.0, -3.0, -3.0, -4.0, 1.0]);
        assert_that!(
            result,
            eq([0, 1, 2, 3, 5].map(|i| texts[i].clone()).to_vec())
        );
    }

    #[test]
    fn edits_later_syllables_and_preserves_copied_text() -> anyhow::Result<()> {
        let dictionary =
            mandarin::Dictionary::new("河 河 [he2]\n喝 喝 [he1]\n北 北 [bei3]\n杯 杯 [bei1]", "");
        let mut pool = Search {
            single: vec!["河 AI 北".to_owned()],
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.mask_ranked.clone_from(&pool.candidates);
        let result = super::edits("he AI bei", &pool, &pool.candidates, &[-1.0], &dictionary)?;
        assert_that!(result.contains(&"河 AI 杯".to_owned()), eq(true));
        Ok(())
    }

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
