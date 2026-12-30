use std::collections::{HashMap, HashSet};
use std::io::Write;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

#[path = "models/inference.rs"]
mod inference;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Category {
    Everyday,
    Context,
    Edge,
}

impl Category {
    const fn name(self) -> &'static str {
        match self {
            Self::Everyday => "everyday",
            Self::Context => "context",
            Self::Edge => "edge",
        }
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
enum Input {
    Hanzi,
    Pinyin,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    id: String,
    input: Input,
    local: String,
}

#[path = "models/reading.rs"]
mod reading;
use mandarin::is_hanzi;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    source: String,
    sessions: [String; 4],
    category: Category,
    hanzi: String,
    readings: Vec<Vec<String>>,
    pinyin: String,
    answers: Vec<String>,
    #[serde(default)]
    ambiguous: Vec<usize>,
    #[serde(default)]
    hidden: Vec<usize>,
    pair: Option<Pair>,
}

fn read(data: &str, counts: [usize; 3]) -> Result<Vec<Reference>> {
    let mut rows = Vec::new();
    let mut totals = [0; 3];
    let mut pairs = HashMap::new();
    let mut pair_ids = HashSet::new();
    let mut sources = HashSet::new();
    let mut inputs = HashSet::new();
    let mut reverse = HashSet::new();
    for (index, line) in data.lines().enumerate() {
        let n = index + 1;
        let row: Reference = serde_json::from_str(line).with_context(|| format!("line {n}"))?;
        ensure!(
            !row.source.trim().is_empty()
                && row.sessions.iter().all(|s| !s.trim().is_empty())
                && row
                    .sessions
                    .iter()
                    .map(|s| s.trim())
                    .collect::<HashSet<_>>()
                    .len()
                    == 4,
            "Missing provenance or invalid verification sessions on line {n}"
        );
        ensure!(
            sources.insert(row.source.clone())
                && inputs.insert(row.hanzi.clone())
                && reverse.insert(row.pinyin.clone()),
            "Duplicate source or input on line {n}"
        );
        totals[row.category as usize] += 1;
        ensure!(
            (row.category == Category::Context) == row.pair.is_some(),
            "Only context rows require pairs on line {n}"
        );
        if let Some(pair) = &row.pair {
            let present = match pair.input {
                Input::Hanzi => row.hanzi.contains(&pair.local),
                Input::Pinyin => format!(" {} ", row.pinyin).contains(&format!(" {} ", pair.local)),
            };
            ensure!(
                present && !pair.id.trim().is_empty() && !pair.local.trim().is_empty(),
                "Invalid contrast on line {n}"
            );
            pair_ids.insert(pair.id.clone());
            *pairs
                .entry((pair.id.clone(), pair.input, pair.local.clone()))
                .or_insert(0) += 1;
        }
        let size = row.hanzi.chars().count();
        ensure!(
            !row.hanzi.trim().is_empty()
                && !row.pinyin.trim().is_empty()
                && row.answers.contains(&row.hanzi)
                && row.answers.iter().all(|a| !a.trim().is_empty())
                && !row.readings.is_empty()
                && row
                    .readings
                    .iter()
                    .all(|r| r.len() == size && r.iter().all(|v| !v.is_empty())),
            "Invalid references on line {n}"
        );
        ensure!(
            row.readings.iter().collect::<HashSet<_>>().len() == row.readings.len()
                && row.answers.iter().collect::<HashSet<_>>().len() == row.answers.len(),
            "Duplicate alternative on line {n}"
        );
        for positions in [&row.ambiguous, &row.hidden] {
            ensure!(
                positions
                    .iter()
                    .all(|&i| row.hanzi.chars().nth(i).is_some_and(is_hanzi))
                    && positions.iter().collect::<HashSet<_>>().len() == positions.len(),
                "Invalid positions on line {n}"
            );
        }
        rows.push(row);
    }
    ensure!(totals == counts, "Expected {counts:?}, found {totals:?}");
    ensure!(
        pair_ids.len() == pairs.len() && pairs.values().all(|&count| count == 2),
        "Each pair requires two members"
    );
    Ok(rows)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prediction {
    source: String,
    reading: Vec<String>,
    ranked: Option<Vec<String>>,
    pool: Option<Vec<String>>,
    original: Option<Vec<String>>,
    previous_ranked: Option<Vec<String>>,
    span_ranked: Option<Vec<String>>,
    span_size: Option<usize>,
    beam_size: Option<usize>,
    wide_size: Option<usize>,
    mix_size: Option<usize>,
    mask_size: Option<usize>,
    list_size: Option<usize>,
    polish_size: Option<usize>,
    polish_ranked: Option<Vec<String>>,
    cloze_size: Option<usize>,
    cloze_ranked: Option<Vec<String>>,
    phrase_size: Option<usize>,
    phrase_ranked: Option<Vec<String>>,
    expanded_size: Option<usize>,
    expanded_ranked: Option<Vec<String>>,
    review_size: Option<usize>,
    review_ranked: Option<Vec<String>>,
    list_ranked: Option<Vec<String>>,
    mask_ranked: Option<Vec<String>>,
    mix_ranked: Option<Vec<String>>,
    wide_ranked: Option<Vec<String>>,
    beam_ranked: Option<Vec<String>>,
    masked: Option<Vec<String>>,
}

type Report = std::collections::BTreeMap<String, [usize; 2]>;
const REGRESSIONS: [(&str, &str, &str); 5] = [
    ("我想睡觉", "wo xiang shui jiao", "wǒ xiǎng shuì jiào"),
    ("他睡着了", "ta shui zhao le", "tā shuì zháo le"),
    (
        "我今晚睡得着",
        "wo jin wan shui de zhao",
        "wǒ jīn wǎn shuì de zháo",
    ),
    ("觉得", "jue de", "jué de"),
    ("看着", "kan zhe", "kàn zhe"),
];

fn record(report: &mut Report, key: String, correct: bool) {
    let counts = report.entry(key).or_default();
    counts[0] += usize::from(correct);
    counts[1] += 1;
}

const fn group(count: usize) -> &'static str {
    if count == 1 { "unique" } else { "multiple" }
}

