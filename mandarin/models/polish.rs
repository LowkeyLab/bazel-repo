//! Score single substitutions across the complete pool, then verify finalists.
use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use ort::session::Session;

use super::{Pool, batches, beam, cloze, is_hanzi, merge_candidates};

type Column = BTreeMap<char, f64>;
type Vocab = HashMap<String, i64>;

// Compare each character to the strongest homophone under the same mask.
// Use the better of two contexts to avoid propagating a single early error.
fn evidence(
    anchors: &[&str],
    input: &str,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &Vocab,
) -> Result<Vec<Column>> {
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut columns = vec![Column::new(); anchors[0].chars().count()];
    let mut offset = 0;
    let mut masks = Vec::new();
    let mut inputs = Vec::new();
    let mut choices = Vec::new();
    for unit in paths.first().context("Missing alignment")? {
        if unit.value.starts_with(is_hanzi) {
            let mut ids = Vec::new();
            for word in dictionary.homophones(unit.source) {
                if let (Some(&id), Some(c)) = (vocab.get(word), word.chars().next()) {
                    ids.push((c, usize::try_from(id)?));
                }
            }
            for &anchor in anchors {
                masks.push((offset, 1));
                inputs.push(anchor);
            }
            choices.push(ids);
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    batches(
        session,
        vocab,
        &inputs,
        "context",
        Some(&masks),
        |i, row| {
            let ids = &choices[i / anchors.len()];
            let peak = ids
                .iter()
                .map(|&(_, id)| row[id])
                .fold(f32::NEG_INFINITY, f32::max);
            let col = columns
                .get_mut(masks[i].0)
                .context("Invalid character position")?;
            for &(c, id) in ids {
                let score = f64::from(row[id] - peak);
                let entry = col.entry(c).or_insert(score);
                *entry = entry.max(score);
            }
            Ok(())
        },
    )?;
    Ok(columns)
}

fn neighbors(
    pool: &[String],
    columns: &[Column],
    dictionary: &mandarin::Dictionary,
) -> (Vec<String>, Vec<String>) {
    let mut old = Vec::new();
    let mut new = Vec::new();
    let mut seen = pool.iter().cloned().collect::<HashSet<_>>();
    let options = columns
        .iter()
        .map(|col| {
            let mut choices = col.iter().collect::<Vec<_>>();
            choices.sort_by(|a, b| b.1.total_cmp(a.1));
            choices.truncate(6);
            choices
        })
        .collect::<Vec<_>>();
    for text in pool {
        let mut chars = text.chars().collect::<Vec<_>>();
        if chars.len() != columns.len() {
            continue;
        }
        let score = |i: usize, c: char| {
            columns[i]
                .get(&c)
                .copied()
                .unwrap_or(if columns[i].is_empty() { 0. } else { -20. })
        };
        let total = chars
            .iter()
            .enumerate()
            .map(|(i, &c)| score(i, c))
            .sum::<f64>()
            + chars
                .windows(2)
                .map(|w| 0.4 * dictionary.pair_support(w[0], w[1]))
                .sum::<f64>();
        old.push((text.clone(), total));
        for (i, choices) in options.iter().enumerate() {
            let before = chars[i];
            for &(&c, &value) in choices {
                if c == before {
                    continue;
                }
                let pairs = |x| {
                    i.checked_sub(1)
                        .map_or(0., |j| dictionary.pair_support(chars[j], x))
                        + chars
                            .get(i + 1)
                            .map_or(0., |&right| dictionary.pair_support(x, right))
                };
                let updated =
                    0.4_f64.mul_add(pairs(c) - pairs(before), total - score(i, before) + value);
                chars[i] = c;
                let word = chars.iter().collect::<String>();
                chars[i] = before;
                if seen.insert(word.clone()) {
                    new.push((word, updated));
                }
            }
        }
    }
    let ranked = |mut rows: Vec<(String, f64)>, limit| {
        rows.sort_by(|a, b| b.1.total_cmp(&a.1));
        rows.into_iter().take(limit).map(|x| x.0).collect()
    };
    (ranked(old, 32), ranked(new, 192))
}

fn choose(pool: &Pool, texts: &[String], values: &[f64], prior: &[String]) -> Vec<String> {
    let mut out = pool.cloze.clone();
    if out != pool.phrases {
        return out;
    }
    let score = |s: &String| {
        texts
            .iter()
            .position(|t| t == s)
            .map_or(f64::INFINITY, |i| values[i])
    };
    let Some((i, &best)) = values
        .iter()
        .enumerate()
        .filter(|(i, _)| !out.contains(&texts[*i]))
        .max_by(|a, b| a.1.total_cmp(b.1))
    else {
        return out;
    };
    // When the sentence model has a confident prediction, respect
    // its explicit rejections even if another alternative looks better.
    if pool.logits.iter().any(|&v| v >= 4.)
        && pool
            .shortlist
            .iter()
            .zip(&pool.logits)
            .any(|(s, &v)| s == &texts[i] && v < 0.)
    {
        return out;
    }
    let lead = best - out.iter().map(score).fold(f64::NEG_INFINITY, f64::max);
    if lead < -6.0
        || (lead < 5. && !prior.contains(&texts[i]) && !pool.shortlist.contains(&texts[i]))
    {
        return out;
    }
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    // A candidate for fifth place can trail the leader. Compare
    // against the weakest replaceable alternative, keeping first place,
    // multi-direction consensus and the sentence classifier leader.
    let protected = if lead >= 4.0 { 1 } else { 3 };
    let slot = out
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, s)| {
            beam::votes(pool, s) < 3
                && !raw
                    .iter()
                    .take(protected)
                    .any(|&j| pool.candidates[j] == **s)
        })
        .min_by(|(_, a), (_, b)| score(a).total_cmp(&score(b)));
    if let Some((j, s)) = slot
        && best - score(s) >= 4.0
    {
        out[j].clone_from(&texts[i]);
    }
    out
}

