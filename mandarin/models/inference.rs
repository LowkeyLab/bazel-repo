#[path = "beam.rs"]
mod beam;
#[path = "cloze.rs"]
mod cloze;
#[path = "denoise.rs"]
mod denoise;
#[path = "expanded.rs"]
mod expanded;
#[path = "list.rs"]
mod list;
#[path = "mix.rs"]
mod mix;
#[path = "phrases.rs"]
mod phrases;
#[path = "polish.rs"]
mod polish;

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

// Two candidates can produce identical token sequences after masking.
// Score each distinct sequence once and replay callbacks in input order.
fn batch_rows(tokens: &[i64], width: usize) -> (Vec<usize>, Vec<usize>) {
    let mut seen = HashMap::new();
    let mut unique = Vec::new();
    let mut rows = Vec::new();
    for (i, row) in tokens.chunks_exact(width).enumerate() {
        rows.push(*seen.entry(row).or_insert_with(|| {
            unique.push(i);
            unique.len() - 1
        }));
    }
    (unique, rows)
}

fn batches(
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    texts: &[&str],
    name: &str,
    positions: Option<&[(usize, usize)]>,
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
                let (offset, size) = offsets[index];
                tokens
                    .get_mut(offset + 1..offset + 1 + size)
                    .context("Misaligned context mask")?
                    .fill(103);
            }
            ids.extend(tokens);
            masks.extend(mask);
        }
        let (unique, rows) = batch_rows(&ids, width);
        if unique.len() < batch.len() {
            for (to, &from) in unique.iter().enumerate() {
                ids.copy_within(from * width..(from + 1) * width, to * width);
                masks.copy_within(from * width..(from + 1) * width, to * width);
            }
            ids.truncate(unique.len() * width);
            masks.truncate(unique.len() * width);
        }
        let shape = [unique.len(), width];
        let output = session.run(ort::inputs![
            Tensor::from_array((shape, ids))?,
            Tensor::from_array((shape, masks))?
        ])?;
        let (dims, values) = output
            .get(name)
            .context("Missing model output")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            !dims.is_empty() && usize::try_from(dims[0])? == unique.len() && !values.is_empty(),
            "Unexpected batch size"
        );
        let stride = values.len() / unique.len();
        for (&index, row) in batch.iter().zip(rows) {
            consume(index, &values[row * stride..(row + 1) * stride])?;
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

type Evidence = Vec<HashMap<String, f64>>;

struct Mask<'a> {
    row: usize,
    index: usize,
    offset: usize,
    syllable: &'a str,
}

fn add_votes(
    dictionary: &mandarin::Dictionary,
    vocab: &HashMap<String, i64>,
    logits: &[f32],
    location: &Mask<'_>,
    evidence: &mut [Evidence],
) -> Result<()> {
    let mut votes = Vec::new();
    for word in dictionary.homophones(location.syllable) {
        if let Some(&id) = vocab.get(word) {
            let score = logits
                .get(usize::try_from(id)?)
                .context("Missing context logit")?;
            ensure!(score.is_finite(), "Invalid context score");
            votes.push((word, f64::from(*score)));
        }
    }
    let best = votes
        .iter()
        .map(|&(_, score)| score)
        .fold(f64::NEG_INFINITY, f64::max);
    for (word, score) in votes {
        *evidence[location.row][location.index]
            .entry(word.to_owned())
            .or_default() += (score - best + 12.0).max(0.0);
    }
    Ok(())
}