fn parse_predictions(data: &str) -> Result<HashMap<String, Prediction>> {
    let mut predictions = HashMap::new();
    for line in data.lines() {
        let p: Prediction = serde_json::from_str(line)?;
        ensure!(
            predictions.insert(p.source.clone(), p).is_none(),
            "Duplicate prediction"
        );
    }
    Ok(predictions)
}

fn tone_errors(row: &Reference, actual: &[String], expected: &[String]) -> usize {
    row.hanzi
        .chars()
        .zip(actual.iter().zip(expected))
        .filter(|(c, (a, b))| is_hanzi(*c) && a != b)
        .count()
}

fn best_reading<'a>(row: &'a Reference, values: &[String]) -> &'a [String] {
    row.readings
        .iter()
        .rev()
        .min_by_key(|r| tone_errors(row, values, r))
        .expect("validated readings")
}

fn record_reranking(
    p: &Prediction,
    pool: &[String],
    top5: bool,
    hit: impl Fn(&[String]) -> bool,
    mut add: impl FnMut(&str, bool),
) {
    if let Some((old, n)) = p.polish_ranked.as_ref().zip(p.polish_size) {
        let found = hit(&pool[..n.min(pool.len())]);
        add("before_denoise_pool", found);
        add("before_denoise_top5", hit(old));
        if !found {
            add("denoise_recovered", hit(pool));
            add("denoise_missing/top5", top5);
        } else if !hit(old) {
            add("denoise_low/top5", top5);
        } else {
            add("denoise_retained/top5", top5);
        }
    }
    if let Some((old, n)) = p.cloze_ranked.as_ref().zip(p.cloze_size) {
        let found = hit(&pool[..n.min(pool.len())]);
        add("before_polish_pool", found);
        add("before_polish_top5", hit(old));
        if !found {
            add("polish_recovered", hit(pool));
            add("polish_missing/top5", top5);
        } else if !hit(old) {
            add("polish_low/top5", top5);
        } else {
            add("polish_retained/top5", top5);
        }
    }
    if let Some((old, n)) = p.phrase_ranked.as_ref().zip(p.phrase_size) {
        let found = hit(&pool[..n.min(pool.len())]);
        add("before_cloze_pool", found);
        add("before_cloze_top5", hit(old));
        if !found {
            add("cloze_recovered", hit(pool));
            add("cloze_missing/top5", top5);
        } else if !hit(old) {
            add("cloze_low/top5", top5);
        } else {
            add("cloze_retained/top5", top5);
        }
    }
    if let Some((old, n)) = p.expanded_ranked.as_ref().zip(p.expanded_size) {
        let found = hit(&pool[..n.min(pool.len())]);
        add("before_phrases_pool", found);
        add("before_phrases_top5", hit(old));
        if !found {
            add("phrase_recovered", hit(pool));
            add("phrase_missing/top5", top5);
        } else if !hit(old) {
            add("phrase_low/top5", top5);
        } else {
            add("phrase_retained/top5", top5);
        }
    }
    if let Some((prior, n)) = p.mask_ranked.as_ref().zip(p.mask_size) {
        let present = hit(&pool[..n.min(pool.len())]);
        if let Some((old, count)) = p.list_ranked.as_ref().zip(p.list_size) {
            let covered = hit(&pool[..count.min(pool.len())]);
            if let Some((prev, n)) = p.review_ranked.as_ref().zip(p.review_size) {
                let found = hit(&pool[..n.min(pool.len())]);
                add("review_pool", found);
                add("review_top5", hit(prev));
                if !found {
                    add("expanded_recovered", hit(pool));
                    add("expanded_missing/top5", top5);
                } else if !hit(prev) {
                    add("expanded_low/top5", top5);
                    if hit(old) {
                        add("expanded_regressed/top5", top5);
                    }
                } else {
                    add("expanded_retained/top5", top5);
                }
            }
            add("list_pool", covered);
            add("list_top5", hit(old));
            if !covered {
                add("review_recovered", hit(pool));
                add("review_missing/top5", top5);
            } else if !hit(old) {
                add("review_low/top5", top5);
                if hit(prior) {
                    add("review_regressed/top5", top5);
                }
            } else {
                add("review_retained/top5", top5);
            }
        }
        add("mask_pool", present);
        add("mask_top5", hit(prior));
        add("mask_top1", hit(&prior[..1.min(prior.len())]));
        if !present {
            add("list_recovered", hit(pool));
            add("list_missing/top5", top5);
        } else if !hit(prior) {
            add("list_low/top5", top5);
        } else {
            add("list_retained/top5", top5);
        }
    }
}

fn record_search(report: &mut Report, row: &Reference, p: &Prediction, top5: bool) {
    let (Some(pool), Some(original)) = (&p.pool, &p.original) else {
        return;
    };
    let hit = |texts: &[String]| texts.iter().any(|answer| row.answers.contains(answer));
    let prefix = group(row.answers.len());
    let mut add = |metric: &str, success| record(report, format!("all/{prefix}/{metric}"), success);
    record_reranking(p, pool, top5, hit, &mut add);
    let Some((ranked, size)) = p.span_ranked.as_ref().zip(p.span_size) else {
        return;
    };
    if let Some((beam, n)) = p.beam_ranked.as_ref().zip(p.beam_size) {
        let present = hit(&pool[..n.min(pool.len())]);
        let retained = hit(beam);
        if let Some((prior, count)) = p.wide_ranked.as_ref().zip(p.wide_size) {
            let found = hit(&pool[..count.min(pool.len())]);
            if let Some((mixed, n)) = p.mix_ranked.as_ref().zip(p.mix_size) {
                let present = hit(&pool[..n.min(pool.len())]);
                add("mix_pool", present);
                add("mix_top5", hit(mixed));
                if !present {
                    add("mask_recovered", hit(pool));
                    add("mask_missing/top5", top5);
                } else if !hit(mixed) {
                    add("mask_low/top5", top5);
                    if hit(prior) {
                        add("mask_regressed/top5", top5);
                    }
                } else {
                    add("mask_retained/top5", top5);
                }
            }
            add("wide_pool", found);
            add("wide_top5", hit(prior));
            if !found {
                add("mix_recovered", hit(pool));
                add("mix_missing/top5", top5);
            } else if !hit(prior) {
                add("mix_low/top5", top5);
                if retained {
                    add("mix_regressed/top5", top5);
                }
            } else {
                add("mix_retained/top5", top5);
            }
        }
        add("beam_pool", present);
        add("beam_top5", retained);
        if !present {
            add("wide_recovered", hit(pool));
            add("wide_missing/top5", top5);
        } else if !retained {
            add("wide_low/top5", top5);
            if hit(ranked) {
                add("wide_regressed/top5", top5);
            }
        } else {
            add("wide_retained/top5", top5);
        }
    }
    let before = hit(&pool[..size.min(pool.len())]);
    add("span_pool", before);
    add("expanded_pool", hit(pool));
    add("span_top5", hit(ranked));
    let outcome = if !before {
        "missing"
    } else if !hit(ranked) {
        "below_five"
    } else {
        "in_five"
    };
    add(&format!("{outcome}/now_top5"), top5);
    if !before {
        add("pool_recovered", hit(pool));
    }
    if before && !hit(ranked) && p.previous_ranked.as_ref().is_some_and(|old| hit(old)) {
        add("regressed/now_top5", top5);
    }
    if !hit(ranked) {
        add(&format!("{outcome}/in_original"), hit(original));
    }
}

