//! The benchmark and HTTP server use the same vocabulary and reading constraints.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, Result, ensure};

use mandarin::is_hanzi;

pub(crate) type Choices = BTreeMap<char, BTreeSet<String>>;

pub(crate) fn encode(
    text: &str,
    vocab: &HashMap<String, i64>,
    width: usize,
) -> (Vec<i64>, Vec<i64>) {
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

pub(crate) fn decode(
    text: &str,
    values: &[f32],
    labels: &[String],
    choices: &Choices,
) -> Result<Vec<String>> {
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

pub(crate) fn options(dictionary: &mandarin::Dictionary) -> Choices {
    dictionary
        .readings()
        .into_iter()
        .map(|(c, words)| (c, words.into_iter().map(str::to_owned).collect()))
        .collect()
}

pub(crate) fn inventory(root: &Path) -> Result<Vec<String>> {
    let labels: Vec<String> = serde_json::from_slice(&std::fs::read(root.join("inventory.json"))?)?;
    ensure!(
        !labels.is_empty() && labels.windows(2).all(|pair| pair[0] < pair[1]),
        "Expected a sorted, unique reading inventory"
    );
    Ok(labels)
}

pub(crate) fn load_vocab(dir: &Path) -> Result<HashMap<String, i64>> {
    std::fs::read_to_string(dir.join("vocab.txt"))?
        .lines()
        .enumerate()
        .map(|(i, token)| Ok((token.to_owned(), i64::try_from(i)?)))
        .collect::<Result<HashMap<_, _>>>()
}
