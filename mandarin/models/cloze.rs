//! Search across word boundaries and check disputed readings in context.
use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use ort::session::Session;

use super::{Pool, batches, beam, is_hanzi, merge_candidates};

type Vocab = HashMap<String, i64>;
type Column = BTreeMap<char, f64>;

// The span encoder returns logits for both ends, even when the
// interior crosses a word boundary. Share each observation between
// the two positions and average over the possible window lengths.
fn emissions(
    input: &str,
    seed: &str,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &Vocab,
) -> Result<Vec<Column>> {
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let chars = seed.chars().collect::<Vec<_>>();
    let mut choices = vec![BTreeMap::new(); chars.len()];
    let mut offset = 0;
    for unit in paths.first().context("Missing alignment")? {
        if unit.value.starts_with(is_hanzi) {
            let column = choices.get_mut(offset).context("Missing syllable")?;
            for word in dictionary.homophones(unit.source) {
                if let (Some(&id), Some(c)) = (vocab.get(word), word.chars().next()) {
                    column.insert(c, usize::try_from(id)?);
                }
            }
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let mut windows = Vec::new();
    for i in 0..chars.len() {
        for size in 1..=4.min(chars.len() - i) {
            if choices[i + size - 1].is_empty() {
                break;
            }
            windows.push((i, size));
        }
    }
    let mut columns = vec![Column::new(); chars.len()];
    let mut counts = vec![0.; chars.len()];
    batches(
        session,
        vocab,
        &vec![seed; windows.len()],
        "context",
        Some(&windows),
        |j, row| {
            ensure!(row.len() == 2 * vocab.len(), "Unexpected context width");
            let (start, len) = windows[j];
            for (k, index) in [start, start + len - 1].into_iter().enumerate().take(len) {
                for (&c, &id) in &choices[index] {
                    *columns[index].entry(c).or_default() += f64::from(row[k * vocab.len() + id]);
                }
                counts[index] += 1.;
            }
            Ok(())
        },
    )?;
    for ((column, count), c) in columns.iter_mut().zip(counts).zip(chars) {
        if column.is_empty() {
            column.insert(c, 0.);
        } else {
            for value in column.values_mut() {
                *value /= count;
            }
        }
    }
    Ok(columns)
}

fn paths(columns: &[Column], dictionary: &mandarin::Dictionary) -> Vec<String> {
    let mut paths = vec![(String::new(), None, 0.)];
    for column in columns {
        let mut options = column.iter().collect::<Vec<_>>();
        options.sort_by(|a, b| b.1.total_cmp(a.1));
        let mut next = Vec::new();
        for (&c, &score) in options.into_iter().take(10) {
            for (prefix, last, prior) in &paths {
                let pair = last.map_or(0., |prev| dictionary.pair_support(prev, c));
                next.push((
                    format!("{prefix}{c}"),
                    Some(c),
                    0.45_f64.mul_add(pair, prior + score),
                ));
            }
        }
        next.sort_by(|a, b| b.2.total_cmp(&a.2));
        next.truncate(64);
        paths = next;
    }
    paths.into_iter().map(|x| x.0).collect()
}

// Score the same positions in every sentence. Normalize against the
// whole vocabulary because each mask sees a different context.
// Log probabilities are nonpositive. A partial sum strictly below
// every completed challenger cannot catch up, even with perfect scores
// at the remaining positions. Keep ties for deterministic tie breaking.
fn survivors(challengers: &[usize], keep: usize, values: &[f64]) -> Vec<usize> {
    let floor = challengers
        .iter()
        .take(keep)
        .map(|&j| values[j])
        .fold(f64::INFINITY, f64::min);
    challengers
        .iter()
        .skip(keep)
        .copied()
        .filter(|&j| values[j] >= floor)
        .collect()
}

// The first pass needs the four strongest sentences for the next
// search. The second needs only the strongest challenger. Both need
// every incumbent's exact score to choose the replacement slot.
pub(super) fn likelihood(
    texts: &[String],
    incumbents: &[String],
    keep: usize,
    session: &mut Session,
    vocab: &Vocab,
) -> Result<Vec<f64>> {
    let chars = texts
        .iter()
        .map(|s| s.chars().collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let disputed = chars[0]
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| (is_hanzi(c) && chars.iter().any(|s| s[i] != c)).then_some(i))
        .collect::<Vec<_>>();
    let mut values = vec![0.; texts.len()];
    let mut challengers = Vec::new();
    let mut tasks = Vec::new();
    for (j, s) in texts.iter().enumerate() {
        if !incumbents.contains(s) {
            challengers.push(j);
        }
    }
    let split = 2.min(disputed.len());
    for (k, &i) in disputed.iter().enumerate() {
        for j in 0..texts.len() {
            if k < split || !challengers.iter().skip(keep).any(|&x| x == j) {
                tasks.push((j, i));
            }
        }
    }
    score_masks(texts, &chars, &tasks, session, vocab, &mut values)?;
    tasks.clear();
    let remaining = survivors(&challengers, keep, &values);
    for &i in &disputed[split..] {
        for &j in &remaining {
            tasks.push((j, i));
        }
    }
    score_masks(texts, &chars, &tasks, session, vocab, &mut values)?;
    Ok(values)
}

fn score_masks(
    texts: &[String],
    chars: &[Vec<char>],
    tasks: &[(usize, usize)],
    session: &mut Session,
    vocab: &Vocab,
    values: &mut [f64],
) -> Result<()> {
    let inputs = tasks
        .iter()
        .map(|&(j, _)| texts[j].as_str())
        .collect::<Vec<_>>();
    let masks = tasks.iter().map(|&(_, i)| (i, 1)).collect::<Vec<_>>();
    batches(
        session,
        vocab,
        &inputs,
        "context",
        Some(&masks),
        |k, row| {
            let (j, i) = tasks[k];
            let id = usize::try_from(
                *vocab
                    .get(&chars[j][i].to_string())
                    .context("Unknown masked character")?,
            )?;
            let logits = &row[..vocab.len()];
            let peak = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let normalizer = logits
                .iter()
                .map(|&v| f64::from(v - peak).exp())
                .sum::<f64>();
            values[j] += f64::from(logits[id] - peak) - normalizer.ln();
            Ok(())
        },
    )
}

fn choose(pool: &Pool, texts: &[String], values: &[f64]) -> Vec<String> {
    let mut out = pool.phrases.clone();
    let Some((i, &best)) = values.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) else {
        return out;
    };
    let score = |s: &String| {
        texts
            .iter()
            .position(|t| t == s)
            .map_or(f64::INFINITY, |i| values[i])
    };
    if out.contains(&texts[i])
        || best - out.iter().map(score).fold(f64::NEG_INFINITY, f64::max) < 2.0
    {
        return out;
    }
    // A new edit lacks a sentence score. Only let it displace a
    // selected candidate if the sentence model rejected every choice.
    if !pool.shortlist.contains(&texts[i])
        && pool
            .shortlist
            .iter()
            .zip(&pool.logits)
            .any(|(s, &value)| value >= 0. && out.contains(s))
    {
        return out;
    }
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    if let Some(slot) = out
        .iter_mut()
        .skip(1)
        .filter(|s| {
            beam::votes(pool, s) < 2 && !raw.iter().take(3).any(|&i| pool.candidates[i] == **s)
        })
        .min_by(|a, b| score(a).total_cmp(&score(b)))
    {
        slot.clone_from(&texts[i]);
    }
    out
}

// Evaluate the same edit against several different sentence contexts.
// One mask supplies scores for every homophone at that position.
fn replacements(
    pool: &Pool,
    columns: &[Column],
    texts: &[String],
    session: &mut Session,
    vocab: &Vocab,
) -> Result<Vec<String>> {
    let mut seeds = pool.phrases.clone();
    merge_candidates(&mut seeds, &pool.candidates[..12.min(pool.phrase_size)]);
    for list in &pool.beams {
        merge_candidates(&mut seeds, &list[..2.min(list.len())]);
    }
    seeds.retain(|s| {
        s.chars().count() == columns.len()
            && s.chars()
                .all(|c| !is_hanzi(c) || vocab.contains_key(&c.to_string()))
    });
    let chars = seeds
        .iter()
        .map(|s| s.chars().collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut inputs = Vec::new();
    let mut masks = Vec::new();
    let mut tasks = Vec::new();
    let mut seen = HashSet::new();
    for (j, seed) in seeds.iter().enumerate() {
        for (i, column) in columns.iter().enumerate() {
            if column.len() < 2 {
                continue;
            }
            let mut key = chars[j].clone();
            key[i] = '\0';
            if seen.insert(key) {
                inputs.push(seed.as_str());
                masks.push((i, 1));
                tasks.push((j, i));
            }
        }
    }
    let mut edits = Vec::new();
    batches(
        session,
        vocab,
        &inputs,
        "context",
        Some(&masks),
        |k, row| {
            let (j, i) = tasks[k];
            let id = |c: char| -> Result<usize> {
                Ok(usize::try_from(
                    *vocab.get(&c.to_string()).context("Missing homophone")?,
                )?)
            };
            let old = chars[j][i];
            let mut choices = Vec::new();
            for &c in columns[i].keys() {
                if old != c {
                    choices.push((c, row[id(c)?]));
                }
            }
            choices.sort_by(|a, b| b.1.total_cmp(&a.1));
            for (c, value) in choices.into_iter().take(4) {
                let mut word = chars[j].clone();
                word[i] = c;
                let text = word.into_iter().collect::<String>();
                if !texts.contains(&text) {
                    edits.push((text, value - row[id(old)?]));
                }
            }
            Ok(())
        },
    )?;
    edits.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(edits.into_iter().take(128).map(|e| e.0).collect())
}

pub(super) fn apply(
    pool: &mut Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &Vocab,
    polish: bool,
) -> Result<()> {
    pool.phrase_size = pool.candidates.len();
    pool.cloze = pool.phrases.clone();
    let mut order = (0..pool.logits.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| pool.logits[b].total_cmp(&pool.logits[a]));
    let Some(&leader) = order.first() else {
        return Ok(());
    };
    if pool.logits[leader] >= 3.0 {
        if polish {
            return super::polish::apply(pool, input, dictionary, session, vocab, &[], &[]);
        }
        return Ok(());
    }
    let seed = &pool.shortlist[leader];
    let columns = emissions(input, seed, dictionary, session, vocab)?;
    let generated = paths(&columns, dictionary);
    merge_candidates(&mut pool.candidates, &generated);
    let mut texts = pool.phrases.clone();
    for i in order.into_iter().take(5) {
        merge_candidates(&mut texts, &pool.shortlist[i..=i]);
    }
    merge_candidates(&mut texts, &generated[..generated.len().min(8)]);
    let included = texts.iter().cloned().collect::<HashSet<_>>();
    let mut others = pool
        .candidates
        .iter()
        .filter(|s| !included.contains(*s))
        .map(|s| {
            let total = s
                .chars()
                .zip(&columns)
                .map(|(c, col)| col.get(&c).copied().unwrap_or(-100.))
                .sum::<f64>();
            (s, total)
        })
        .collect::<Vec<_>>();
    others.sort_by(|a, b| b.1.total_cmp(&a.1));
    texts.extend(others.into_iter().take(4).map(|x| x.0.clone()));
    texts.retain(|s| {
        s.chars().count() == columns.len()
            && s.chars()
                .all(|c| !is_hanzi(c) || vocab.contains_key(&c.to_string()))
    });
    if texts.is_empty() {
        return Ok(());
    }
    let edits = replacements(pool, &columns, &texts, session, vocab)?;
    merge_candidates(&mut pool.candidates, &edits);
    merge_candidates(&mut texts, &edits[..edits.len().min(8)]);
    let values = likelihood(&texts, &pool.phrases, 4, session, vocab)?;
    pool.cloze = choose(pool, &texts, &values);
    if polish {
        super::polish::apply(pool, input, dictionary, session, vocab, &texts, &values)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};
    #[test]
    fn pruning_keeps_ties_and_ignores_incumbent_scores() {
        let values = [-100., -1., -3., -4., -3., -2.];
        let candidates = [1, 2, 3, 4, 5];
        assert_that!(super::survivors(&candidates, 2, &values), eq(&vec![4, 5]));
        assert_that!(
            super::survivors(&candidates, 1, &values),
            eq(&Vec::<usize>::new())
        );
    }
    #[test]
    fn keeps_first_and_demands_contextual_gain() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(String::from);
        let mut pool = super::super::Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.phrases = texts[..5].to_vec();
        pool.scores = vec![5., 4., 3., 2., 1., 0.];
        assert_that!(
            super::choose(&pool, &texts, &[-3., -2., -4., -5., -6., -1.]),
            eq(&pool.phrases)
        );
        let mut expected = pool.phrases.clone();
        expected[4].clone_from(&texts[5]);
        assert_that!(
            super::choose(&pool, &texts, &[-3., -2., -4., -5., -6., 0.]),
            eq(&expected)
        );
        pool.shortlist = pool.phrases.clone();
        pool.logits = vec![-1., -1., 0., -1., -1.];
        assert_that!(
            super::choose(&pool, &texts, &[-3., -2., -4., -5., -6., 0.]),
            eq(&pool.phrases)
        );
        pool.logits[2] = -1.;
        assert_that!(
            super::choose(&pool, &texts, &[-3., -2., -4., -5., -6., 0.]),
            eq(&expected)
        );
    }
}