const fn adjacent(pair: &[Mask<'_>]) -> bool {
    pair[0].row == pair[1].row && pair[0].offset + 1 == pair[1].offset
}

#[derive(Default)]
struct Search {
    single: Vec<String>,
    pair: Vec<String>,
}

fn contextual(
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    inputs: &[&str],
) -> Result<Vec<Search>> {
    let mut seeds = Vec::new();
    let mut locations = Vec::new();
    let mut evidence = Vec::new();
    for (row, &text) in inputs.iter().enumerate() {
        let paths = dictionary.dictionary_only(text, true, &HashMap::new(), 0..0);
        let units = paths.first().context("No dictionary hypothesis")?;
        let mut seed = String::new();
        let mut offset = 0;
        for (index, unit) in units.iter().enumerate() {
            if unit.value.starts_with(is_hanzi) {
                locations.push(Mask {
                    row,
                    index,
                    offset,
                    syllable: unit.source,
                });
            }
            seed.push_str(unit.value);
            seed.push_str(unit.gap);
            offset += unit.value.chars().count() + unit.gap.chars().count();
        }
        seeds.push(seed);
        evidence.push(vec![HashMap::new(); units.len()]);
    }
    let mut pools = vec![Vec::<String>::new(); inputs.len()];
    let mut singles = Vec::new();
    // Reproduce the single-character search, then restart with neighboring
    // characters hidden together so a wrong phrase cannot confirm itself.
    for pass in 0..4 {
        if pass == 2 {
            singles.clone_from(&pools);
            for row in &mut evidence {
                for votes in row {
                    votes.clear();
                }
            }
        }
        let changed = seeds
            .iter()
            .zip(&pools)
            .map(|(seed, pool)| pass == 2 || pool.first() != Some(seed))
            .collect::<Vec<_>>();
        if pass > 0 {
            for (seed, pool) in seeds.iter_mut().zip(&pools) {
                seed.clone_from(pool.first().context("Missing candidate")?);
            }
        }
        let width = if pass == 2 { 2 } else { 1 };
        let active = locations
            .windows(width)
            .filter(|span| changed[span[0].row] && (width == 1 || adjacent(span)))
            .collect::<Vec<_>>();
        let masks = active
            .iter()
            .map(|span| (span[0].offset, width))
            .collect::<Vec<_>>();
        let texts = active
            .iter()
            .map(|span| seeds[span[0].row].as_str())
            .collect::<Vec<_>>();
        batches(
            session,
            vocab,
            &texts,
            "context",
            Some(&masks),
            |i, logits| {
                ensure!(
                    logits.len() == vocab.len() * 2,
                    "Unexpected span model output"
                );
                for (location, scores) in active[i].iter().zip(logits.chunks_exact(vocab.len())) {
                    add_votes(dictionary, vocab, scores, location, &mut evidence)?;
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
    Ok(singles
        .into_iter()
        .zip(pools)
        .map(|(single, pair)| Search { single, pair })
        .collect())
}

// Keep the original search as a fallback when the seed misleads the model.
fn merge_candidates(pool: &mut Vec<String>, original: &[String]) {
    for candidate in original {
        if !pool.contains(candidate) {
            pool.push(candidate.clone());
        }
    }
}

fn reverse_encoders(
    root: &Path,
    dir: &Path,
    layout: &str,
    use_context: bool,
    warm: bool,
) -> Result<(Option<Session>, Option<Session>)> {
    let listwise = if matches!(
        layout,
        "listwise" | "expanded" | "phrases" | "cloze" | "polish" | "denoise"
    ) {
        ensure!(use_context, "Listwise ranking requires --context");
        let mac = root.join("macbert");
        ensure!(
            std::fs::read(mac.join("vocab.txt"))? == std::fs::read(dir.join("vocab.txt"))?,
            "Different vocabularies"
        );
        Some(
            Session::builder()?
                .with_intra_threads(if warm { 2 } else { 8 })?
                .commit_from_file(mac.join("list-fp32.onnx"))?,
        )
    } else {
        None
    };
    let extra = if matches!(
        layout,
        "expanded" | "phrases" | "cloze" | "polish" | "denoise"
    ) {
        Some(
            Session::builder()?
                .with_intra_threads(if warm { 2 } else { 8 })?
                .commit_from_file(root.join("macbert/expanded-fp32.onnx"))?,
        )
    } else {
        None
    };
    Ok((listwise, extra))
}

fn inventory(root: &Path) -> Result<Vec<String>> {
    let labels: Vec<String> = serde_json::from_slice(&std::fs::read(root.join("inventory.json"))?)?;
    ensure!(
        !labels.is_empty() && labels.windows(2).all(|pair| pair[0] < pair[1]),
        "Expected a sorted, unique reading inventory"
    );
    Ok(labels)
}

fn load_sessions(
    dir: &Path,
    layout: &str,
    architecture: &str,
    precision: &str,
    warm: bool,
    use_context: bool,
) -> Result<(Session, Option<Session>, Option<Session>)> {
    let load = |task: &str| -> Result<Session> {
        Ok(Session::builder()?
            .with_intra_threads(if warm { 2 } else { 8 })?
            .commit_from_file(dir.join(format!("{task}-{precision}.onnx")))?)
    };
    let (forward, reverse) = match layout {
        "shared" => (load("shared")?, None),
        "separate" | "listwise" | "expanded" | "phrases" | "cloze" | "polish" | "denoise" => {
            (load("reading")?, Some(load("rank")?))
        }
        _ => anyhow::bail!(
            "Expected shared, separate, listwise, expanded, phrases, cloze, polish, or denoise"
        ),
    };
    let context = if use_context {
        ensure!(
            architecture == "bert" && precision == "fp32",
            "Context requires FP32 Chinese BERT"
        );
        Some(load("span")?)
    } else {
        None
    };
    Ok((forward, reverse, context))
}

fn load_vocab(dir: &Path) -> Result<HashMap<String, i64>> {
    std::fs::read_to_string(dir.join("vocab.txt"))?
        .lines()
        .enumerate()
        .map(|(i, token)| Ok((token.to_owned(), i64::try_from(i)?)))
        .collect::<Result<HashMap<_, _>>>()
}

fn correction_session(root: &Path, layout: &str, warm: bool) -> Result<Option<Session>> {
    Ok(if layout == "denoise" {
        Some(
            Session::builder()?
                .with_intra_threads(if warm { 2 } else { 8 })?
                .commit_from_file(root.join("macbert/denoise-fp32.onnx"))?,
        )
    } else {
        None
    })
}

fn validate_variant(architecture: &str, precision: &str) -> Result<()> {
    ensure!(
        matches!(architecture, "bert" | "macbert"),
        "Unknown encoder"
    );
    ensure!(matches!(precision, "fp32" | "int8"), "Unknown precision");
    Ok(())
}

pub fn predict(
    rows: &[Reference],
    dictionary: &mandarin::Dictionary,
    masked: &mandarin::Dictionary,
    root: &Path,
    variant: [&str; 3],
    warm: bool,
    (use_context, previous): (bool, Option<&Path>),
) -> Result<String> {
    let [architecture, layout, precision] = variant;
    validate_variant(architecture, precision)?;
    let dir = root.join(architecture);
    let vocab = load_vocab(&dir)?;
    let labels = inventory(root)?;
    let choices = options(dictionary);
    let hidden = options(masked);
    let (mut forward, mut reverse, mut context) =
        load_sessions(&dir, layout, architecture, precision, warm, use_context)?;
    let (mut listwise, mut extra) = reverse_encoders(root, &dir, layout, use_context, warm)?;
    let mut correction = correction_session(root, layout, warm)?;
    if warm {
        return Runner {
            correction: correction.map(std::sync::Mutex::new),
            cloze: matches!(layout, "cloze" | "polish" | "denoise"),
            polish: matches!(layout, "polish" | "denoise"),
            phrases: matches!(layout, "phrases" | "cloze" | "polish" | "denoise"),
            extra: extra.map(std::sync::Mutex::new),
            listwise: listwise.map(std::sync::Mutex::new),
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
    let inputs = rows.iter().map(|r| r.pinyin.as_str()).collect::<Vec<_>>();
    let mut pools = candidate_pools(
        &inputs,
        dictionary,
        &vocab,
        context.as_mut(),
        reverse.as_mut().unwrap_or(&mut forward),
    )?;
    if let Some(session) = &mut listwise {
        list::apply(
            &mut pools,
            &inputs,
            dictionary,
            session,
            &vocab,
            extra.is_some(),
        )?;
    }
    if let Some(session) = &mut extra {
        expanded::apply(
            &mut pools,
            &inputs,
            dictionary,
            session,
            &vocab,
            matches!(layout, "phrases" | "cloze" | "polish" | "denoise"),
        )?;
    }
    if matches!(layout, "cloze" | "polish" | "denoise") {
        let session = context.as_mut().context("Missing context model")?;
        for (p, input) in pools.iter_mut().zip(&inputs) {
            cloze::apply(
                p,
                input,
                dictionary,
                session,
                &vocab,
                matches!(layout, "polish" | "denoise"),
            )?;
        }
    }
    if let Some(session) = correction.as_mut() {
        for (pool, input) in pools.iter_mut().zip(&inputs) {
            denoise::apply(pool, input, dictionary, session, &vocab)?;
        }
    }
    ranked_outputs(
        dictionary, rows, &vocab, &pools, previous, &readings, &fallback,
    )
}

impl Search {
    fn finish(mut self, original: &[String]) -> Pool {
        merge_candidates(&mut self.single, original);
        let previous = self.single.len();
        merge_candidates(&mut self.single, &self.pair);
        Pool {
            polish_size: 0,
            denoised: Vec::new(),
            cloze_size: 0,
            polished: Vec::new(),
            phrase_size: 0,
            cloze: Vec::new(),
            logits: Vec::new(),
            expanded_size: 0,
            phrases: Vec::new(),
            review_size: 0,
            shortlist: Vec::new(),
            expanded: Vec::new(),
            list_size: 0,
            reviewed: Vec::new(),
            mask_size: 0,
            mask_ranked: Vec::new(),
            list_ranked: Vec::new(),
            mix_size: 0,
            mix_ranked: Vec::new(),
            wide_size: 0,
            wide_ranked: Vec::new(),
            beam_size: 0,
            beam_ranked: Vec::new(),
            span_size: 0,
            span_ranked: Vec::new(),
            beams: Vec::new(),
            candidates: self.single,
            previous,
            pair: self.pair,
            scores: Vec::new(),
        }
    }
}

#[cfg_attr(test, derive(Default))]
struct Pool {
    polish_size: usize,
    denoised: Vec<String>,
    cloze_size: usize,
    polished: Vec<String>,
    phrase_size: usize,
    cloze: Vec<String>,
    logits: Vec<f32>,
    expanded_size: usize,
    phrases: Vec<String>,
    review_size: usize,
    shortlist: Vec<String>,
    expanded: Vec<String>,
    list_size: usize,
    reviewed: Vec<String>,
    mask_size: usize,
    mask_ranked: Vec<String>,
    list_ranked: Vec<String>,
    mix_size: usize,
    mix_ranked: Vec<String>,
    wide_size: usize,
    wide_ranked: Vec<String>,
    beam_size: usize,
    beam_ranked: Vec<String>,
    span_size: usize,
    span_ranked: Vec<String>,
    beams: Vec<Vec<String>>,
    scores: Vec<f32>,
    candidates: Vec<String>,
    previous: usize,
    pair: Vec<String>,
}

impl Pool {
    fn base_order(&self) -> Vec<(&String, f64)> {
        self.candidates
            .iter()
            .zip(self.scores.iter().copied())
            .enumerate()
            .map(|(i, (text, score))| {
                let single = if i < self.previous { i } else { 32 };
                let pair = self
                    .pair
                    .iter()
                    .position(|candidate| candidate == text)
                    .unwrap_or(16);
                let value =
                    (-0.5_f64).mul_add(rank_cost(pair), f64::from(score) - rank_cost(single));
                (text, value)
            })
            .collect()
    }
    fn previous(&self) -> &[String] {
        &self.candidates[..self.previous]
    }

    fn rank(&self) -> Vec<&String> {
        self.rank_with(None)
    }
    fn rank_with(&self, dictionary: Option<&mandarin::Dictionary>) -> Vec<&String> {
        let scores = self.scores.iter().copied();
        if self.pair.is_empty() {
            return rerank(&self.candidates, scores);
        }
        if !self.denoised.is_empty() {
            return self.denoised.iter().collect();
        }
        if !self.polished.is_empty() {
            return self.polished.iter().collect();
        }
        if !self.cloze.is_empty() {
            return self.cloze.iter().collect();
        }
        if !self.phrases.is_empty() {
            return self.phrases.iter().collect();
        }
        if !self.expanded.is_empty() {
            return self.expanded.iter().collect();
        }
        if !self.reviewed.is_empty() {
            return self.reviewed.iter().collect();
        }
        if !self.list_ranked.is_empty() {
            return self.list_ranked.iter().collect();
        }
        let mut order = self.base_order();
        if !self.beams.is_empty() {
            return beam::select(self, dictionary, order);
        }
        order.sort_by(|a, b| b.1.total_cmp(&a.1));
        order.into_iter().take(5).map(|(text, _)| text).collect()
    }
}

fn rank_cost(index: usize) -> f64 {
    f64::from(u32::try_from(index + 1).unwrap_or(u32::MAX)).ln()
}

fn candidate_pools(
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    vocab: &HashMap<String, i64>,
    mut context: Option<&mut Session>,
    ranker: &mut Session,
) -> Result<Vec<Pool>> {
    let mut pools = Vec::new();
    for chunk in inputs.chunks(128) {
        let searches = if let Some(session) = context.as_deref_mut() {
            contextual(dictionary, session, vocab, chunk)?
        } else {
            inputs.iter().map(|_| Search::default()).collect()
        };
        for (search, text) in searches.into_iter().zip(chunk) {
            pools.push(search.finish(&dictionary.reverse_candidates(text)));
        }
    }
    refine(&mut pools, inputs, dictionary, ranker, vocab)?;
    if let Some(session) = context {
        beam::expand(&mut pools, inputs, dictionary, session, ranker, vocab)?;
        beam::revisit(&mut pools, inputs, dictionary, session, ranker, vocab)?;
        mix::expand(&mut pools, inputs, dictionary, ranker, vocab)?;
        beam::complete(&mut pools, inputs, dictionary, session, ranker, vocab)?;
    }
    Ok(pools)
}

fn sentence_scores(
    session: &mut Session,
    vocab: &HashMap<String, i64>,
    texts: &[&str],
) -> Result<Vec<f32>> {
    let mut ranks = vec![0.0; texts.len()];
    batches(session, vocab, texts, "rank", None, |i, scores| {
        ranks[i] = sentence_score(scores)?;
        Ok(())
    })?;
    Ok(ranks)
}

// Only score candidates added since the last round. A low maximum
// validation logit identified ambiguous pools where a local edit can help.
fn refine(
    pools: &mut [Pool],
    inputs: &[&str],
    dictionary: &mandarin::Dictionary,
    session: &mut Session,
    vocab: &HashMap<String, i64>,
) -> Result<()> {
    for round in 0..=2 {
        let texts = pools
            .iter()
            .flat_map(|p| &p.candidates[p.scores.len()..])
            .map(String::as_str)
            .collect::<Vec<_>>();
        if texts.is_empty() {
            break;
        }
        let mut values = sentence_scores(session, vocab, &texts)?.into_iter();
        for (pool, &input) in pools.iter_mut().zip(inputs) {
            let start = pool.scores.len();
            if start == pool.candidates.len() {
                continue;
            }
            pool.scores
                .extend(values.by_ref().take(pool.candidates.len() - start));
            if round == 2 || pool.pair.is_empty() || pool.scores.iter().any(|&s| s >= 4.0) {
                continue;
            }
            if let Some(seed) = pool.rank().first() {
                let proposals = dictionary.substitutions(input, seed);
                merge_candidates(&mut pool.candidates, &proposals);
            }
        }
    }
    Ok(())
}

fn ranked_outputs(
    dictionary: &mandarin::Dictionary,
    rows: &[Reference],
    vocab: &HashMap<String, i64>,
    pools: &[Pool],
    previous: Option<&Path>,
    readings: &[Vec<String>],
    fallback: &[Vec<String>],
) -> Result<String> {
    let mut old_scores = if let Some(file) = previous {
        let mut session = Session::builder()?
            .with_intra_threads(8)?
            .commit_from_file(file)?;
        let texts = pools
            .iter()
            .flat_map(Pool::previous)
            .map(String::as_str)
            .collect::<Vec<_>>();
        Some(sentence_scores(&mut session, vocab, &texts)?.into_iter())
    } else {
        None
    };
    let mut output = Vec::new();
    for (i, (row, pool)) in rows.iter().zip(pools).enumerate() {
        let ranked = pool.rank_with(Some(dictionary));
        let old = old_scores
            .as_mut()
            .map(|values| rerank(pool.previous(), values));
        let contextual = !pool.pair.is_empty();
        serde_json::to_writer(
            &mut output,
            &serde_json::json!({
                "source":row.source,
                "reading":readings[i],
                "masked":fallback[i],
                "ranked":ranked,
                "pool":contextual.then_some(&pool.candidates),
                "original":contextual.then_some(pool.previous()),
                "previous_ranked":old,
                "polish_size":(!pool.denoised.is_empty()).then_some(pool.polish_size),
                "polish_ranked":(!pool.denoised.is_empty()).then_some(&pool.polished),
                "cloze_size":(!pool.polished.is_empty()).then_some(pool.cloze_size),
                "cloze_ranked":(!pool.polished.is_empty()).then_some(&pool.cloze),
                "phrase_size":(!pool.cloze.is_empty()).then_some(pool.phrase_size),
                "phrase_ranked":(!pool.cloze.is_empty()).then_some(&pool.phrases),
                "expanded_size":(!pool.phrases.is_empty()).then_some(pool.expanded_size),
                "expanded_ranked":(!pool.phrases.is_empty()).then_some(&pool.expanded),
                "review_size":(!pool.expanded.is_empty()).then_some(pool.review_size),
                "review_ranked":(!pool.expanded.is_empty()).then_some(&pool.reviewed),
                "list_size":(!pool.reviewed.is_empty()).then_some(pool.list_size),
                "list_ranked":(!pool.reviewed.is_empty()).then_some(&pool.list_ranked),
                "mask_size":(!pool.list_ranked.is_empty()).then_some(pool.mask_size),
                "mask_ranked":(!pool.list_ranked.is_empty()).then_some(&pool.mask_ranked),
                "mix_size":contextual.then_some(pool.mix_size),
                "mix_ranked":contextual.then_some(&pool.mix_ranked),
                "wide_size":contextual.then_some(pool.wide_size),
                "wide_ranked":contextual.then_some(&pool.wide_ranked),
                "beam_size":contextual.then_some(pool.beam_size),
                "beam_ranked":contextual.then_some(&pool.beam_ranked),
                "span_size":contextual.then_some(pool.span_size),
                "span_ranked":contextual.then_some(&pool.span_ranked)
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
    correction: Option<std::sync::Mutex<Session>>,
    polish: bool,
    cloze: bool,
    phrases: bool,
    extra: Option<std::sync::Mutex<Session>>,
    listwise: Option<std::sync::Mutex<Session>>,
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
            let mut context = self
                .context
                .as_ref()
                .map(|m| m.lock())
                .transpose()
                .map_err(|_| anyhow::anyhow!("Context session failed"))?;
            let mut session = self
                .reverse
                .as_ref()
                .unwrap_or(&self.forward)
                .lock()
                .map_err(|_| anyhow::anyhow!("Rank session failed"))?;
            let results = candidate_pools(
                &[text],
                dictionary,
                &self.vocab,
                context.as_deref_mut(),
                &mut session,
            );
            drop(session);
            drop(context);

            let mut results = results?;
            if let Some(ref list) = self.listwise {
                let mut session = list
                    .lock()
                    .map_err(|_| anyhow::anyhow!("List session failed"))?;
                list::apply(
                    &mut results,
                    &[text],
                    dictionary,
                    &mut session,
                    &self.vocab,
                    self.extra.is_some(),
                )?;
            }
            if let Some(ref extra) = self.extra {
                let mut session = extra
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Expanded session failed"))?;
                expanded::apply(
                    &mut results,
                    &[text],
                    dictionary,
                    &mut session,
                    &self.vocab,
                    self.phrases,
                )?;
            }
            let mut pool = results.pop().context("Missing reverse results")?;
            if self.cloze {
                let mut context = self
                    .context
                    .as_ref()
                    .context("Missing context model")?
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Context session failed"))?;
                cloze::apply(
                    &mut pool,
                    text,
                    dictionary,
                    &mut context,
                    &self.vocab,
                    self.polish,
                )?;
            }
            if let Some(m) = &self.correction {
                let mut session = m
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Correction session failed"))?;
                denoise::apply(&mut pool, text, dictionary, &mut session, &self.vocab)?;
            }
            let ranked = pool.rank_with(Some(dictionary));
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
    fn duplicate_masks_preserve_row_order() {
        let (unique, rows) = super::batch_rows(&[103, 5, 103, 5, 7, 103, 103, 5], 2);
        assert_that!(unique, eq(&vec![0, 2]));
        assert_that!(rows, eq(&vec![0, 0, 1, 0]));
    }

    #[test]
    fn keeps_an_agreed_phrase_when_noisy_edits_score_higher() {
        // Reduced validation case with rounded sentence logits.
        let candidates = [
            "我心灵了。",
            "我心零了。",
            "我心领了。",
            "我心凌了。",
            "我信灵了。",
            "我锌灵了。",
        ]
        .map(str::to_owned);
        let mut pool = super::Search {
            single: candidates.to_vec(),
            pair: candidates[..4].to_vec(),
        }
        .finish(&[]);
        pool.scores = vec![-10.73, -15.64, -26.66, -15.68, -4.82, -10.93];
        pool.span_ranked = pool.rank().into_iter().cloned().collect();
        pool.beams = vec![candidates[..4].to_vec(); 3];
        assert_that!(pool.rank().contains(&&candidates[2]), eq(true));
    }

    #[test]
    fn promotes_a_coherent_phrase_beyond_the_first_five() {
        let choices = ["河北", "和北", "核背", "何北", "河背", "喝杯"];
        let scores = [0., 0., 0., 0., 0., 1.];
        let mut pool = super::Search {
            single: choices.map(str::to_owned).to_vec(),
            pair: vec!["喝杯".to_owned()],
        }
        .finish(&[]);
        pool.scores = scores.to_vec();
        let ranked = pool.rank();
        assert_that!(ranked.first().map(|s| s.as_str()), eq(Some("喝杯")));
    }

    #[test]
    fn only_masks_consecutive_hanzi_in_one_sentence() {
        let first = |row, offset| super::Mask {
            row,
            index: 0,
            offset,
            syllable: "ma",
        };
        assert_that!(super::adjacent(&[first(0, 0), first(0, 1)]), eq(true));
        assert_that!(super::adjacent(&[first(0, 0), first(0, 2)]), eq(false));
        assert_that!(super::adjacent(&[first(0, 0), first(1, 1)]), eq(false));
    }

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
