use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use ort::{session::Session, value::Tensor};

use super::{Reference, is_hanzi};

type Choices = BTreeMap<char, BTreeSet<String>>;

fn encode(text: &str, vocab: &HashMap<String, i64>, width: usize) -> (Vec<i64>, Vec<i64>) {
    let mut ids = vec![101];
    ids.extend(
        text.chars()
            .map(|c| vocab.get(&c.to_string()).copied().unwrap_or(100)),
    );
    ids.push(102);
    let mut mask = vec![1; ids.len()];
    ids.resize(width, 0);
    mask.resize(width, 0);
    (ids, mask)
}

fn batches(
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    texts: &[&str],
    name: &str,
    positions: Option<&[usize]>,
    mut consume: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    let mut order: Vec<_> = (0..texts.len()).collect();
    order.sort_by_cached_key(|&i| texts[i].chars().count());
    for batch in order.chunks(32) {
        let width = texts[batch[batch.len() - 1]].chars().count() + 2;
        let mut ids = Vec::new();
        let mut masks = Vec::new();
        for &index in batch {
            let (mut tokens, mask) = encode(texts[index], vocab, width);
            if let Some(offsets) = positions {
                *tokens
                    .get_mut(offsets[index] + 1)
                    .context("Misaligned context mask")? = 103;
            }
            ids.extend(tokens);
            masks.extend(mask);
        }
        let shape = [batch.len(), width];
        let output = session.run(ort::inputs![
            Tensor::from_array((shape, ids))?,
            Tensor::from_array((shape, masks))?
        ])?;
        let (dims, values) = output
            .get(name)
            .context("Missing model output")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            !dims.is_empty() && usize::try_from(dims[0])? == batch.len() && !values.is_empty(),
            "Unexpected batch size"
        );
        for (&index, values) in batch
            .iter()
            .zip(values.chunks_exact(values.len() / batch.len()))
        {
            consume(index, values)?;
        }
    }
    Ok(())
}

fn sentence_score(scores: &[f32]) -> Result<f32> {
    match scores {
        [score] if score.is_finite() => Ok(*score),
        _ => anyhow::bail!("Invalid sentence score"),
    }
}

fn decode(text: &str, values: &[f32], labels: &[String], choices: &Choices) -> Result<Vec<String>> {
    text.chars()
        .enumerate()
        .map(|(index, c)| {
            if !is_hanzi(c) {
                return Ok(c.to_string());
            }
            let start = (index + 1) * labels.len();
            let scores = values
                .get(start..start + labels.len())
                .context("Unexpected reading shape")?;
            let best = choices
                .get(&c)
                .map_or_else(
                    || (0..labels.len()).max_by(|&a, &b| scores[a].total_cmp(&scores[b])),
                    |allowed| {
                        allowed
                            .iter()
                            .filter_map(|s| labels.binary_search(s).ok())
                            .max_by(|&a, &b| scores[a].total_cmp(&scores[b]))
                    },
                )
                .context("No available reading")?;
            Ok(labels[best].clone())
        })
        .collect()
}

fn options(dictionary: &mandarin::Dictionary) -> Choices {
    dictionary
        .readings()
        .into_iter()
        .map(|(c, words)| (c, words.into_iter().map(str::to_owned).collect()))
        .collect()
}

