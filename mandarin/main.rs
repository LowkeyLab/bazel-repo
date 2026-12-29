use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::CACHE_CONTROL;
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::net::TcpListener;

use axum::Extension;
use mandarin::Dictionary;
mod forward;
#[path = "models/reading.rs"]
mod reading;
use forward::Forward;

async fn convert(
    State(dictionary): State<Arc<Dictionary>>,
    Extension(reader): Extension<Forward>,
    input: String,
) -> impl IntoResponse {
    let (mode, response) = match reader.predict(&dictionary, &input).await {
        Ok(Some(values)) => ("contextual", Json(values).into_response()),
        Ok(None) => (
            "contextual",
            Json(dictionary.convert(&input)).into_response(),
        ),
        Err(_) => {
            let rows = dictionary.dictionary_only(&input, false, &HashMap::new(), 0..0);
            let values = rows
                .first()
                .into_iter()
                .flatten()
                .map(|u| u.value)
                .collect::<Vec<_>>();
            ("dictionary", Json(values).into_response())
        }
    };
    (
        [("cache-control", "no-store"), ("x-conversion-mode", mode)],
        response,
    )
}

async fn hanzi(State(dictionary): State<Arc<Dictionary>>, input: String) -> impl IntoResponse {
    let best = dictionary
        .reverse(&input)
        .into_iter()
        .next()
        .unwrap_or(input);
    ([(CACHE_CONTROL, "no-store")], Json(best))
}

#[derive(serde::Deserialize)]
struct Correction {
    text: String,
    reverse: bool,
    locks: HashMap<usize, String>,
    selection: [usize; 2],
}

async fn correct(
    state: State<Arc<Dictionary>>,
    Extension(reader): Extension<Forward>,
    request: Json<Correction>,
) -> impl IntoResponse {
    let predictions = if request.reverse {
        Ok(None)
    } else {
        reader.predict(&state.0, &request.text).await
    };
    let failed = predictions.is_err();
    correct_with(
        state,
        request,
        predictions.ok().flatten().as_deref(),
        |dictionary, request| {
            if failed {
                return Err(());
            }
            let [start, end] = request.selection;
            std::panic::catch_unwind(|| {
                dictionary.correct(&request.text, request.reverse, &request.locks, start..end)
            })
            .map_err(|_| ())
        },
    )
}