// Missing scores cannot be compared to a real log probability. Reconsider
// an unscored slot only if the context winner beats all measured choices.
fn reconsider(pool: &Pool, prior: &[String], values: &[f64]) -> Option<Vec<String>> {
    let mut out = pool.cloze.clone();
    if out != pool.phrases {
        return None;
    }
    let (leader, &peak) = values
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    if out.contains(&prior[leader]) {
        return None;
    }
    let runner = prior
        .iter()
        .zip(values)
        .filter(|(s, _)| out.contains(s))
        .map(|(_, v)| *v)
        .max_by(f64::total_cmp)?;
    if peak - runner < 2.0 {
        return None;
    }
    let mut raw = (0..pool.scores.len()).collect::<Vec<_>>();
    raw.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    let slot = out.iter_mut().skip(1).rev().find(|s| {
        !prior.contains(s)
            && beam::votes(pool, s) < 2
            && !raw.iter().take(3).any(|&i| pool.candidates[i] == **s)
    })?;
    slot.clone_from(&prior[leader]);
    Some(out)
}

// Do not ask the model to score unknown tokens. Require the rare
// character to form a word with an adjacent character instead.
fn lexical(
    input: &str,
    seed: &str,
    dictionary: &mandarin::Dictionary,
    vocab: &Vocab,
) -> Result<Vec<String>> {
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut chars = seed.chars().collect::<Vec<_>>();
    let mut sounds = vec![None; chars.len()];
    let mut offset = 0;
    for unit in paths.first().context("Missing word alignment")? {
        if unit.value.starts_with(is_hanzi) && offset < chars.len() {
            sounds[offset] = Some(unit.source);
        }
        offset += unit.value.chars().count() + unit.gap.chars().count();
    }
    let mut edits = Vec::new();
    for (i, sound) in sounds.iter().enumerate() {
        let Some(sound) = sound else {
            continue;
        };
        let old = chars[i];
        if !is_hanzi(old) {
            continue;
        }
        let mut options = dictionary
            .homophones(sound)
            .filter(|w| !vocab.contains_key(*w))
            .filter_map(|s| s.chars().next())
            .peekable();
        if options.peek().is_none() {
            continue;
        }
        let mut pairs = Vec::new();
        for j in [i.checked_sub(1), Some(i)].into_iter().flatten() {
            if let (Some(Some(left)), Some(Some(right))) = (sounds.get(j), sounds.get(j + 1)) {
                let words = dictionary
                    .phrases(&format!("{right} {left}"))
                    .collect::<HashSet<_>>();
                pairs.push((j, words));
            }
        }
        let support = |text: &[char]| {
            pairs
                .iter()
                .map(|(j, words)| {
                    let (a, b) = (text[*j], text[*j + 1]);
                    dictionary.pair_support(a, b)
                        + if words.contains(&format!("{a}{b}")) {
                            2.
                        } else {
                            0.
                        }
                })
                .fold(0., f64::max)
        };
        if support(&chars) > 0. {
            continue;
        }
        for c in options {
            chars[i] = c;
            let value = support(&chars);
            if value > 0. {
                edits.push((chars.iter().collect::<String>(), value));
            }
        }
        chars[i] = old;
    }
    edits.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(edits.into_iter().map(|e| e.0).collect())
}