// Start with the dictionary's first hypothesis. Mask each Hanzi
// separately so its own identity cannot influence its replacement score.
fn contextual(
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    inputs: &[&str],
) -> Result<Vec<Vec<String>>> {
    let mut seeds = Vec::new();
    let mut locations = Vec::new();
    let mut offsets = Vec::new();
    let mut evidence = Vec::new();
    for (row, &text) in inputs.iter().enumerate() {
        let paths = dictionary.dictionary_only(text, true, &HashMap::new(), 0..0);
        let units = paths.first().context("No dictionary hypothesis")?;
        let mut seed = String::new();
        let mut offset = 0;
        for (index, unit) in units.iter().enumerate() {
            if unit.value.starts_with(is_hanzi) {
                locations.push((row, index, unit.source));
                offsets.push(offset);
            }
            seed.push_str(unit.value);
            seed.push_str(unit.gap);
            offset += unit.value.chars().count() + unit.gap.chars().count();
        }
        seeds.push(seed);
        evidence.push(vec![HashMap::new(); units.len()]);
    }
    let mut pools: Vec<Vec<String>> = vec![Vec::new(); inputs.len()];
    // Refresh the context once when the leading candidate changes.
    for pass in 0..2 {
        let changed = seeds
            .iter()
            .zip(&pools)
            .map(|(seed, pool)| pool.first() != Some(seed))
            .collect::<Vec<_>>();
        if !changed.contains(&true) {
            break;
        }
        if pass == 1 {
            for (seed, pool) in seeds.iter_mut().zip(&pools) {
                seed.clone_from(pool.first().context("Empty context search")?);
            }
        }
        let active = locations
            .iter()
            .zip(&offsets)
            .filter(|((row, _, _), _)| changed[*row])
            .collect::<Vec<_>>();
        let masks = active
            .iter()
            .map(|(_, offset)| **offset)
            .collect::<Vec<_>>();
        let texts = active
            .iter()
            .map(|((row, _, _), _)| seeds[*row].as_str())
            .collect::<Vec<_>>();
        batches(
            session,
            vocab,
            &texts,
            "context",
            Some(&masks),
            |i, logits| {
                let (row, index, syllable) = *active[i].0;
                let mut votes = HashMap::new();
                for word in dictionary.homophones(syllable) {
                    if let Some(&id) = vocab.get(word) {
                        let score = logits
                            .get(usize::try_from(id)?)
                            .context("Missing context logit")?;
                        ensure!(score.is_finite(), "Invalid context score");
                        votes.insert(word.to_owned(), f64::from(*score));
                    }
                }
                // Bound the penalty for rare characters and missing vocabulary.
                let best = votes.values().copied().fold(f64::NEG_INFINITY, f64::max);
                for value in votes.values_mut() {
                    *value = (*value - best + 12.0).max(0.0);
                }
                for (word, score) in votes {
                    *evidence[row][index].entry(word).or_insert(0.0) += score;
                }
                Ok(())
            },
        )?;
        for (i, &text) in inputs.iter().enumerate() {
            if changed[i] {
                pools[i] = dictionary.context_candidates(text, &evidence[i]);
            }
        }
    }
    Ok(pools)
}

// Keep the original search as a fallback when the seed misleads the model.
fn merge_candidates(pool: &mut Vec<String>, original: &[String]) {
    for candidate in original {
        if !pool.contains(candidate) {
            pool.push(candidate.clone());
        }
    }
}

pub fn predict(
    rows: &[Reference],
    dictionary: &mandarin::Dictionary,
    masked: &mandarin::Dictionary,
    root: &Path,
    variant: [&str; 3],
    warm: bool,
    use_context: bool,
) -> Result<String> {
    let [architecture, layout, precision] = variant;
    ensure!(
        matches!(architecture, "bert" | "macbert"),
        "Unknown encoder"
    );
    ensure!(matches!(precision, "fp32" | "int8"), "Unknown precision");
    let dir = root.join(architecture);
    let vocab = std::fs::read_to_string(dir.join("vocab.txt"))?
        .lines()
        .enumerate()
        .map(|(i, token)| Ok((token.to_owned(), i64::try_from(i)?)))
        .collect::<Result<HashMap<_, _>>>()?;
    let labels: Vec<String> = serde_json::from_slice(&std::fs::read(root.join("inventory.json"))?)?;
    ensure!(
        !labels.is_empty() && labels.windows(2).all(|pair| pair[0] < pair[1]),
        "Expected a sorted, unique reading inventory"
    );
    let choices = options(dictionary);
    let hidden = options(masked);
    let load = |task: &str| -> Result<Session> {
        Ok(Session::builder()?
            .with_intra_threads(if warm { 2 } else { 8 })?
            .commit_from_file(dir.join(format!("{task}-{precision}.onnx")))?)
    };
    let (mut forward, mut reverse) = match layout {
        "shared" => (load("shared")?, None),
        "separate" => (load("reading")?, Some(load("rank")?)),
        _ => anyhow::bail!("Expected shared or separate"),
    };
    let mut context = if use_context {
        ensure!(
            architecture == "bert" && precision == "fp32",
            "Context requires FP32 Chinese BERT"
        );
        Some(load("context")?)
    } else {
        None
    };
    if warm {
        return Runner {
            vocab,
            labels,
            choices,
            forward: std::sync::Mutex::new(forward),
            context: context.map(std::sync::Mutex::new),
            reverse: reverse.map(std::sync::Mutex::new),
        }
        .measure(dictionary, rows);
    }
    let texts = rows
        .iter()
        .map(|row| row.hanzi.as_str())
        .collect::<Vec<_>>();
    let mut readings = vec![Vec::new(); rows.len()];
    let mut fallback = vec![Vec::new(); rows.len()];
    batches(
        &mut forward,
        &vocab,
        &texts,
        "reading",
        None,
        |i, scores| {
            readings[i] = decode(texts[i], scores, &labels, &choices)?;
            if !rows[i].hidden.is_empty() {
                fallback[i] = decode(texts[i], scores, &labels, &hidden)?;
            }
            Ok(())
        },
    )?;
    ranked_outputs(
        rows,
        dictionary,
        &vocab,
        reverse.as_mut().unwrap_or(&mut forward),
        context.as_mut(),
        &readings,
        &fallback,
    )
}

