//! Revisit low-confidence sentences without the local edit limit.
use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use ort::session::Session;

use super::{Pool, batches, is_hanzi, merge_candidates, rank_cost, sentence_scores};

const WIDTH: usize = 5;

struct Position {
    offset: usize,
    choices: Vec<(char, usize)>,
}

struct State {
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
        if slot < WIDTH {
            let mut text = path.0.clone();
            text.replace_range(start..start + old.len_utf8(), c.encode_utf8(&mut [0; 4]));
            next.insert(slot, (text, score));
            next.truncate(WIDTH);
        }
    }
    Ok(())
}

fn sweep(
    states: &mut [State],
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    reverse: bool,
    paired: bool,
) -> Result<()> {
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
            let hide = paired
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
                let start = if reverse { vocab.len() } else { 0 };
                extend(
                    &mut next[row],
                    path,
                    position,
                    &logits[start..start + vocab.len()],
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
            states.push(State {
                positions,
                paths: Vec::new(),
            });
        }
        for (backward, paired) in [(false, true), (true, true), (false, false)] {
            for (pool, state) in group.iter().zip(&mut states) {
                if !state.positions.is_empty() {
                    state.paths = vec![(pool.span_ranked.first().context("No seed")?.clone(), 0.0)];
                }
            }
            sweep(&mut states, session, vocab, backward, paired)?;
            for (pool, state) in group.iter_mut().zip(&mut states) {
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

// Retain the strongest agreements even when the sentence classifier
// assigns a low score to an uncommon phrase.
pub(super) fn select<'a>(pool: &Pool, mut order: Vec<(&'a String, f64)>) -> Vec<&'a String> {
    let mut counts = HashMap::<(usize, char), u32>::new();
    for text in pool.beams.iter().flatten().chain(&pool.span_ranked) {
        for key in text.chars().enumerate() {
            *counts.entry(key).or_default() += 1;
        }
    }
    // Reward support at each character even if no two sentences match.
    for (text, value) in &mut order {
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
    order
        .into_iter()
        .filter_map(|(text, _)| {
            if agreed.contains(&text) {
                return Some(text);
            }
            remaining = remaining.checked_sub(1)?;
            Some(text)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{HashMap, Position, Result, extend, positions};
    use googletest::prelude::{assert_that, eq};

    #[test]
    fn explores_two_edits_before_choosing_a_sentence() -> Result<()> {
        let mut first = Vec::new();
        let initial = ("河北".to_owned(), 0.0);
        let position = Position {
            offset: 0,
            choices: vec![('河', 0), ('喝', 1)],
        };
        extend(&mut first, &initial, &position, &[1.0, 0.8])?;
        let mut second = Vec::new();
        let position = Position {
            offset: 1,
            choices: vec![('北', 0), ('杯', 1)],
        };
        extend(&mut second, &first[0], &position, &[10.0, 10.0])?;
        extend(&mut second, &first[1], &position, &[0.0, 4.0])?;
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
