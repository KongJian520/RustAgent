//! Embedded minimal web UI served at `/`.

use axum::response::Html;

const INDEX_HTML: &str = include_str!("../web/index.html");

pub(crate) async fn index() -> Html<&'static str> {
    Html(INDEX_HTML)
}
