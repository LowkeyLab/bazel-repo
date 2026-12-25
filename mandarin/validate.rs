use std::collections::HashSet;
use std::io::Write;

use anyhow::{Result, ensure};
use mandarin::{Dictionary, Example};

fn main() -> Result<()> {
    let rows = include_str!("training/validation.jsonl")
        .lines()
        .map(serde_json::from_str::<Example>)
        .collect::<Result<Vec<_>, _>>()?;
    let hidden: HashSet<_> = rows.iter().flat_map(|row| row.hanzi.chars()).collect();
    let filtered = include_str!("data/cedict.txt")
        .lines()
        .filter(|line| {
            line.split_whitespace()
                .nth(1)
                .is_some_and(|word| !word.contains(|c| hidden.contains(&c)))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let model = Dictionary::new(&filtered, include_str!("data/dict.txt"))
        .contextual(include_str!("training/train.jsonl"))?;
    let mut correct = 0;
    let mut total = 0_usize;
    for row in rows {
        let predicted = model.convert(&row.hanzi);
        ensure!(
            predicted.len() == row.hanzi.chars().count(),
            "misaligned prediction"
        );
        for (i, value) in predicted.iter().enumerate() {
            ensure!(
                !value.contains(|c| hidden.contains(&c)),
                "copied hidden character"
            );
            correct += usize::from(row.readings.iter().any(|r| r[i] == *value));
            total += 1;
        }
    }
    ensure!(total > 0, "empty validation split");
    writeln!(
        std::io::stdout(),
        "Hidden readings: {correct}/{total} ({:.2}%)",
        100.0 * correct as f64 / total as f64
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn predicts_every_hidden_reading() -> anyhow::Result<()> {
        super::main()
    }
}