fn ranked_outputs(
    rows: &[Reference],
    dictionary: &mandarin::Dictionary,
    vocab: &HashMap<String, i64>,
    rank_session: &mut Session,
    context: Option<&mut Session>,
    readings: &[Vec<String>],
    fallback: &[Vec<String>],
) -> Result<String> {
    let use_context = context.is_some();
    let original = rows
        .iter()
        .map(|row| dictionary.reverse_candidates(&row.pinyin))
        .collect::<Vec<_>>();
    let mut contextual_pool = Vec::new();
    let candidates = if let Some(session) = context {
        for chunk in rows.chunks(128) {
            let inputs = chunk
                .iter()
                .map(|row| row.pinyin.as_str())
                .collect::<Vec<_>>();
            contextual_pool.extend(contextual(dictionary, session, vocab, &inputs)?);
        }
        for (pool, baseline) in contextual_pool.iter_mut().zip(&original) {
            merge_candidates(pool, baseline);
        }
        &contextual_pool
    } else {
        &original
    };
    let sentences = candidates
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let mut ranks = vec![0.0; sentences.len()];
    batches(
        rank_session,
        vocab,
        &sentences,
        "rank",
        None,
        |i, scores| {
            ranks[i] = sentence_score(scores)?;
            Ok(())
        },
    )?;
    let mut output = Vec::new();
    let mut scores = ranks.into_iter();
    for (i, row) in rows.iter().enumerate() {
        let ranked = rerank(&candidates[i], &mut scores);
        serde_json::to_writer(
            &mut output,
            &serde_json::json!({
                "source":row.source,"reading":readings[i],"masked":fallback[i],"ranked":ranked,
                "pool":use_context.then(|| &candidates[i]), "original":use_context.then(|| &original[i])
            }),
        )?;
        output.push(b'\n');
    }
    Ok(String::from_utf8(output)?)
}

fn rerank<T>(candidates: &[T], scores: impl Iterator<Item = f32>) -> Vec<&T> {
    // A reciprocal-rank prior preserves dictionary frequency evidence.
    // Validation selected a temperature of eight for the pairwise logits.
    let mut ordered = candidates
        .iter()
        .zip(scores)
        .zip(1_u32..)
        .map(|((text, score), rank)| (text, f64::from(score) / 8.0 - f64::from(rank).ln()))
        .collect::<Vec<_>>();
    ordered.sort_by(|a, b| b.1.total_cmp(&a.1));
    ordered.into_iter().take(5).map(|(text, _)| text).collect()
}

fn percentiles(mut lengths: Vec<usize>) -> [usize; 3] {
    lengths.sort_unstable();
    [50, 90, 99].map(|p| lengths[(lengths.len() * p).div_ceil(100) - 1])
}

struct Runner {
    vocab: HashMap<String, i64>,
    labels: Vec<String>,
    choices: Choices,
    forward: std::sync::Mutex<Session>,
    reverse: Option<std::sync::Mutex<Session>>,
    context: Option<std::sync::Mutex<Session>>,
}