fn finish(
    pool: &mut Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    vocab: &Vocab,
    prior: &[String],
    values: &[f64],
) -> Result<()> {
    if let Some(out) = reconsider(pool, prior, values) {
        pool.polished = out;
    }
    let seed = pool.cloze.first().context("Missing initial choice")?;
    let words = lexical(input, seed, dictionary, vocab)?;
    merge_candidates(&mut pool.candidates, &words);
    if pool.polished == pool.cloze
        && pool.cloze == pool.phrases
        && let Some(word) = words.first()
        && !pool.polished.contains(word)
        && let Some((slot, _)) = pool
            .polished
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, s)| beam::votes(pool, s) < 3)
            .filter_map(|(i, s)| {
                pool.shortlist
                    .iter()
                    .position(|w| w == s)
                    .map(|j| (i, pool.logits[j]))
            })
            .filter(|(_, score)| *score < 0.)
            .min_by(|a, b| a.1.total_cmp(&b.1))
    {
        pool.polished[slot].clone_from(word);
    }
    Ok(())
}

pub(super) fn apply(
    pool: &mut Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &Vocab,
    prior: &[String],
    values: &[f64],
) -> Result<()> {
    pool.cloze_size = pool.candidates.len();
    pool.polished = pool.cloze.clone();
    let Some((leader, &peak)) = pool
        .logits
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
    else {
        return Ok(());
    };
    if peak >= 4.0 && pool.cloze.first() == pool.shortlist.get(leader) {
        return finish(pool, input, dictionary, vocab, prior, values);
    }
    let mut order = (0..prior.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| values[b].total_cmp(&values[a]));
    let first = pool.cloze.first().context("Missing earlier result")?;
    let mut anchors = vec![first.as_str()];
    if let Some(second) = order
        .iter()
        .map(|&i| &prior[i])
        .chain([&pool.shortlist[leader]])
        .find(|s| *s != first && s.chars().count() == first.chars().count())
    {
        anchors.push(second);
    }
    let columns = evidence(&anchors, input, dictionary, session, vocab)?;
    let (old, new) = neighbors(&pool.candidates, &columns, dictionary);
    merge_candidates(&mut pool.candidates, &new);
    let mut texts = pool.cloze.clone();
    for i in order.into_iter().take(4) {
        merge_candidates(&mut texts, &prior[i..=i]);
    }
    merge_candidates(&mut texts, &pool.shortlist[leader..=leader]);
    for rows in [&old, &new] {
        let mut included = 0;
        for word in rows {
            if texts.contains(word)
                || word
                    .chars()
                    .any(|c| is_hanzi(c) && !vocab.contains_key(&c.to_string()))
            {
                continue;
            }
            texts.push(word.clone());
            included += 1;
            if included == 6 {
                break;
            }
        }
    }
    texts.retain(|s| {
        s.chars().count() == columns.len()
            && s.chars()
                .all(|c| !is_hanzi(c) || vocab.contains_key(&c.to_string()))
    });
    if texts.is_empty() || pool.cloze != pool.phrases {
        return finish(pool, input, dictionary, vocab, prior, values);
    }
    let scores = cloze::likelihood(&texts, &pool.cloze, 1, session, vocab)?;
    pool.polished = choose(pool, &texts, &scores, prior);
    finish(pool, input, dictionary, vocab, prior, values)
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};
    #[test]
    fn a_fifth_choice_can_trail_the_winner_but_cannot_override_a_rejection() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(String::from);
        let mut pool = super::super::Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.cloze = texts[..5].to_vec();
        pool.phrases = pool.cloze.clone();
        pool.shortlist = texts.to_vec();
        pool.scores = vec![5., 4., 3., 2., 1., 0.];
        pool.logits = vec![2., 1., 0., -1., -2., -1.];
        let values = [-1., -2., -3., -4., -9., -5.];
        let mut expected = pool.cloze.clone();
        expected[4].clone_from(&texts[5]);
        assert_that!(super::choose(&pool, &texts, &values, &[]), eq(&expected));
        pool.logits[0] = 5.;
        assert_that!(super::choose(&pool, &texts, &values, &[]), eq(&pool.cloze));
    }
    #[test]
    fn unscored_slot_does_not_block_a_supported_winner() {
        let texts = ["甲", "乙", "丙", "丁", "戊", "己"].map(String::from);
        let mut pool = super::super::Search {
            single: texts.to_vec(),
            pair: Vec::new(),
        }
        .finish(&[]);
        pool.cloze = texts[..5].to_vec();
        pool.phrases = pool.cloze.clone();
        pool.scores = vec![5., 4., 3., 2., 1., 0.];
        let measured = ["甲", "乙", "丙", "丁", "己"].map(String::from);
        let values = [-3., -4., -5., -6., 0.];
        assert_that!(
            super::reconsider(&pool, &measured, &values),
            eq(&Some(measured.to_vec()))
        );
        pool.beams = vec![vec![texts[4].clone()]; 2];
        assert_that!(super::reconsider(&pool, &measured, &values), eq(&None));
    }

    #[test]
    fn unknown_homophone_needs_lexical_support() -> anyhow::Result<()> {
        let dict = mandarin::Dictionary::new(
            "工 工 [gong1] /work/\n公 公 [gong1] /public/\n人 人 [ren2] /person/\n工人 工人 [gong1 ren2] /worker/",
            "",
        );
        let vocab = super::Vocab::from([(String::from("公"), 1), (String::from("人"), 2)]);
        let options = super::lexical("gong ren", "公人", &dict, &vocab)?;
        assert_that!(options, eq(&vec![String::from("工人")]));
        assert_that!(
            super::lexical("gong", "公", &dict, &vocab)?.is_empty(),
            eq(true)
        );
        Ok(())
    }
    #[test]
    fn edits_a_candidate_outside_the_first_five() {
        let dict = mandarin::Dictionary::new("", "");
        let texts = ["甲乙", "乙乙", "丙乙", "丁乙", "戊乙", "己乙"].map(String::from);
        let columns = [super::Column::new(), super::Column::from([('丁', 0.)])];
        let (_, new) = super::neighbors(&texts, &columns, &dict);
        assert_that!(new.contains(&String::from("己丁")), eq(true));
    }
}