fn score(rows: &[Reference], data: &str) -> Result<Report> {
    let mut predictions = parse_predictions(data)?;
    let mut report = Report::new();
    let mut pairs = HashMap::new();
    for row in rows {
        let p = predictions
            .remove(&row.source)
            .with_context(|| format!("Missing prediction for {}", row.source))?;
        let size = row.hanzi.chars().count();
        ensure!(
            p.reading.len() == size,
            "Misaligned prediction for {}",
            row.source
        );
        let forward = group(row.readings.len());
        let reverse = group(row.answers.len());
        let reference = best_reading(row, &p.reading);
        let tones_correct = tone_errors(row, &p.reading, reference) == 0;
        let ranked = p.ranked.as_deref().unwrap_or_default();
        let top1 = ranked.first().is_some_and(|a| row.answers.contains(a));
        let top5 = ranked.iter().take(5).any(|a| row.answers.contains(a));
        record_search(&mut report, row, &p, top5);
        if REGRESSIONS.iter().any(|(hanzi, _, _)| *hanzi == row.hanzi) {
            record(
                &mut report,
                format!("regression/{}/tones", row.hanzi),
                tones_correct,
            );
            if p.ranked.is_some() {
                for (metric, hit) in [("top1", top1), ("top5", top5)] {
                    record(
                        &mut report,
                        format!("regression/{}/{metric}", row.hanzi),
                        hit,
                    );
                }
            }
        }
        for category in [row.category.name(), "all"] {
            for (i, ((actual, expected), c)) in p
                .reading
                .iter()
                .zip(reference)
                .zip(row.hanzi.chars())
                .enumerate()
            {
                if !is_hanzi(c) {
                    continue;
                }
                record(
                    &mut report,
                    format!("{category}/{forward}/tones"),
                    actual == expected,
                );
                if row.ambiguous.contains(&i) {
                    record(
                        &mut report,
                        format!("{category}/{forward}/ambiguous"),
                        actual == expected,
                    );
                    record(
                        &mut report,
                        format!("{category}/{forward}/ambiguous_errors"),
                        actual != expected,
                    );
                }
            }
            if !row.hidden.is_empty() {
                let masked = p.masked.as_ref().context("Missing masked prediction")?;
                ensure!(masked.len() == size, "Misaligned masked prediction");
                let expected = best_reading(row, masked);
                for &i in &row.hidden {
                    record(
                        &mut report,
                        format!("{category}/{forward}/hidden"),
                        masked[i] == expected[i],
                    );
                }
            }
            if p.ranked.is_some() {
                record(&mut report, format!("{category}/{reverse}/top1"), top1);
                record(&mut report, format!("{category}/{reverse}/top5"), top5);
            }
        }
        if let Some(pair) = &row.pair {
            let mut include = |metric, correct: bool, count: usize| {
                let (both, alternatives) = pairs.entry((&pair.id, metric)).or_insert((true, 1));
                *both &= correct;
                *alternatives = (*alternatives).max(count);
            };
            match pair.input {
                Input::Hanzi => include("tones", tones_correct, row.readings.len()),
                Input::Pinyin if p.ranked.is_none() => (),
                Input::Pinyin => {
                    include("top1", top1, row.answers.len());
                    include("top5", top5, row.answers.len());
                }
            }
        }
    }
    ensure!(predictions.is_empty(), "Unexpected predictions");
    for ((_, metric), (both, count)) in pairs {
        record(
            &mut report,
            format!("pairs/{}/{metric}", group(count)),
            both,
        );
    }
    Ok(report)
}

fn accuracy(
    candidate: &Report,
    baseline: &Report,
) -> Result<std::collections::BTreeMap<&'static str, bool>> {
    let counts = |key: &str| -> Result<(usize, usize, usize)> {
        let &[hits, total] = candidate.get(key).context("Missing candidate metric")?;
        let &[prior, size] = baseline.get(key).context("Missing baseline metric")?;
        ensure!(
            size == total && total > 0 && hits <= total && prior <= total,
            "Incompatible counts for {key}"
        );
        Ok((hits, prior, total))
    };
    let forward = |metric: &str| -> Result<_> {
        let (unique, prior_unique, unique_total) = counts(&format!("all/unique/{metric}"))?;
        let (multiple, prior_multiple, multiple_total) = counts(&format!("all/multiple/{metric}"))?;
        Ok((
            unique + multiple,
            prior_unique + prior_multiple,
            unique_total + multiple_total,
        ))
    };
    let (tones, _, characters) = forward("tones")?;
    let (correct, prior, ambiguous) = forward("ambiguous")?;
    Ok(std::collections::BTreeMap::from([
        ("tones", 200 * tones >= 199 * characters),
        ("ambiguous", 100 * correct >= 97 * ambiguous),
        (
            "error_reduction",
            10 * (ambiguous - correct) <= 7 * (ambiguous - prior),
        ),
    ]))
}

