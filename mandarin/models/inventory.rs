use anyhow::Result;

fn main() -> Result<()> {
    let dictionary = mandarin::Dictionary::new(include_str!("../data/cedict.txt"), "");
    let inventory = dictionary
        .readings()
        .into_values()
        .flatten()
        .collect::<std::collections::BTreeSet<_>>();
    serde_json::to_writer(std::io::stdout(), &inventory)?;
    Ok(())
}