impl Runner {
    fn request(
        &self,
        dictionary: &mandarin::Dictionary,
        text: &str,
        reverse: bool,
    ) -> Result<Vec<u8>> {
        if reverse {
            let original = dictionary.reverse_candidates(text);
            let candidates = if let Some(context) = &self.context {
                let mut session = context
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Context session failed"))?;
                let pools = contextual(dictionary, &mut session, &self.vocab, &[text]);
                drop(session);
                let mut pool = pools?.pop().context("Missing candidates")?;
                merge_candidates(&mut pool, &original);
                pool
            } else {
                original
            };
            let texts = candidates.iter().map(String::as_str).collect::<Vec<_>>();
            let mut ranks = vec![0.0; texts.len()];
            let mut session = self
                .reverse
                .as_ref()
                .unwrap_or(&self.forward)
                .lock()
                .map_err(|_| anyhow::anyhow!("Rank session failed"))?;
            batches(
                &mut session,
                &self.vocab,
                &texts,
                "rank",
                None,
                |i, scores| {
                    ranks[i] = sentence_score(scores)?;
                    Ok(())
                },
            )?;
            let ranked = rerank(&texts, ranks.into_iter());
            let best = ranked.first().context("No reverse candidate")?;
            return Ok(serde_json::to_vec(best)?);
        }
        let mut response = Vec::new();
        let mut session = self
            .forward
            .lock()
            .map_err(|_| anyhow::anyhow!("Reading session failed"))?;
        batches(
            &mut session,
            &self.vocab,
            &[text],
            "reading",
            None,
            |_, scores| {
                response = serde_json::to_vec(&decode(text, scores, &self.labels, &self.choices)?)?;
                Ok(())
            },
        )?;
        Ok(response)
    }