fn correct_with(
    State(dictionary): State<Arc<Dictionary>>,
    Json(request): Json<Correction>,
    predictions: Option<&[String]>,
    infer: impl for<'a> FnOnce(
        &'a Dictionary,
        &'a Correction,
    ) -> Result<Vec<Vec<mandarin::Unit<'a>>>, ()>,
) -> axum::response::Response {
    let [start, end] = request.selection;
    let (mode, rows, predictions) = match infer(&dictionary, &request) {
        Ok(rows) => ("contextual", rows, predictions.filter(|_| !request.reverse)),
        Err(()) => (
            "dictionary",
            dictionary.dictionary_only(&request.text, request.reverse, &request.locks, start..end),
            None,
        ),
    };
    let Some(best) = rows.first() else {
        return axum::http::StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    // Preserve changes caused by a lock, including changes to neighboring readings.
    let unlocked = (predictions.is_some() && !request.locks.is_empty())
        .then(|| dictionary.convert(&request.text));
    let result: Vec<_> = best
        .iter()
        .enumerate()
        .map(|(i, unit)| {
            let value = predictions
                .filter(|_| {
                    !request.locks.contains_key(&i)
                        && unlocked
                            .as_ref()
                            .is_none_or(|before| before[i] == unit.value)
                })
                .map_or(unit.value, |values| values[i].as_str());
            (unit.source, value, unit.gap)
        })
        .collect();
    let mut alternatives: Vec<Vec<_>> = rows
        .iter()
        .map(|row| row[start..end].iter().map(|unit| unit.value).collect())
        .collect();
    if predictions.is_some() {
        let selected = result[start..end]
            .iter()
            .map(|unit| unit.1)
            .collect::<Vec<_>>();
        alternatives.retain(|row| *row != selected);
        alternatives.insert(0, selected);
        alternatives.truncate(5);
    }
    (
        [("cache-control", "no-store"), ("x-conversion-mode", mode)],
        Json((result, alternatives)),
    )
        .into_response()
}

fn dictionary() -> anyhow::Result<Arc<Dictionary>> {
    static DICTIONARY: std::sync::OnceLock<anyhow::Result<Arc<Dictionary>>> =
        std::sync::OnceLock::new();
    let dictionary = DICTIONARY
        .get_or_init(|| {
            let dictionary = Dictionary::new(
                include_str!("data/cedict.txt"),
                include_str!("data/dict.txt"),
            )
            .contextual(include_str!("training/train.jsonl"))?;
            Ok(Arc::new(dictionary))
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("Invalid bundled training data: {error}"))?;
    Ok(Arc::clone(dictionary))
}

async fn private_response(response: axum::response::Response) -> axum::response::Response {
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        // Extractor errors can include submitted values.
        return (status, [(CACHE_CONTROL, "no-store")]).into_response();
    }
    response
}

fn app() -> anyhow::Result<Router> {
    let dictionary = dictionary()?;
    let reader = Forward::load(
        &dictionary,
        std::env::var_os("MANDARIN_MODEL_DIR").map(Into::into),
    )?;
    Ok(Router::new()
        .route(
            "/",
            get(async || Html(include_str!("index.html"))).post(convert),
        )
        .route(
            "/conversion.js",
            get(async || {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!(env!("READER_JS")),
                )
            }),
        )
        .route("/correct", post(correct))
        .route("/hanzi", post(hanzi))
        .route("/jieba", get(async || include_str!("data/LICENSE")))
        .layer(axum::middleware::map_response(private_response))
        .layer(Extension(reader))
        .layer(DefaultBodyLimit::max(65536))
        .with_state(dictionary))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    if std::env::var_os("MANDARIN_MODEL_DIR").is_some() {
        anyhow::ensure!(
            ort::init().with_telemetry(false).commit()?,
            "ONNX Runtime already initialized"
        );
    }
    let ephemeral = std::env::args().nth(1).as_deref() == Some("--ephemeral");
    let listener = TcpListener::bind(("127.0.0.1", if ephemeral { 0 } else { 3000 })).await?;
    let site = app()?;
    if ephemeral {
        writeln!(std::io::stdout(), "http://{}", listener.local_addr()?)?;
    }
    axum::serve(listener, site).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use googletest::prelude::{assert_that, contains_substring, eq};
    use tower::ServiceExt;

    use super::app;

    #[tokio::test]
    async fn a_lock_can_change_a_neighbor_despite_model_predictions() -> anyhow::Result<()> {
        let dictionary = mandarin::Dictionary::new(
            "甲乙 甲乙 [jia1 yi1] /pair/\n甲 甲 [jia3] /first/\n乙 乙 [yi3] /second/",
            "甲乙 100 n\n甲 1 n\n乙 1 n",
        );
        let predictions = ["jiā", "yī"].map(String::from);
        let request = super::Correction {
            text: "甲乙".to_owned(),
            reverse: false,
            locks: std::collections::HashMap::from([(0, "jiǎ".to_owned())]),
            selection: [1, 2],
        };
        let response = super::correct_with(
            axum::extract::State(std::sync::Arc::new(dictionary)),
            axum::Json(request),
            Some(&predictions),
            |d, r| Ok(d.correct(&r.text, false, &r.locks, 1..2)),
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(
            std::str::from_utf8(&body)?,
            contains_substring(r#"["乙","yǐ",""]"#)
        );
        Ok(())
    }
    #[tokio::test]
    async fn rejects_invalid_corrections_without_echoing_content() -> anyhow::Result<()> {
        let request = Request::post("/correct")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"reverse":"private sentence"}"#))?;
        let response = app()?.oneshot(request).await?;
        assert_that!(response.status(), eq(StatusCode::UNPROCESSABLE_ENTITY));
        assert_that!(
            response.headers()["cache-control"].to_str()?,
            eq("no-store")
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(body.is_empty(), eq(true));
        Ok(())
    }

    #[tokio::test]
    async fn serves_the_reader_and_frequency_license() -> anyhow::Result<()> {
        let site = app()?;
        for (path, expected) in [
            ("/", "Show readings"),
            ("/conversion.js", "/correct"),
            ("/jieba", "Copyright (c) 2013 Sun Junyi"),
        ] {
            let request = Request::get(path).body(Body::empty())?;
            let response = site.clone().oneshot(request).await?;
            assert_that!(response.status(), eq(StatusCode::OK));
            let body = to_bytes(response.into_body(), 16384).await?;
            assert_that!(std::str::from_utf8(&body)?, contains_substring(expected));
        }
        Ok(())
    }

    #[tokio::test]
    async fn ranks_only_the_selected_reading_and_honors_other_locks() -> anyhow::Result<()> {
        let request = Request::post("/correct")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"text":"睡觉。觉","reverse":false,"locks":{"3":"jué"},"selection":[1,2]}"#,
            ))?;
        let response = app()?.oneshot(request).await?;
        assert_that!(response.status(), eq(StatusCode::OK));
        assert_that!(
            response.headers()["cache-control"].to_str()?,
            eq("no-store")
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(
            std::str::from_utf8(&body)?,
            eq(
                r#"[[["睡","shuì",""],["觉","jiào",""],["。","。",""],["觉","jué",""]],[["jiào"],["jué"]]]"#
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn presents_the_model_choice_first_without_overwriting_a_lock() -> anyhow::Result<()> {
        let predictions = ["jué", "jiào"].map(String::from);
        let request = super::Correction {
            text: "觉觉".to_owned(),
            reverse: false,
            locks: std::collections::HashMap::from([(1, "jué".to_owned())]),
            selection: [0, 1],
        };
        let response = super::correct_with(
            axum::extract::State(super::dictionary()?),
            axum::Json(request),
            Some(&predictions),
            |d, r| Ok(d.correct(&r.text, false, &r.locks, 0..1)),
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(
            std::str::from_utf8(&body)?,
            eq(r#"[[["觉","jué",""],["觉","jué",""]],[["jué"],["jiào"]]]"#)
        );
        Ok(())
    }

    #[tokio::test]
    async fn failed_inference_preserves_corrections_and_unmatched_input() -> anyhow::Result<()> {
        let site = axum::Router::new()
            .route(
                "/correct",
                axum::routing::post(|state, request| async move {
                    super::correct_with(state, request, None, |_, _| Err(()))
                }),
            )
            .with_state(super::dictionary()?);
        for (body, expected) in [
            (
                r#"{"text":"睡觉𠀀","reverse":false,"locks":{"1":"jué"},"selection":[1,2]}"#,
                r#"[[["睡","shuì",""],["觉","jué",""],["𠀀","𠀀",""]],[["jué"]]]"#,
            ),
            (
                r#"{"text":"shui jiao xyz!","reverse":true,"locks":{"0":"水"},"selection":[0,1]}"#,
                r#"[[["shui","水",""],["jiao","饺"," "],["xyz","xyz","!"]],[["水"]]]"#,
            ),
        ] {
            let request = Request::post("/correct")
                .header("content-type", "application/json")
                .body(Body::from(body))?;
            let response = site.clone().oneshot(request).await?;
            assert_that!(response.status(), eq(StatusCode::OK));
            assert_that!(
                response.headers()["x-conversion-mode"].to_str()?,
                eq("dictionary")
            );
            let bytes = to_bytes(response.into_body(), 1024).await?;
            assert_that!(std::str::from_utf8(&bytes)?, eq(expected));
        }
        Ok(())
    }

    #[tokio::test]
    async fn rejects_invalid_spans_and_incompatible_locks() -> anyhow::Result<()> {
        let site = app()?;
        for payload in [
            r#"{"text":"shui jiao","reverse":true,"locks":{},"selection":[1,0]}"#,
            r#"{"text":"shui jiao","reverse":true,"locks":{},"selection":[0,3]}"#,
            r#"{"text":"shui jiao","reverse":true,"locks":{"2":"水"},"selection":[0,1]}"#,
            r#"{"text":"shui jiao","reverse":true,"locks":{"0":"觉"},"selection":[0,1]}"#,
        ] {
            let request = Request::post("/correct")
                .header("content-type", "application/json")
                .body(Body::from(payload))?;
            let response = site.clone().oneshot(request).await?;
            assert_that!(response.status(), eq(StatusCode::UNPROCESSABLE_ENTITY));
            assert_that!(
                response.headers()["cache-control"].to_str()?,
                eq("no-store")
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn serves_only_the_best_sentence_without_caching() -> anyhow::Result<()> {
        let request = Request::post("/hanzi").body(Body::from("AI 2: shui jiao!"))?;
        let response = app()?.oneshot(request).await?;
        assert_that!(response.status(), eq(StatusCode::OK));
        assert_that!(
            response.headers()["cache-control"].to_str()?,
            eq("no-store")
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(std::str::from_utf8(&body)?, eq(r#""AI 2: 睡觉!""#));
        Ok(())
    }

    #[tokio::test]
    async fn serves_aligned_readings_without_caching() -> anyhow::Result<()> {
        let request = Request::post("/").body(Body::from(
            "我想睡觉 AI2，觉得\n他睡着了。我今晚睡得着！看着",
        ))?;
        let response = app()?.oneshot(request).await?;
        assert_that!(response.status(), eq(StatusCode::OK));
        assert_that!(
            response.headers()["cache-control"].to_str()?,
            eq("no-store")
        );
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(
            std::str::from_utf8(&body)?,
            eq(
                r#"["wǒ","xiǎng","shuì","jiào"," ","A","I","2","，","jué","de","\n","tā","shuì","zháo","le","。","wǒ","jīn","wǎn","shuì","de","zháo","！","kàn","zhe"]"#
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn ranks_unmarked_sentences() -> anyhow::Result<()> {
        let request = Request::post("/hanzi").body(Body::from(
            "wo xiang shui jiao AI2，jue de\nta shui zhao le。wo jin wan shui de zhao！kan zhe",
        ))?;
        let response = app()?.oneshot(request).await?;
        let body = to_bytes(response.into_body(), 1024).await?;
        assert_that!(
            std::str::from_utf8(&body)?,
            eq(r#""我想睡觉 AI2，觉得\n他睡着了。我今晚睡得着！看着""#)
        );
        Ok(())
    }

    #[test]
    fn offers_distinct_spellings_for_an_unfamiliar_name() -> anyhow::Result<()> {
        let ranked = super::dictionary()?.reverse("luo xin yu");
        let unique: std::collections::HashSet<_> = ranked.iter().collect();
        assert_that!(ranked.len(), eq(5));
        assert_that!(unique.len(), eq(5));
        assert_that!(
            ranked.iter().all(|name| name.chars().count() == 3),
            eq(true)
        );
        Ok(())
    }

    #[tokio::test]
    async fn serves_tone_predictions_and_falls_back_beyond_the_window() -> anyhow::Result<()> {
        use axum::response::IntoResponse;
        use std::{fs, path::PathBuf};
        let root = PathBuf::from(std::env::var("TEST_TMPDIR")?).join("reader");
        let dir = root.join("bert");
        fs::create_dir_all(&dir)?;
        fs::write(root.join("inventory.json"), r#"["hǎo","rén","shì","tā"]"#)?;
        let mut tokens = (0..100).map(|i| format!("token{i}")).collect::<Vec<_>>();
        tokens.extend(
            ["[UNK]", "[CLS]", "[SEP]", "[MASK]", "他", "是", "好", "人"].map(str::to_owned),
        );
        fs::write(dir.join("vocab.txt"), tokens.join("\n"))?;
        fs::copy("mandarin/models/test.onnx", dir.join("reading-fp32.onnx"))?;
        let dictionary = super::dictionary()?;
        let reader = super::Forward::load(&dictionary, Some(root.clone()))?;
        for (text, mode) in [
            ("他是好人!".to_owned(), "contextual"),
            ("好".repeat(510), "contextual"),
            ("好".repeat(511), "dictionary"),
        ] {
            let response = super::convert(
                axum::extract::State(dictionary.clone()),
                axum::Extension(reader.clone()),
                text.clone(),
            )
            .await
            .into_response();
            assert_that!(response.headers()["x-conversion-mode"].to_str()?, eq(mode));
            let values: Vec<String> =
                serde_json::from_slice(&to_bytes(response.into_body(), 16384).await?)?;
            assert_that!(values.len(), eq(text.chars().count()));
            if text.ends_with('!') {
                assert_that!(values.join(" ").as_str(), eq("tā shì hǎo rén !"));
            }
        }
        fs::write(dir.join("vocab.txt"), "[UNK]")?;
        assert_that!(
            super::Forward::load(&dictionary, Some(root)).is_err(),
            eq(true)
        );
        Ok(())
    }
}
