//! Revisit low-confidence sentences without the local edit limit.
use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use ort::session::Session;

use super::{Pool, batches, is_hanzi, merge_candidates, rank_cost, sentence_scores};

const WIDTH: usize = 5;

#[derive(Clone)]
struct Position {
    offset: usize,
    choices: Vec<(char, usize)>,
}

struct State {
    reverse: bool,
    paired: bool,
    width: usize,
    positions: Vec<Position>,
    paths: Vec<(String, f64)>,
}

fn positions(
    dictionary: &mandarin::Dictionary,
    vocab: &HashMap<String, i64>,
    input: &str,
) -> Result<Vec<Position>> {
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut offset = 0;
    let mut result = Vec::new();
    for unit in paths.first().context("Missing alignment")? {
        if unit.value.starts_with(is_hanzi) {
            let mut choices = Vec::new();
            for word in dictionary.homophones(unit.source) {
                if let Some(&id) = vocab.get(word) {
                    choices.push((
                        word.chars().next().context("Empty homophone")?,
                        usize::try_from(id)?,
                    ));
                }
            }
            if !choices.is_empty() {
                result.push(Position { offset, choices });
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    Ok(result)
}

// Each path has different surrounding characters, so normalize against
// its full vocabulary before comparing extensions across paths.
fn extend(
    next: &mut Vec<(String, f64)>,
    path: &(String, f64),
    position: &Position,
    logits: &[f32],
    width: usize,
) -> Result<()> {
    let max = f64::from(logits.iter().copied().fold(f32::NEG_INFINITY, f32::max));
    let normalizer = max
        + logits
            .iter()
            .map(|&x| (f64::from(x) - max).exp())
            .sum::<f64>()
            .ln();
    ensure!(normalizer.is_finite(), "Invalid masked distribution");
    let (start, old) = path
        .0
        .char_indices()
        .nth(position.offset)
        .context("Misaligned beam")?;
    ensure!(is_hanzi(old), "Unexpected copied token");
    for &(c, id) in &position.choices {
        let score = path.1 + (f64::from(logits[id]) - normalizer);
        let slot = next.partition_point(|(_, value)| *value > score);
        if slot < width {
            let mut text = path.0.clone();
            text.replace_range(start..start + old.len_utf8(), c.encode_utf8(&mut [0; 4]));
            next.insert(slot, (text, score));
            next.truncate(width);
        }
    }
    Ok(())
}

fn sweep(states: &mut [State], session: &mut Session, vocab: &HashMap<String, i64>) -> Result<()> {
    let steps = states
        .iter()
        .map(|s| s.positions.len())
        .max()
        .unwrap_or_default();
    for step in 0..steps {
        let mut tasks = Vec::new();
        let mut masks = Vec::new();
        let mut texts = Vec::new();
        for (row, state) in states.iter().enumerate() {
            let reverse = state.reverse;
            let positions = &state.positions;
            if step >= positions.len() {
                continue;
            }
            let i = if reverse {
                positions.len() - 1 - step
            } else {
                step
            };
            let offset = positions[i].offset;
            let neighbor = if reverse {
                i.checked_sub(1)
            } else {
                Some(i + 1)
            };
            let hide = state.paired
                && neighbor
                    .and_then(|j| positions.get(j))
                    .is_some_and(|other| offset.abs_diff(other.offset) == 1);
            for path in &state.paths {
                tasks.push((row, path, &positions[i]));
                texts.push(path.0.as_str());
                masks.push((offset - usize::from(hide && reverse), 1 + usize::from(hide)));
            }
        }
        let mut next = vec![Vec::new(); states.len()];
        batches(
            session,
            vocab,
            &texts,
            "context",
            Some(&masks),
            |n, logits| {
                ensure!(logits.len() == 2 * vocab.len(), "Expected paired masks");
                let (row, path, position) = tasks[n];
                let start = if states[row].reverse { vocab.len() } else { 0 };
                extend(
                    &mut next[row],
                    path,
                    position,
                    &logits[start..start + vocab.len()],
                    states[row].width,
                )
            },
        )?;
        for (state, paths) in states.iter_mut().zip(next) {
            if !paths.is_empty() {
                state.paths = paths;
            }
        }
    }
    Ok(())
}

pub(super) fn expand(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    ranker: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    let mut count = 0;
    for (group, chunk) in pools.chunks_mut(256).zip(inputs.chunks(256)) {
        let mut states = Vec::new();
        for (pool, &text) in group.iter_mut().zip(chunk) {
            pool.span_size = pool.candidates.len();
            pool.span_ranked = pool.rank().into_iter().cloned().collect();
            let positions = if pool.scores.iter().any(|&score| score >= 10.0) {
                Vec::new()
            } else {
                positions(dictionary, vocab, text)?
            };
            // These searches share a seed but never consume each other's
            // output. Batch their current steps while keeping separate beams.
            for (reverse, paired) in [(false, true), (true, true), (false, false)] {
                let paths = if positions.is_empty() {
                    Vec::new()
                } else {
                    vec![(pool.span_ranked.first().context("No seed")?.clone(), 0.0)]
                };
                states.push(State {
                    reverse,
                    paired,
                    width: WIDTH,
                    positions: positions.clone(),
                    paths,
                });
            }
        }
        sweep(&mut states, session, vocab)?;
        for (pool, directions) in group.iter_mut().zip(states.chunks_mut(3)) {
            for state in directions {
                if !state.paths.is_empty() {
                    let list = state
                        .paths
                        .drain(..)
                        .map(|(text, _)| text)
                        .collect::<Vec<_>>();
                    merge_candidates(&mut pool.candidates, &list);
                    pool.beams.push(list);
                }
            }
        }
        let texts = group
            .iter()
            .flat_map(|p| &p.candidates[p.span_size..])
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut scores = sentence_scores(ranker, vocab, &texts)?.into_iter();
        count += group.len();
        for pool in group {
            pool.scores
                .extend(scores.by_ref().take(pool.candidates.len() - pool.span_size));
        }
        if inputs.len() > 256 {
            use std::io::Write;
            writeln!(
                std::io::stderr(),
                "Scored {count} of {} reverse inputs",
                inputs.len()
            )?;
        }
    }
    Ok(())
}

// Form new paths from adjacent characters that occurred together at
// the same offsets. A shared character lets two paths exchange suffixes.
fn recombine(pool: &mut Pool, dictionary: &mandarin::Dictionary) {
    let limit = if pool.scores.iter().all(|&v| v < -5.0) {
        256
    } else {
        64
    };
    let mut edges = Vec::new();
    for text in &pool.candidates {
        let mut last = None;
        for (i, c) in text.chars().enumerate() {
            if i == edges.len() {
                edges.push(std::collections::BTreeMap::new());
            }
            *edges[i].entry((last, c)).or_insert(0_u32) += 1;
            last = Some(c);
        }
    }
    let mut paths = vec![(String::new(), None, 0.0)];
    for step in edges {
        let mut next = Vec::new();
        for ((prev, c), count) in step {
            let bonus = prev.map_or(0.0, |a| dictionary.pair_support(a, c));
            let weight = 0.5_f64.mul_add(f64::from(count).ln_1p(), bonus);
            for (prefix, last, value) in &paths {
                if *last == prev {
                    next.push((format!("{prefix}{c}"), Some(c), value + weight));
                }
            }
        }
        next.sort_by(|a, b| b.2.total_cmp(&a.2));
        next.truncate(limit);
        paths = next;
    }
    for (text, _, _) in paths {
        if !pool.candidates.contains(&text) {
            pool.candidates.push(text);
        }
    }
}

pub(super) fn revisit(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    ranker: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    for (index, (group, chunk)) in pools.chunks_mut(256).zip(inputs.chunks(256)).enumerate() {
        let mut states = Vec::new();
        for (pool, &text) in group.iter_mut().zip(chunk) {
            pool.beam_size = pool.candidates.len();
            pool.beam_ranked = pool.rank().into_iter().cloned().collect();
            let uncertain = pool.scores.iter().all(|&v| v < 0.0);
            let seed = pool.beam_ranked.first().context("Missing seed")?.clone();
            states.push(State {
                reverse: true,
                paired: false,
                positions: positions(dictionary, vocab, text)?,
                paths: vec![(seed, 0.0)],
                width: if uncertain { 12 } else { WIDTH },
            });
        }
        sweep(&mut states, session, vocab)?;
        for (pool, state) in group.iter_mut().zip(states) {
            let list = state
                .paths
                .into_iter()
                .map(|(text, _)| text)
                .collect::<Vec<_>>();
            merge_candidates(&mut pool.candidates, &list);
            pool.beams.push(list);
            if state.width > WIDTH {
                recombine(pool, dictionary);
            }
        }
        let texts = group
            .iter()
            .flat_map(|p| &p.candidates[p.beam_size..])
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut scores = sentence_scores(ranker, vocab, &texts)?.into_iter();
        for pool in group {
            pool.scores
                .extend(scores.by_ref().take(pool.candidates.len() - pool.beam_size));
        }
        if inputs.len() > 256 {
            use std::io::Write;
            writeln!(
                std::io::stderr(),
                "Revisited {} of {} reverse inputs",
                ((index + 1) * 256).min(inputs.len()),
                inputs.len()
            )?;
        }
    }
    Ok(())
}

// Retain the strongest agreements even when the sentence classifier
// assigns a low score to an uncommon phrase.
pub(super) fn adjust(pool: &Pool, order: &mut [(&String, f64)]) {
    let mut counts = HashMap::<(usize, char), u32>::new();
    for text in pool.beams.iter().flatten().chain(&pool.span_ranked) {
        for key in text.chars().enumerate() {
            *counts.entry(key).or_default() += 1;
        }
    }
    // Reward support at each character even if no two sentences match.
    for (text, value) in order.iter_mut() {
        let support = text
            .chars()
            .enumerate()
            .map(|key| f64::from(counts.get(&key).copied().unwrap_or_default()).ln_1p())
            .sum::<f64>();
        let cost = pool
            .beams
            .iter()
            .map(|list| rank_cost(list.iter().position(|s| s == *text).unwrap_or(WIDTH)))
            .sum::<f64>();
        *value += 2.0_f64.mul_add(support, -0.5 * cost);
    }
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
}
pub(super) fn select<'a>(
    pool: &'a Pool,
    dictionary: Option<&mandarin::Dictionary>,
    mut order: Vec<(&'a String, f64)>,
) -> Vec<&'a String> {
    adjust(pool, &mut order);
    if pool.mix_size > 0 {
        return super::mix::finalize(pool, &order);
    }
    if pool.wide_size > 0
        && let Some(dictionary) = dictionary
    {
        return super::mix::reconcile(pool, &order, dictionary);
    }
    // Reserve at most four slots so the highest-scoring item always fits.
    // First take cross-search consensus, then agreement between the
    // single-mask pool and the preceding span ranker.
    let mut agreed = order
        .iter()
        .filter(|(text, _)| {
            [pool.previous(), pool.pair.as_slice()]
                .into_iter()
                .chain(pool.beams.iter().map(Vec::as_slice))
                .filter(|list| list.iter().take(WIDTH).any(|s| s == *text))
                .count()
                >= 4
        })
        .take(WIDTH - 1)
        .map(|(text, _)| *text)
        .collect::<Vec<_>>();
    for &(text, _) in &order {
        if agreed.len() == WIDTH - 1 {
            break;
        }
        if pool.span_ranked.contains(text)
            && pool.previous().iter().take(WIDTH).any(|s| s == text)
            && !agreed.contains(&text)
        {
            agreed.push(text);
        }
    }
    let mut remaining = WIDTH - agreed.len();
    let mut selected = order
        .iter()
        .copied()
        .filter_map(|(text, _)| {
            if agreed.contains(&text) {
                return Some(text);
            }
            remaining = remaining.checked_sub(1)?;
            Some(text)
        })
        .collect::<Vec<_>>();
    if let Some(dictionary) = dictionary {
        protect(pool, &order, &mut selected, &agreed, dictionary);
    }
    selected
}

pub(super) fn votes(pool: &Pool, text: &str) -> usize {
    pool.beams
        .iter()
        .filter(|list| list.iter().take(WIDTH).any(|s| s == text))
        .count()
}

fn protect<'a>(
    pool: &Pool,
    order: &[(&'a String, f64)],
    selected: &mut [&'a String],
    agreed: &[&String],
    dictionary: &mandarin::Dictionary,
) {
    // Keep the winner and the reserved consensus slots. Only reconsider
    // the weakest remaining slot among near misses.
    let Some(slot) = selected
        .iter()
        .rposition(|s| *s != order[0].0 && !agreed.contains(s))
    else {
        return;
    };
    let displaced = selected[slot];
    let scores = &pool.scores[..pool.span_size];
    let mut near = order
        .iter()
        .take(10)
        .map(|(s, _)| *s)
        .filter(|s| !selected.contains(s));
    let mut raw = (0..scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let rescued = near.clone().find(|x| {
        scores.iter().all(|&v| v < 0.0)
            && pool.span_ranked.contains(x)
            && raw
                .iter()
                .take(WIDTH)
                .enumerate()
                .any(|(i, &j)| pool.candidates[j] == **x && (i == 0 || votes(pool, x) >= 2))
    });
    let phrase = |text: &str| {
        text.chars()
            .zip(text.chars().skip(1))
            .map(|(a, b)| dictionary.pair_support(a, b))
            .sum::<f64>()
    };
    let candidate = rescued.or_else(|| {
        near.find(|x| {
            votes(pool, x) >= votes(pool, displaced).max(2) && phrase(x) > phrase(displaced)
        })
    });
    if let Some(text) = candidate {
        selected[slot] = text;
    }
}

// Predict from the final hypotheses without conditioning each edit on
// earlier pruning. A character need not have appeared in any old path.
fn independent(
    seed: &str,
    locations: &[Position],
    predictions: &[Vec<(char, f64)>],
    width: usize,
) -> Result<Vec<String>> {
    let mut paths = vec![(seed.to_owned(), 0.0)];
    for (position, choices) in locations.iter().zip(predictions) {
        let mut next = Vec::new();
        for (path, score) in paths {
            let (start, old) = path
                .char_indices()
                .nth(position.offset)
                .context("Missing masked position")?;
            for &(c, value) in choices {
                let total = score + value;
                let index = next.partition_point(|(_, s)| *s >= total);
                if index >= width {
                    break;
                }
                let mut text = path.clone();
                text.replace_range(start..start + old.len_utf8(), c.encode_utf8(&mut [0; 4]));
                next.insert(index, (text, total));
                next.truncate(width);
            }
        }
        paths = next;
    }
    Ok(paths.into_iter().map(|(text, _)| text).collect())
}

fn predict_edits(
    pools: &mut [Pool],
    locations: &[Vec<Position>],
    session: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    let mut tasks = Vec::new();
    let mut masks = Vec::new();
    let mut texts = Vec::new();
    let mut seeds = Vec::new();
    for (row, (pool, positions)) in pools.iter().zip(locations).enumerate() {
        let best = pool.mix_ranked.first().context("Missing winner")?;
        let leader = pool
            .scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .context("Missing scores")?;
        let other = &pool.candidates[leader.0];
        let width = if *leader.1 < 0.0 { 96 } else { 16 };
        for seed in std::iter::once(best).chain((other != best && *leader.1 < 0.0).then_some(other))
        {
            seeds.push((row, seed.clone(), width, tasks.len()));
            for position in positions {
                tasks.push(position);
                masks.push((position.offset, 1));
                texts.push(seed.as_str());
            }
        }
    }
    let mut predictions = vec![Vec::new(); tasks.len()];
    batches(
        session,
        vocab,
        &texts,
        "context",
        Some(&masks),
        |i, logits| {
            ensure!(logits.len() == 2 * vocab.len(), "Unexpected mask width");
            let choices = &mut predictions[i];
            for &(c, id) in &tasks[i].choices {
                ensure!(logits[id].is_finite(), "Invalid masked score");
                choices.push((c, f64::from(logits[id])));
            }
            choices.sort_by(|a, b| b.1.total_cmp(&a.1));
            Ok(())
        },
    )?;
    for (row, seed, width, start) in seeds {
        let additions = independent(&seed, &locations[row], &predictions[start..], width)?;
        merge_candidates(&mut pools[row].candidates, &additions);
    }
    Ok(())
}

pub(super) fn complete(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    ranker: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    for (i, (group, chunk)) in pools.chunks_mut(256).zip(inputs.chunks(256)).enumerate() {
        for pool in &mut *group {
            pool.mix_ranked = pool
                .rank_with(Some(dictionary))
                .into_iter()
                .cloned()
                .collect();
            pool.mix_size = pool.candidates.len();
        }
        let locations = chunk
            .iter()
            .map(|text| positions(dictionary, vocab, text))
            .collect::<Result<Vec<_>>>()?;
        predict_edits(group, &locations, session, vocab)?;
        let texts = group
            .iter()
            .flat_map(|p| &p.candidates[p.mix_size..])
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut scores = sentence_scores(ranker, vocab, &texts)?.into_iter();
        for pool in group {
            pool.scores
                .extend(scores.by_ref().take(pool.candidates.len() - pool.mix_size));
        }
        if inputs.len() > 256 {
            use std::io::Write;
            writeln!(
                std::io::stderr(),
                "Masked {} of {} inputs",
                ((i + 1) * 256).min(inputs.len()),
                inputs.len()
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HashMap, Position, Result, extend, positions};
    use googletest::prelude::{assert_that, eq};

    #[test]
    fn independent_masks_can_replace_both_sides_of_copied_text() -> Result<()> {
        let locations = [0, 3].map(|offset| Position {
            offset,
            choices: Vec::new(),
        });
        let logits = [
            vec![('喝', 1.0), ('河', 0.0)],
            vec![('杯', 2.0), ('北', 0.0)],
        ];
        let paths = super::independent("河AI北", &locations, &logits, 2)?;
        assert_that!(paths, eq(vec!["喝AI杯".to_owned(), "河AI杯".to_owned()]));
        Ok(())
    }

    #[test]
    fn recombines_only_at_shared_characters() {
        let mut pool = super::super::Search {
            single: ["甲乙丙", "丁乙戊", "己庚辛"].map(str::to_owned).to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        super::recombine(&mut pool, &mandarin::Dictionary::new("", ""));
        assert_that!(pool.candidates.contains(&"甲乙戊".to_owned()), eq(true));
        assert_that!(pool.candidates.contains(&"甲庚辛".to_owned()), eq(false));
    }

    #[test]
    fn restores_a_low_confidence_leader_without_displacing_consensus() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(str::to_owned);
        let mut pool = super::super::Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.span_size = texts.len();
        pool.span_ranked = vec![texts[5].clone()];
        pool.scores = vec![-2.0, -3.0, -4.0, -5.0, -6.0, -1.0];
        let order = texts.iter().map(|text| (text, 0.0)).collect::<Vec<_>>();
        let mut five = texts[..5].iter().collect::<Vec<_>>();
        super::protect(
            &pool,
            &order,
            &mut five,
            &[&texts[4]],
            &mandarin::Dictionary::new("", ""),
        );
        assert_that!(
            five,
            eq(vec![&texts[0], &texts[1], &texts[2], &texts[5], &texts[4]])
        );
    }

    #[test]
    fn explores_two_edits_before_choosing_a_sentence() -> Result<()> {
        let mut first = Vec::new();
        let initial = ("河北".to_owned(), 0.0);
        let position = Position {
            offset: 0,
            choices: vec![('河', 0), ('喝', 1)],
        };
        extend(&mut first, &initial, &position, &[1.0, 0.8], 5)?;
        let mut second = Vec::new();
        let position = Position {
            offset: 1,
            choices: vec![('北', 0), ('杯', 1)],
        };
        extend(&mut second, &first[0], &position, &[10.0, 10.0], 5)?;
        extend(&mut second, &first[1], &position, &[0.0, 4.0], 5)?;
        assert_that!(second[0].0.as_str(), eq("喝杯"));
        Ok(())
    }

    #[test]
    fn preserves_offsets_across_uppercase_words_and_punctuation() -> Result<()> {
        let dictionary = mandarin::Dictionary::new("河 河 [he2]\n北 北 [bei3]", "");
        let vocab = HashMap::from([("河".to_owned(), 0), ("北".to_owned(), 1)]);
        let locations = positions(&dictionary, &vocab, "AI he，bei")?;
        assert_that!(locations.len(), eq(2));
        assert_that!(locations[0].offset, eq(3));
        assert_that!(locations[1].offset, eq(5));
        Ok(())
    }
}
