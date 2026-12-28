//! Rescore complete sentences with the original `MacBERT` correction head.
use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result, ensure};
use ort::session::Session;

use super::{Pool, batches, beam, is_hanzi, merge_candidates};

type Vocab = HashMap<String, i64>;

struct Position {
    offset: usize,
    choices: Vec<(char, usize)>,
}

fn positions(
    input: &str,
    dictionary: &mandarin::Dictionary,
    vocab: &Vocab,
) -> Result<Vec<Position>> {
    let paths = dictionary.dictionary_only(input, true, &HashMap::new(), 0..0);
    let mut offset = 0;
    let mut result = Vec::new();
    for unit in paths.first().context("Missing alignment")? {
        if unit.value.starts_with(is_hanzi) {
            let mut choices = Vec::new();
            for s in dictionary.homophones(unit.source) {
                if let (Some(c), Some(&id)) = (s.chars().next(), vocab.get(s)) {
                    choices.push((c, usize::try_from(id)?));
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

fn seeds(pool: &Pool, vocab: &Vocab) -> Vec<String> {
    let mut order = (0..pool.logits.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| pool.logits[b].total_cmp(&pool.logits[a]));
    let mut texts = pool.polished.clone();
    for i in order.into_iter().take(8) {
        merge_candidates(&mut texts, &pool.shortlist[i..=i]);
    }
    for list in &pool.beams {
        merge_candidates(&mut texts, &list[..2.min(list.len())]);
    }
    merge_candidates(&mut texts, &pool.candidates[..pool.candidates.len().min(6)]);
    texts.retain(|s| {
        s.chars()
            .all(|c| !is_hanzi(c) || vocab.contains_key(&c.to_string()))
    });
    texts
}

// Accumulate log probabilities of the observed characters. Propose
// one correction at a time and a joint edit across independent offsets.
fn evaluate(
    text: &str,
    logits: &[f32],
    vocab: &Vocab,
    sites: &[Position],
    edits: &mut Vec<(String, f64)>,
) -> Result<f64> {
    let mut chars = text.chars().collect::<Vec<_>>();
    ensure!(
        logits.len() >= (chars.len() + 2) * vocab.len(),
        "Invalid correction width"
    );
    let mut total = 0.;
    for (i, c) in chars.iter().enumerate() {
        if !is_hanzi(*c) {
            continue;
        }
        let id = usize::try_from(*vocab.get(&c.to_string()).context("Unknown character")?)?;
        let row = &logits[(i + 1) * vocab.len()..(i + 2) * vocab.len()];
        let peak = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let normalizer = row.iter().map(|&x| f64::from(x - peak).exp()).sum::<f64>();
        total += f64::from(row[id] - peak) - normalizer.ln();
    }
    let mut joint = chars.clone();
    let mut combined = total;
    for pos in sites {
        let i = pos.offset;
        let Some(&c) = chars.get(i) else {
            continue;
        };
        let Some(&id) = vocab.get(&c.to_string()) else {
            continue;
        };
        let row = &logits[(i + 1) * vocab.len()..(i + 2) * vocab.len()];
        let mut alts = pos
            .choices
            .iter()
            .copied()
            .filter(|&(x, _)| x != c)
            .collect::<Vec<_>>();
        alts.sort_by(|a, b| row[b.1].total_cmp(&row[a.1]));
        for (j, (alt, other)) in alts.into_iter().take(3).enumerate() {
            let gain = f64::from(row[other] - row[usize::try_from(id)?]);
            chars[i] = alt;
            edits.push((chars.iter().collect(), total + gain));
            if j == 0 && gain > 0. {
                joint[i] = alt;
                combined += gain;
            }
        }
        chars[i] = c;
    }
    if combined > total {
        edits.push((joint.into_iter().collect(), combined));
    }
    Ok(total)
}

fn choose(pool: &Pool, texts: &[String], scores: &[f64]) -> Vec<String> {
    let mut out = pool.polished.clone();
    let score = |s: &String| texts.iter().position(|t| t == s).map(|i| scores[i]);
    let Some((i, &best)) = scores
        .iter()
        .enumerate()
        .filter(|(i, _)| !out.contains(&texts[*i]))
        .max_by(|a, b| a.1.total_cmp(b.1))
    else {
        return out;
    };
    let peak = out
        .iter()
        .filter_map(score)
        .fold(f64::NEG_INFINITY, f64::max);
    if best < -3.0 || best < peak - 1.0 {
        return out;
    }
    let mut order = (0..pool.scores.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| pool.scores[b].total_cmp(&pool.scores[a]));
    // Keep unscored entries and the classifier's strongest predictions.
    // Require a wider margin to overrule agreement between beams.
    if let Some((slot, _)) = out
        .iter_mut()
        .skip(1)
        .filter_map(|s| {
            let value = score(s)?;
            let protected = order.iter().take(3).any(|&j| pool.candidates[j] == *s);
            let consensus = beam::votes(pool, s) >= 2;
            let override_consensus = best >= peak + 1.0 && best - value >= 5.0;
            (!protected && (!consensus || override_consensus)).then_some((s, value))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .filter(|(_, value)| best - value >= 3.0)
    {
        slot.clone_from(&texts[i]);
    }
    out
}

// Revisit whole words after contextual search. Interleave seeds so a
// single sentence with many dictionary matches cannot exhaust the budget.
fn word_edits(
    pool: &Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    vocab: &Vocab,
    texts: &[String],
) -> Result<Vec<String>> {
    let spans = super::phrases::spans(input, dictionary)?;
    let mut seen = pool
        .candidates
        .iter()
        .map(String::as_str)
        .chain(texts.iter().map(String::as_str))
        .collect::<HashSet<_>>();
    let mut changes = Vec::new();
    for seed in texts.iter().take(16) {
        for (rank, text) in super::phrases::alternatives(seed, &spans, dictionary)
            .into_iter()
            .enumerate()
        {
            if !seen.contains(text.as_str())
                && text
                    .chars()
                    .all(|c| !is_hanzi(c) || vocab.contains_key(&c.to_string()))
            {
                changes.push((rank, text));
            }
        }
    }
    changes.sort_by_key(|e| e.0);
    Ok(changes
        .iter()
        .filter(|e| seen.insert(e.1.as_str()))
        .take(32)
        .map(|e| e.1.clone())
        .collect())
}

fn rescore(
    session: &mut Session,
    vocab: &Vocab,
    texts: &mut Vec<String>,
    scores: &mut Vec<f64>,
    more: Vec<String>,
) -> Result<()> {
    let refs = more.iter().map(String::as_str).collect::<Vec<_>>();
    let start = scores.len();
    scores.resize(start + refs.len(), 0.);
    batches(session, vocab, &refs, "denoise", None, |i, row| {
        scores[start + i] = evaluate(&more[i], row, vocab, &[], &mut Vec::new())?;
        Ok(())
    })?;
    texts.extend(more);
    Ok(())
}

pub(super) fn apply(
    pool: &mut Pool,
    input: &str,
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &Vocab,
) -> Result<()> {
    pool.polish_size = pool.candidates.len();
    pool.denoised = pool.polished.clone();
    if pool
        .logits
        .iter()
        .enumerate()
        .any(|(i, &v)| v >= 4. && pool.polished.first() == pool.shortlist.get(i))
    {
        return Ok(());
    }
    let sites = positions(input, dictionary, vocab)?;
    let mut texts = seeds(pool, vocab);
    let mut edits = Vec::new();
    let mut scores = vec![0.; texts.len()];
    let refs = texts.iter().map(String::as_str).collect::<Vec<_>>();
    batches(session, vocab, &refs, "denoise", None, |i, row| {
        scores[i] = evaluate(&texts[i], row, vocab, &sites, &mut edits)?;
        Ok(())
    })?;
    edits.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut seen = texts.iter().cloned().collect::<HashSet<_>>();
    let more = edits
        .into_iter()
        .map(|e| e.0)
        .filter(|t| seen.insert(t.clone()))
        .take(24)
        .collect::<Vec<_>>();
    let start = texts.len();
    texts.extend(more);
    let words = word_edits(pool, input, dictionary, vocab, &texts)?;
    texts.extend(words);
    merge_candidates(&mut pool.candidates, &texts[start..]);
    // A sum of log probabilities cannot exceed zero. Even a perfect
    // challenger needs three log units of headroom to displace a seed.
    if !texts[..start]
        .iter()
        .zip(&scores)
        .any(|(s, &v)| v <= -3.0 && pool.polished.iter().skip(1).any(|t| t == s))
    {
        return Ok(());
    }
    let extra = texts.split_off(start);
    rescore(session, vocab, &mut texts, &mut scores, extra)?;
    pool.denoised = choose(pool, &texts, &scores);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Position, Vocab, evaluate};
    use googletest::prelude::{assert_that, eq};

    #[test]
    fn correction_skips_special_tokens() -> anyhow::Result<()> {
        let vocab = Vocab::from([(String::from("甲"), 0), (String::from("乙"), 1)]);
        let sites = [Position {
            offset: 0,
            choices: vec![('甲', 0), ('乙', 1)],
        }];
        let mut edits = Vec::new();
        let logits = [0., 0., 0., 5., 0., 0.];
        let original = evaluate("甲", &logits, &vocab, &sites, &mut edits)?;
        assert_that!(edits[0].0.as_str(), eq("乙"));
        let corrected = evaluate("乙", &logits, &vocab, &sites, &mut edits)?;
        assert_that!(corrected > original, eq(true));
        assert_that!(
            evaluate("甲", &logits[..4], &vocab, &sites, &mut edits).is_err(),
            eq(true)
        );
        Ok(())
    }

    #[test]
    fn unscored_alternative_does_not_block_a_supported_correction() {
        let selected = ["甲", "乙", "丙"].map(String::from).to_vec();
        let pool = super::Pool {
            polished: selected.clone(),
            beams: vec![selected.clone(), selected.clone()],
            ..Default::default()
        };
        let texts = ["甲", "丙", "丁"].map(String::from);
        assert_that!(
            super::choose(&pool, &texts, &[-4., -6., -2.]),
            eq(&selected)
        );
        let corrected = ["甲", "乙", "丁"].map(String::from).to_vec();
        assert_that!(
            super::choose(&pool, &texts, &[-4., -8., -2.]),
            eq(&corrected)
        );
    }
}
