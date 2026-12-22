use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::CACHE_CONTROL;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::{Json, Router};
use tokio::net::TcpListener;

use mandarin::Dictionary;

async fn convert(State(dictionary): State<Arc<Dictionary>>, input: String) -> impl IntoResponse {
    let response = Json(dictionary.convert(&input)).into_response();
    ([(CACHE_CONTROL, "no-store")], response)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let dictionary = Dictionary::new(
        include_str!("data/cedict.txt"),
        include_str!("data/dict.txt"),
    );
    let app = Router::new()
        .route(
            "/",
            get(async || Html(include_str!("index.html"))).post(convert),
        )
        .route("/jieba", get(async || include_str!("data/LICENSE")))
        .layer(DefaultBodyLimit::max(65536))
        .with_state(Arc::new(dictionary));
    let listener = TcpListener::bind("127.0.0.1:3000").await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::extract::State;
    use axum::response::IntoResponse;
    use googletest::prelude::{assert_that, eq};

    use super::{Dictionary, convert};

    #[tokio::test]
    async fn serves_aligned_readings_without_caching() -> anyhow::Result<()> {
        let dictionary = Dictionary::new(
            include_str!("data/cedict.txt"),
            include_str!("data/dict.txt"),
        );
        let response = convert(State(dictionary.into()), "睡觉 觉得".into())
            .await
            .into_response();
        assert_that!(
            response.headers()["cache-control"].to_str()?,
            eq("no-store")
        );
        let body = axum::body::to_bytes(response.into_body(), 1024).await?;
        assert_that!(
            std::str::from_utf8(&body)?,
            eq(r#"["shuì","jiào"," ","jué","de"]"#)
        );
        Ok(())
    }
}