    fn measure(&self, dictionary: &mandarin::Dictionary, rows: &[Reference]) -> Result<String> {
        use std::time::Instant;
        let mut report = Vec::new();
        for reverse in [false, true] {
            let inputs: Vec<_> = rows
                .iter()
                .map(|r| {
                    if reverse {
                        r.pinyin.as_str()
                    } else {
                        r.hanzi.as_str()
                    }
                })
                .collect();
            let lengths = inputs
                .iter()
                .map(|s| {
                    if reverse {
                        mandarin::syllable_count(s)
                    } else {
                        s.chars().filter(|&c| is_hanzi(c)).count()
                    }
                })
                .collect::<Vec<_>>();
            for (percentile, length) in [50, 90, 99].into_iter().zip(percentiles(lengths.clone())) {
                let samples = inputs
                    .iter()
                    .zip(&lengths)
                    .filter(|(_, size)| **size == length)
                    .map(|(t, _)| *t)
                    .collect::<Vec<_>>();
                for text in samples.iter().take(3) {
                    self.request(dictionary, text, reverse)?;
                }
                for concurrency in [1, 4, 8] {
                    for repetition in 0..3 {
                        let gate = std::sync::Barrier::new(concurrency + 1);
                        let mut times = Vec::new();
                        let elapsed = std::thread::scope(|scope| -> Result<_> {
                            let handles = (0..concurrency)
                                .map(|worker| {
                                    let gate = &gate;
                                    let samples = &samples;
                                    scope.spawn(move || -> Result<Vec<_>> {
                                        gate.wait();
                                        (worker..24)
                                            .step_by(concurrency)
                                            .map(|i| {
                                                let input =
                                                    samples[(repetition * 24 + i) % samples.len()];
                                                let start = Instant::now();
                                                let response =
                                                    self.request(dictionary, input, reverse)?;
                                                Ok((
                                                    start.elapsed().as_secs_f64() * 1000.,
                                                    response.len(),
                                                ))
                                            })
                                            .collect()
                                    })
                                })
                                .collect::<Vec<_>>();
                            let start = Instant::now();
                            gate.wait();
                            for handle in handles {
                                times.extend(
                                    handle
                                        .join()
                                        .map_err(|_| anyhow::anyhow!("Measurement failed"))??,
                                );
                            }
                            Ok(start.elapsed().as_secs_f64())
                        })?;
                        times.sort_by(|a, b| a.0.total_cmp(&b.0));
                        report.push(serde_json::json!({
                            "direction":if reverse {"pinyin"} else {"hanzi"},
                            "percentile":percentile, "length":length, "concurrency":concurrency,
                            "repetition":repetition+1, "p95_ms":times[22].0,
                            "requests_per_second":24./elapsed, "bytes":times.iter().map(|t|t.1).sum::<usize>()
                        }));
                    }
                }
            }
        }
        Ok(serde_json::to_string(&report)?)
    }
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};

    #[test]
    fn retains_previous_candidates_once_in_context_order() {
        let mut pool = vec!["买".to_owned(), "卖".to_owned()];
        super::merge_candidates(&mut pool, &["卖".to_owned(), "麦".to_owned()]);
        assert_that!(pool.join(""), eq("买卖麦"));
    }

    #[test]
    fn promotes_a_strong_sixth_candidate_before_truncating() {
        let scores = [0., 0., 0., 0., 0., 2.];
        let candidates = [1, 2, 3, 4, 5, 6];
        let ranked = super::rerank(&candidates, scores.into_iter());
        assert_that!(
            ranked.into_iter().copied().collect::<Vec<_>>(),
            eq(&vec![1, 2, 3, 4, 6])
        );
    }

    #[test]
    fn retains_a_strong_dictionary_match_despite_noisy_sentence_scores() {
        // First eight candidates and rounded validation scores for "di tie fang bian shi min chu xing".
        let candidates = [
            "地铁方便市民出行",
            "地铁方便市民雏形",
            "地铁方便市民出省",
            "地铁方便市民处刑",
            "地铁方便市民出性",
            "地铁方便市民出型",
            "地铁方便市民雏型",
            "的铁方便市民出行",
        ];
        let scores = [1.81, 5.89, 1.63, 0.50, 3.40, 3.37, 3.08, 3.86];
        let ranked = super::rerank(&candidates, scores.into_iter());
        assert_that!(ranked[0], eq(&candidates[0]));
    }

    #[test]
    fn rejects_invalid_sentence_scores() {
        for scores in [&[][..], &[1.0, 2.0], &[f32::NAN], &[f32::INFINITY]] {
            assert_that!(super::sentence_score(scores).is_err(), eq(true));
        }
    }

    #[test]
    fn keeps_alignment_and_restricts_known_readings() -> anyhow::Result<()> {
        let labels = vec!["háng".to_owned(), "xíng".to_owned()];
        let known =
            super::Choices::from([('行', std::collections::BTreeSet::from(["háng".to_owned()]))]);
        let scores = [0., 0., 0., 1., 0., 1., 0., 1.];
        let result = super::decode("行。形", &scores, &labels, &known)?;
        assert_that!(result.join(" "), eq("háng 。 xíng"));
        Ok(())
    }

    #[test]
    fn preserves_unknown_positions_and_masks_only_padding() {
        let vocab = std::collections::HashMap::from([("行".to_owned(), 12)]);
        let (ids, mask) = super::encode("行🧭", &vocab, 6);
        assert_that!(ids, eq(&vec![101, 12, 100, 102, 0, 0]));
        assert_that!(mask, eq(&vec![1, 1, 1, 1, 0, 0]));
    }

    #[test]
    fn counts_syllables_without_mixed_content() {
        assert_that!(mandarin::syllable_count("AI 3 ni hao，lü!"), eq(3));
    }

    #[test]
    fn aligns_phrase_readings_with_the_original_characters() {
        let dictionary =
            mandarin::Dictionary::new("銀行 银行 [yin2 hang2] /bank/\n行 行 [xing2] /walk/", "");
        let choices = dictionary.readings();
        assert_that!(choices[&'银'].len(), eq(1));
        assert_that!(choices[&'银'].contains("yín"), eq(true));
        assert_that!(choices[&'行'].contains("háng"), eq(true));
        assert_that!(choices[&'行'].contains("xíng"), eq(true));
    }

    #[test]
    fn uses_nearest_rank_lengths_in_each_direction() {
        let values: Vec<_> = (1..=100).rev().collect();
        assert_that!(super::percentiles(values), eq([50, 90, 99]));
    }
}
