//! Optional Chinese BERT reader. Reverse conversion keeps the existing count model.
use std::{collections::HashMap, path::PathBuf, sync::Arc};

use anyhow::{Context, Result, ensure};
use ort::{session::Session, value::Tensor};
use tokio::sync::Mutex;

use crate::reading;

#[derive(Clone)]
pub(crate) struct Forward(Option<Arc<Mutex<Reader>>>);

struct Reader {
    session: Session,
    vocab: HashMap<String, i64>,
    labels: Vec<String>,
    choices: reading::Choices,
}

impl Forward {
    pub(crate) fn load(dictionary: &mandarin::Dictionary) -> Result<Self> {
        let Some(root) = std::env::var_os("MANDARIN_MODEL_DIR").map(PathBuf::from) else {
            return Ok(Self(None));
        };
        let dir = root.join("bert");
        let vocab = reading::load_vocab(&dir)?;
        let labels = reading::inventory(&root)?;
        let choices = reading::options(dictionary);
        ensure!(
            vocab.get("[UNK]") == Some(&100)
                && vocab.get("[CLS]") == Some(&101)
                && vocab.get("[SEP]") == Some(&102),
            "Unexpected Chinese BERT vocabulary"
        );
        let session = Session::builder()?
            .with_intra_threads(4)?
            .commit_from_file(dir.join("reading-fp32.onnx"))?;
        let mut reader = Reader {
            session,
            vocab,
            labels,
            choices,
        };
        reader.predict("好").context("Invalid forward model")?;
        Ok(Self(Some(Arc::new(Mutex::new(reader)))))
    }

    pub(crate) async fn predict(
        &self,
        dictionary: &mandarin::Dictionary,
        text: &str,
    ) -> Result<Option<Vec<String>>> {
        let Some(reader) = &self.0 else {
            return Ok(None);
        };
        if !text.chars().any(mandarin::is_hanzi) {
            return Ok(None);
        }
        ensure!(
            text.chars().count() <= 510,
            "Input exceeds the encoder window"
        );
        // Wait asynchronously for the one resident session before occupying
        // a blocking worker. Keep the user's text only for this request.
        let mut reader = Arc::clone(reader).lock_owned().await;
        let input = text.to_owned();
        let mut values = tokio::task::spawn_blocking(move || reader.predict(&input)).await??;
        dictionary.restore_resultatives(text, &mut values);
        Ok(Some(values))
    }
}

impl Reader {
    fn predict(&mut self, text: &str) -> Result<Vec<String>> {
        let width = text.chars().count() + 2;
        let (ids, mask) = reading::encode(text, &self.vocab, width);
        let outputs = self.session.run(ort::inputs![
            Tensor::from_array(([1, width], ids))?,
            Tensor::from_array(([1, width], mask))?
        ])?;
        let (shape, scores) = outputs
            .get("reading")
            .context("Missing reading output")?
            .try_extract_tensor::<f32>()?;
        ensure!(
            **shape == [1, i64::try_from(width)?, i64::try_from(self.labels.len())?]
                && scores.iter().all(|v| v.is_finite()),
            "Invalid reading scores"
        );
        reading::decode(text, scores, &self.labels, &self.choices)
    }
}