fn dictionaries(
    rows: &[Reference],
    cedict: &str,
    counts: &str,
    training: Option<&str>,
) -> Result<(mandarin::Dictionary, mandarin::Dictionary)> {
    let hidden: HashSet<char> = rows
        .iter()
        .flat_map(|row| {
            row.hanzi
                .chars()
                .enumerate()
                .filter_map(|(i, c)| row.hidden.contains(&i).then_some(c))
        })
        .collect();
    let filtered = cedict
        .lines()
        .filter(|line| {
            !line
                .split_whitespace()
                .nth(1)
                .is_some_and(|word| word.chars().any(|c| hidden.contains(&c)))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let load = |data: &str| -> Result<_> {
        let dictionary = mandarin::Dictionary::new(data, counts);
        match training {
            Some(samples) => Ok(dictionary.contextual(samples)?),
            None => Ok(dictionary),
        }
    };
    Ok((load(cedict)?, load(&filtered)?))
}

fn predict(
    rows: &[Reference],
    cedict: &str,
    counts: &str,
    training: Option<&str>,
) -> Result<String> {
    let (dictionary, masked) = dictionaries(rows, cedict, counts, training)?;
    let mut output = Vec::new();
    for row in rows {
        serde_json::to_writer(
            &mut output,
            &serde_json::json!({
                "source":row.source,
                "reading":dictionary.convert(&row.hanzi),
                "ranked":dictionary.reverse(&row.pinyin),
                "masked":masked.convert(&row.hanzi),
            }),
        )?;
        output.push(b'\n');
    }
    Ok(String::from_utf8(output)?)
}

fn check_coverage(rows: &[Reference]) -> Result<()> {
    ensure!(
        rows.iter().any(|r| !r.ambiguous.is_empty()),
        "Missing ambiguous readings"
    );
    ensure!(
        rows.iter().any(|r| !r.hidden.is_empty()),
        "Missing hidden readings"
    );
    for (hanzi, pinyin, reading) in REGRESSIONS {
        ensure!(
            rows.iter().any(|r| r.hanzi == hanzi
                && r.pinyin == pinyin
                && r.readings.iter().any(|a| a.join(" ") == reading)),
            "Missing regression for {hanzi}"
        );
    }
    Ok(())
}

fn warn_if_unreachable(
    [correct, total]: [usize; 2],
    mut diagnostics: impl Write,
) -> std::io::Result<()> {
    if correct * 10 > total * 9 {
        writeln!(
            diagnostics,
            "Review the baseline. Unique reverse rank-one accuracy exceeds 90%. A gain of 10 percentage points would exceed 100%."
        )?;
    }
    Ok(())
}

fn validation(data: &str) -> Result<Vec<Reference>> {
    let mut refs = String::new();
    let mut count = 0;
    for (index, line) in data.lines().enumerate() {
        let mut row: serde_json::Value = serde_json::from_str(line)?;
        ensure!(
            row["split"] == "validation" && row["status"] == "AI-verified",
            "Expected verified validation row"
        );
        let fields = row.as_object_mut().context("Expected validation object")?;
        fields.retain(|name, _| {
            matches!(
                name.as_str(),
                "source" | "hanzi" | "pinyin" | "readings" | "answers" | "ambiguous" | "sessions"
            )
        });
        fields
            .entry("source")
            .or_insert_with(|| serde_json::json!(format!("sample/{index}")));
        fields.insert("category".into(), serde_json::json!("everyday"));
        refs.push_str(&row.to_string());
        refs.push('\n');
        count += 1;
    }
    ensure!(count > 0, "Empty validation set");
    read(&refs, [count, 0, 0])
}

fn pool_coverage(rows: &[Reference], dictionary: &mandarin::Dictionary) -> Report {
    let mut report = Report::new();
    for row in rows {
        let candidates = dictionary.reverse_candidates(&row.pinyin);
        if row.answers.len() == 1 && !candidates.contains(&row.answers[0]) {
            let mut chars = row.answers[0].chars().filter(|&c| is_hanzi(c));
            let seed = dictionary.dictionary_only(&row.pinyin, true, &HashMap::new(), 0..0);
            let locks = seed
                .first()
                .into_iter()
                .flatten()
                .enumerate()
                .filter(|(_, unit)| unit.source.chars().next().is_some_and(char::is_lowercase))
                .filter_map(|(i, _)| chars.next().map(|c| (i, c.to_string())))
                .collect();
            let possible = dictionary
                .dictionary_only(&row.pinyin, true, &locks, 0..0)
                .iter()
                .any(|units| {
                    units
                        .iter()
                        .flat_map(|u| [u.value, u.gap])
                        .collect::<String>()
                        == row.answers[0]
                });
            record(&mut report, "unique/missing_reachable".into(), possible);
        }
        for size in [5, 16] {
            let found = candidates
                .iter()
                .take(size)
                .any(|answer| row.answers.contains(answer));
            record(
                &mut report,
                format!("{}/pool{size}", group(row.answers.len())),
                found,
            );
        }
    }
    report
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    run(
        std::env::args_os().skip(1).map(std::path::PathBuf::from),
        std::io::stdout(),
    )
}

fn onnx(
    rows: &[Reference],
    root: &std::path::Path,
    args: impl Iterator<Item = std::path::PathBuf>,
    warm: bool,
) -> Result<String> {
    let mut params = args
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if let [architecture, layout, precision, cedict, counts, training] = params.as_slice()
        && layout == "reader"
    {
        ensure!(
            !warm && architecture == "bert" && precision == "fp32",
            "Use the FP32 Chinese BERT reader in accuracy mode"
        );
        let (dictionary, masked) = dictionaries(
            rows,
            &std::fs::read_to_string(cedict)?,
            &std::fs::read_to_string(counts)?,
            Some(&std::fs::read_to_string(training)?),
        )?;
        return inference::reader_predictions(rows, &dictionary, &masked, root);
    }
    let previous = if params.len() == 8 && params[6] == "--compare-ranker" {
        let file = params.pop();
        params.pop();
        file
    } else {
        None
    };
    let context = params.last().is_some_and(|arg| arg == "--context");
    ensure!(
        previous.is_none() || (context && !warm),
        "Rank comparison requires contextual accuracy mode"
    );
    if context {
        params.pop();
    }
    let [architecture, layout, precision, cedict, counts] = params.as_slice() else {
        anyhow::bail!("Expected architecture, layout, precision, dictionary, counts");
    };
    let counts = std::fs::read_to_string(counts)?;
    let (mut dictionary, masked) =
        dictionaries(rows, &std::fs::read_to_string(cedict)?, &counts, None)?;
    if context {
        dictionary.index_pairs(&counts);
    }
    inference::predict(
        rows,
        &dictionary,
        &masked,
        root,
        [architecture, layout, precision],
        warm,
        (context, previous.as_deref().map(std::path::Path::new)),
    )
}

fn run(mut args: impl Iterator<Item = std::path::PathBuf>, mut output: impl Write) -> Result<()> {
    let first = args.next().context("Provide the reference file")?;
    let sample = first == std::path::Path::new("--validation");
    let (reference, frozen) = if sample {
        (args.next().context("Provide the validation file")?, None)
    } else if first == std::path::Path::new("--qualify") {
        let file = args.next().context("Provide baseline scores")?;
        (
            args.next().context("Provide the reference file")?,
            Some(serde_json::from_slice::<Report>(&std::fs::read(file)?)?),
        )
    } else {
        (first, None)
    };
    let data = std::fs::read_to_string(reference)?;
    let rows = if sample {
        validation(&data)?
    } else {
        let rows = read(&data, [6000, 3000, 1000])?;
        check_coverage(&rows)?;
        rows
    };
    let path = args
        .next()
        .context("Provide predictions or dictionary and counts")?;
    let counts_path = args.next();
    if path == std::path::Path::new("--pool") {
        let dict = mandarin::Dictionary::new(
            &std::fs::read_to_string(counts_path.context("Provide dictionary")?)?,
            &std::fs::read_to_string(args.next().context("Provide counts")?)?,
        );
        writeln!(
            output,
            "{}",
            serde_json::to_string_pretty(&pool_coverage(&rows, &dict))?
        )?;
        return Ok(());
    }
    let warm = path == std::path::Path::new("--warm");
    let predictions = if warm || path == std::path::Path::new("--onnx") {
        let root = counts_path.as_ref().context("Provide model directory")?;
        let data = onnx(&rows, root, args, warm)?;
        if warm {
            writeln!(output, "{data}")?;
            return Ok(());
        }
        data
    } else if let Some(counts) = &counts_path {
        let training = args.next().map(std::fs::read_to_string).transpose()?;
        ensure!(args.next().is_none(), "Unexpected benchmark argument");
        predict(
            &rows,
            &std::fs::read_to_string(&path)?,
            &std::fs::read_to_string(counts)?,
            training.as_deref(),
        )?
    } else {
        std::fs::read_to_string(&path)?
    };
    let mut results = score(&rows, &predictions)?;
    if sample {
        results.retain(|key, _| key.starts_with("all/"));
    }
    if let Some(frozen) = frozen {
        let gates = accuracy(&results, &frozen)?;
        let regressions = results
            .iter()
            .filter(|(key, _)| key.starts_with("regression/") && key.ends_with("/tones"))
            .all(|(_, counts)| *counts == [1, 1]);
        let qualified = regressions && gates.values().all(|passed| *passed);
        let summary = serde_json::json!({"scores":results,"gates":gates,"regressions":regressions,"qualified":qualified});
        writeln!(output, "{}", serde_json::to_string_pretty(&summary)?)?;
        return Ok(());
    }
    if counts_path.is_some()
        && path != std::path::Path::new("--onnx")
        && let Some(&counts) = results.get("all/unique/top1")
    {
        warn_if_unreachable(counts, std::io::stderr())?;
    }
    writeln!(output, "{}", serde_json::to_string_pretty(&results)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use googletest::prelude::{assert_that, eq};

    use super::read;

    #[test]
    fn compares_old_and_new_results_for_the_same_inputs() -> anyhow::Result<()> {
        let data = r#"{"split":"validation","status":"AI-verified","sessions":["a","b","c","d"],"hanzi":"喝杯","readings":[["hē","bēi"]],"pinyin":"he bei","answers":["喝杯"]}"#;
        let rows = super::validation(data)?;
        let mut report = super::Report::new();
        let mut prediction: super::Prediction = serde_json::from_str(
            r#"{"source":"sample/0","reading":[],"ranked":["喝杯"],"original":["河北"],"pool":["河北","喝杯"],"previous_ranked":["河北"]}"#,
        )?;
        prediction.span_size = Some(1);
        prediction.span_ranked = Some(vec!["河北".to_owned()]);
        super::record_search(&mut report, &rows[0], &prediction, true);
        prediction.span_size = Some(2);
        prediction.previous_ranked = Some(vec!["喝杯".to_owned()]);
        super::record_search(&mut report, &rows[0], &prediction, true);
        prediction.span_ranked = Some(vec!["喝杯".to_owned()]);
        super::record_search(&mut report, &rows[0], &prediction, false);
        assert_that!(report["all/unique/pool_recovered"], eq([1, 1]));
        assert_that!(report["all/unique/regressed/now_top5"], eq([1, 1]));
        assert_that!(report["all/unique/below_five/now_top5"], eq([1, 1]));
        assert_that!(report["all/unique/in_five/now_top5"], eq([0, 1]));
        Ok(())
    }

    #[test]
    fn distinguishes_a_pruned_path_from_an_unknown_character() -> anyhow::Result<()> {
        let dictionary = mandarin::Dictionary::new(
            "嘛 嘛 [ma5]\n媽 妈 [ma1]\n馬 马 [ma3]\n麻 麻 [ma2]\n罵 骂 [ma4]\n碼 码 [ma3]",
            "",
        );
        let data = r#"{"split":"validation","status":"AI-verified","sessions":["a","b","c","d"],"hanzi":"麻麻","readings":[["má","má"]],"pinyin":"ma ma","answers":["麻麻"]}"#;
        let report = super::pool_coverage(&super::validation(data)?, &dictionary);
        assert_that!(report["unique/missing_reachable"], eq([1, 1]));
        let missing = super::validation(&data.replace("麻麻", "玛玛").replace("má", "mǎ"))?;
        let report = super::pool_coverage(&missing, &dictionary);
        assert_that!(report["unique/missing_reachable"], eq([0, 1]));
        Ok(())
    }

    #[test]
    fn validation_excludes_training_examples_and_unverified_rows() -> anyhow::Result<()> {
        let data = r#"{"split":"validation","status":"AI-verified","sessions":["a","b","c","d"],"hanzi":"马","readings":[["mǎ"]],"pinyin":"ma","answers":["马"]}"#;
        let rows = super::validation(data)?;
        assert_that!(rows.len(), eq(1));
        assert_that!(
            super::validation(&data.replace("validation", "train")).is_err(),
            eq(true)
        );
        assert_that!(
            super::validation(&data.replace("AI-verified", "unverified")).is_err(),
            eq(true)
        );
        Ok(())
    }

    #[test]
    fn dictionary_misses_all_three_reading_targets() -> anyhow::Result<()> {
        let baseline = serde_json::from_str(&std::fs::read_to_string(
            "mandarin/evaluation/baseline-v1.json",
        )?)?;
        let gates = super::accuracy(&baseline, &baseline)?;
        assert_that!(gates.len(), eq(3));
        assert_that!(gates.values().any(|passed| *passed), eq(false));
        Ok(())
    }
    #[test]
    fn only_baselines_above_ninety_percent_need_review() -> anyhow::Result<()> {
        let mut warning = Vec::new();
        super::warn_if_unreachable([9, 10], &mut warning)?;
        assert_that!(warning.is_empty(), eq(true));
        super::warn_if_unreachable([901, 1000], &mut warning)?;
        assert_that!(
            String::from_utf8(warning)?
                .contains("A gain of 10 percentage points would exceed 100%."),
            eq(true)
        );
        Ok(())
    }
    #[test]
    fn dictionary_run_scores_every_regression_in_both_directions() -> anyhow::Result<()> {
        let mut output = Vec::new();
        super::run(
            [
                "mandarin/evaluation/v1/references.jsonl",
                "mandarin/data/cedict.txt",
                "mandarin/data/dict.txt",
            ]
            .into_iter()
            .map(std::path::PathBuf::from),
            &mut output,
        )?;
        let scores: super::Report = serde_json::from_slice(&output)?;
        let frozen: super::Report =
            serde_json::from_slice(&std::fs::read("mandarin/evaluation/baseline-v1.json")?)?;
        assert_that!(&scores, eq(&frozen));
        for sentence in ["我想睡觉", "他睡着了", "我今晚睡得着", "觉得", "看着"] {
            for metric in ["tones", "top1", "top5"] {
                assert_that!(scores[&format!("regression/{sentence}/{metric}")][1], eq(1));
            }
        }
        Ok(())
    }
    #[test]
    fn reports_a_missed_regression_even_when_aggregate_accuracy_passes() -> anyhow::Result<()> {
        let rows = read(
            &std::fs::read_to_string("mandarin/evaluation/v1/references.jsonl")?,
            [6000, 3000, 1000],
        )?;
        super::check_coverage(&rows)?;
        let mut predictions = String::new();
        for row in &rows {
            let mut reading = row.readings[0].clone();
            let mut ranked = vec![row.hanzi.clone()];
            if row.hanzi == "我想睡觉" {
                reading[3] = "jué".to_owned();
                ranked.clear();
            }
            predictions.push_str(
                &serde_json::json!({
                    "source":row.source, "reading":reading,"ranked":ranked,"masked":row.readings[0]
                })
                .to_string(),
            );
            predictions.push('\n');
        }
        let path =
            std::path::PathBuf::from(std::env::var("TEST_TMPDIR")?).join("predictions.jsonl");
        std::fs::write(&path, predictions)?;
        let mut assessed = Vec::new();
        super::run(
            [
                "--qualify".into(),
                "mandarin/evaluation/baseline-v1.json".into(),
                "mandarin/evaluation/v1/references.jsonl".into(),
                path.clone(),
            ]
            .into_iter(),
            &mut assessed,
        )?;
        let summary: serde_json::Value = serde_json::from_slice(&assessed)?;
        assert_that!(summary["gates"]["tones"].as_bool(), eq(Some(true)));
        assert_that!(summary["qualified"].as_bool(), eq(Some(false)));
        let mut output = Vec::new();
        super::run(
            ["mandarin/evaluation/v1/references.jsonl".into(), path].into_iter(),
            &mut output,
        )?;
        let scores: super::Report = serde_json::from_slice(&output)?;
        let [correct, total] = scores["all/unique/top1"];
        assert_that!(correct * 100 > total * 99, eq(true));
        for metric in ["tones", "top1", "top5"] {
            assert_that!(scores[&format!("regression/我想睡觉/{metric}")], eq([0, 1]));
            assert_that!(scores[&format!("regression/他睡着了/{metric}")], eq([1, 1]));
        }
        Ok(())
    }

    #[test]
    fn requires_independent_sessions_and_full_category_counts() {
        let row = r#"{"source":"Tatoeba/2","sessions":["f1","f2","r1","r2"],"category":"everyday","hanzi":"我","readings":[["wǒ"]],"pinyin":"wo","answers":["我"]}"#;
        assert_that!(read(row, [1, 0, 0]).is_ok(), eq(true));
        assert_that!(read(&row.replace("r2", "r1"), [1, 0, 0]).is_err(), eq(true));
        assert_that!(read(row, [6000, 3000, 1000]).is_err(), eq(true));
    }

    #[test]
    fn last_reading_wins_ties_even_when_punctuation_matches_the_first() -> anyhow::Result<()> {
        let rows = read(
            r#"{"source":"1","sessions":["f1","f2","r1","r2"],"category":"edge","hanzi":"你好！","readings":[["nǐ","hǎo","！"],["ní","hào","!"]],"pinyin":"ni hao!","answers":["你好！"],"ambiguous":[0],"hidden":[1]}"#,
            [0, 0, 1],
        )?;
        let results = super::score(
            &rows,
            r#"{"source":"1","reading":["ní","hǎo","！"],"ranked":["你好！"],"masked":["ní","hǎo","！"]}"#,
        )?;
        assert_that!(results["edge/multiple/ambiguous"], eq([1, 1]));
        assert_that!(results["edge/multiple/hidden"], eq([0, 1]));
        Ok(())
    }

    #[test]
    fn scores_complete_pairs_and_keeps_rank_and_tone_errors_separate() -> anyhow::Result<()> {
        let rows = read(
            r#"{"source":"1","sessions":["f1","f2","r1","r2"],"category":"context","hanzi":"银行。","readings":[["yín","háng","。"]],"pinyin":"yin hang。","answers":["银行。"],"pair":{"id":"1","input":"hanzi","local":"行"},"ambiguous":[1],"hidden":[1]}
{"source":"2","sessions":["f1","f2","r1","r2"],"category":"context","hanzi":"行走","readings":[["xíng","zǒu"]],"pinyin":"xing zou","answers":["行走"],"pair":{"id":"1","input":"hanzi","local":"行"},"ambiguous":[0]}
{"source":"3","sessions":["f1","f2","r1","r2"],"category":"edge","hanzi":"他!","readings":[["tā","!"]],"pinyin":"ta!","answers":["他!","她!"]}"#,
            [0, 2, 1],
        )?;
        let data = r#"{"source":"1","reading":["yín","hǎng","!"],"ranked":["a","b","c","d","银行。"],"masked":["yín","行","。"]}
{"source":"2","reading":["xíng","zǒu"],"ranked":["行走"]}
{"source":"3","reading":["tá","!"],"ranked":["她!"]}"#;
        let results = super::score(&rows, data)?;
        let corrected = super::score(&rows, &data.replace("hǎng", "háng"))?;
        assert_that!(corrected["context/unique/ambiguous_errors"], eq([0, 2]));
        let unmatched = super::score(
            &rows,
            &data.replace("hǎng", "行").replace("银行。", "银hang。"),
        )?;
        assert_that!(unmatched["all/unique/ambiguous_errors"], eq([1, 2]));
        assert_that!(unmatched["all/unique/tones"], eq([3, 5]));
        assert_that!(unmatched["all/unique/top5"], eq([1, 2]));
        assert_that!(corrected["pairs/unique/tones"], eq([1, 1]));
        let get = |metric: &str| results[metric];
        assert_that!(get("context/unique/tones"), eq([3, 4]));
        assert_that!(get("context/unique/ambiguous"), eq([1, 2]));
        assert_that!(get("context/unique/hidden"), eq([0, 1]));
        assert_that!(get("context/unique/top1"), eq([1, 2]));
        assert_that!(get("edge/multiple/top1"), eq([1, 1]));
        assert_that!(get("pairs/unique/tones"), eq([0, 1]));
        assert_that!(get("edge/unique/tones"), eq([0, 1]));
        assert_that!(results.contains_key("pairs/unique/top1"), eq(false));
        assert_that!(get("context/unique/top5"), eq([2, 2]));
        Ok(())
    }

    #[test]
    fn reverse_pair_requires_both_sentences_in_the_first_five() -> anyhow::Result<()> {
        let rows = read(
            r#"{"source":"1","sessions":["f1","f2","r1","r2"],"category":"context","hanzi":"是我","readings":[["shì","wǒ"]],"pinyin":"shi wo","answers":["是我"],"pair":{"id":"1","input":"pinyin","local":"shi"}}
{"source":"2","sessions":["f1","f2","r1","r2"],"category":"context","hanzi":"十个","readings":[["shí","gè"]],"pinyin":"shi ge","answers":["十个"],"pair":{"id":"1","input":"pinyin","local":"shi"}}"#,
            [0, 2, 0],
        )?;
        let data = r#"{"source":"1","reading":["shì","wǒ"],"ranked":["是我"]}
{"source":"2","reading":["shí","gè"],"ranked":["a","b","c","d","十个"]}"#;
        let results = super::score(&rows, data)?;
        assert_that!(results["pairs/unique/top1"], eq([0, 1]));
        assert_that!(results["pairs/unique/top5"], eq([1, 1]));
        let sixth = super::score(&rows, &data.replace("\"d\"", "\"d\",\"e\""))?;
        assert_that!(sixth["pairs/unique/top5"], eq([0, 1]));
        Ok(())
    }

    #[test]
    fn baseline_hides_both_character_and_phrase_entries() -> anyhow::Result<()> {
        let rows = read(
            r#"{"source":"1","sessions":["f1","f2","r1","r2"],"category":"everyday","hanzi":"银行","readings":[["yín","háng"]],"pinyin":"yin hang","answers":["银行"],"hidden":[1]}"#,
            [1, 0, 0],
        )?;
        assert_that!(super::check_coverage(&rows).is_err(), eq(true));
        let predictions = super::predict(
            &rows,
            "銀 银 [yin2]\n行 行 [hang2]\n銀行 银行 [yin2 hang2]",
            "银行 100",
            None,
        )?;
        let results = super::score(&rows, &predictions)?;
        assert_that!(results["all/unique/tones"], eq([2, 2]));
        assert_that!(results["all/unique/hidden"], eq([0, 1]));
        assert_that!(results["all/unique/top1"], eq([1, 1]));
        Ok(())
    }
    #[test]
    fn exercises_onnx_search_and_warm_requests() -> anyhow::Result<()> {
        use std::{fs, path::PathBuf};
        // The fixture has two dynamic input axes. Rank is mean token ID
        // minus 109. Reading and mask logits increase with the class ID.
        let root = PathBuf::from(std::env::var("TEST_TMPDIR")?).join("models");
        let mut vocab = (0..104).map(|i| format!("token{i}")).collect::<Vec<_>>();
        let mut dictionary = String::new();
        let mut counts = String::new();
        for (chars, reading) in [
            ("他她它塔踏塌", "ta1"),
            ("是事市式世视", "shi4"),
            ("好号豪浩耗毫", "hao3"),
            ("人仁任忍认刃", "ren2"),
        ] {
            for c in chars.chars() {
                vocab.push(c.to_string());
                dictionary.push_str(&format!("{c} {c} [{reading}]\n"));
                counts.push_str(&format!("{c} 10 n\n"));
            }
        }
        for (word, pronunciation) in [
            ("好人", "hao3 ren2"),
            ("他是", "ta1 shi4"),
            ("市好", "shi4 hao3"),
        ] {
            dictionary.push_str(&format!("{word} {word} [{pronunciation}]\n"));
            counts.push_str(&format!("{word} 50 n\n"));
        }
        let fixture = PathBuf::from("mandarin/models/test.onnx");
        for arch in ["bert", "macbert"] {
            let dir = root.join(arch);
            fs::create_dir_all(&dir)?;
            fs::write(dir.join("vocab.txt"), vocab.join("\n"))?;
            for head in [
                "shared", "reading", "rank", "span", "list", "expanded", "denoise",
            ] {
                fs::copy(&fixture, dir.join(format!("{head}-fp32.onnx")))?;
            }
        }
        let dict = root.join("cedict");
        let freq = root.join("counts");
        let training = root.join("training");
        fs::write(&dict, dictionary)?;
        fs::write(&freq, counts)?;
        fs::write(&training, "")?;
        fs::write(root.join("inventory.json"), r#"["hǎo","rén","shì","tā"]"#)?;
        let refs = root.join("refs");
        let mut data = String::new();
        for (text, input, reading) in [
            (
                "他是好人",
                "ta shi hao ren",
                vec!["tā", "shì", "hǎo", "rén"],
            ),
            ("好人", "hao ren", vec!["hǎo", "rén"]),
            ("他", "ta", vec!["tā"]),
        ] {
            data.push_str(&serde_json::json!({"split":"validation","status":"AI-verified","sessions":["a","b","c","d"],"hanzi":text,"pinyin":input,"answers":[text],"readings":[reading]}).to_string());
            data.push('\n');
        }
        fs::write(&refs, &data)?;
        let rows = super::validation(&data)?;
        let params = |layout: &str| {
            vec![
                PathBuf::from("bert"),
                layout.into(),
                "fp32".into(),
                dict.clone(),
                freq.clone(),
            ]
        };
        for layout in ["reader", "shared", "separate", "denoise"] {
            let mut args = params(layout);
            if layout == "reader" {
                args.push(training.clone());
            }
            if layout == "denoise" {
                args.extend([
                    "--context".into(),
                    "--compare-ranker".into(),
                    fixture.clone(),
                ]);
            }
            let output = super::onnx(&rows, &root, args.into_iter(), false)?;
            let predictions = super::parse_predictions(&output)?;
            for row in &rows {
                let result = &predictions[&row.source];
                assert_that!(&result.reading, eq(&row.readings[0]));
                if layout == "reader" {
                    assert_that!(result.ranked.is_none(), eq(true));
                    continue;
                }
                let ranked = result.ranked.as_deref().unwrap_or_default();
                assert_that!((1..=5).contains(&ranked.len()), eq(true));
                if layout == "denoise" {
                    assert_that!(result.previous_ranked.is_some(), eq(true));
                    assert_that!(
                        ranked
                            .iter()
                            .all(|s| result.pool.as_ref().is_some_and(|p| p.contains(s))),
                        eq(true)
                    );
                }
            }
            let report = super::score(&rows, &output)?;
            assert_that!(report["all/unique/tones"], eq([7, 7]));
        }

        for (mode, extra) in [
            ("--pool", vec![dict.clone(), freq.clone()]),
            ("--onnx", {
                let mut args = vec![root.clone()];
                args.extend(params("shared"));
                args
            }),
        ] {
            let mut output = Vec::new();
            super::run(
                [PathBuf::from("--validation"), refs.clone(), mode.into()]
                    .into_iter()
                    .chain(extra),
                &mut output,
            )?;
            let report: super::Report = serde_json::from_slice(&output)?;
            assert_that!(report.is_empty(), eq(false));
        }
        for layout in ["unknown", "reader"] {
            let mut args = params(layout);
            if layout == "reader" {
                args.push(training.clone());
            }
            assert_that!(
                super::onnx(&rows, &root, args.into_iter(), true),
                googletest::prelude::err(googletest::prelude::anything())
            );
        }
        let mut args = params("separate");
        args[0] = "unsupported".into();
        assert_that!(
            super::onnx(&rows, &root, args.into_iter(), false),
            googletest::prelude::err(googletest::prelude::anything())
        );
        let mut args = params("shared");
        args.extend(["--compare-ranker".into(), fixture.clone()]);
        assert_that!(
            super::onnx(&rows, &root, args.into_iter(), false),
            googletest::prelude::err(googletest::prelude::anything())
        );
        let mut args = vec![
            PathBuf::from("--validation"),
            refs,
            "--warm".into(),
            root.clone(),
        ];
        args.extend(params("denoise"));
        args.push("--context".into());
        let mut output = Vec::new();
        super::run(args.into_iter(), &mut output)?;
        let timings: Vec<serde_json::Value> = serde_json::from_slice(&output)?;
        assert_that!(timings.len(), eq(54));
        assert_that!(
            timings
                .iter()
                .all(|sample| sample["bytes"].as_u64().unwrap_or_default() > 0),
            eq(true)
        );
        Ok(())
    }

    #[test]
    fn distinguishes_recovery_from_retention_at_each_reranker() -> anyhow::Result<()> {
        let rows = super::validation(
            r#"{"split":"validation","status":"AI-verified","sessions":["a","b","c","d"],"hanzi":"喝杯","readings":[["hē","bēi"]],"pinyin":"he bei","answers":["喝杯"]}"#,
        )?;
        for (size, expected) in [(1, "recovered"), (2, "retained/top5")] {
            let mut data = serde_json::json!({"source":"sample/0","reading":[],"ranked":["喝杯"],"original":["河北"],"pool":["河北","喝杯"]});
            for stage in [
                "span", "beam", "wide", "mix", "mask", "list", "review", "expanded", "phrase",
                "cloze", "polish",
            ] {
                data[format!("{stage}_size")] = serde_json::json!(size);
                data[format!("{stage}_ranked")] = if size == 1 {
                    serde_json::json!(["河北"])
                } else {
                    serde_json::json!(["喝杯"])
                };
            }
            let prediction = serde_json::from_value(data)?;
            let mut report = super::Report::new();
            super::record_search(&mut report, &rows[0], &prediction, true);
            for stage in [
                "mask", "mix", "list", "review", "expanded", "phrase", "cloze", "polish", "denoise",
            ] {
                let key = format!("all/unique/{stage}_{expected}");
                assert_that!(report.get(&key).copied(), eq(Some([1, 1])), "Missing {key}");
            }
        }
        Ok(())
    }
}
