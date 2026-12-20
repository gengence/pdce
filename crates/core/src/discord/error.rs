#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Discord rejected the token")]
    Unauthorized,
    #[error("the token contains invalid characters")]
    Token,
    #[error("Discord returned {status}: {message}")]
    Api {
        status: u16,
        code: u32,
        message: String,
    },
    #[error("still rate limited after {0} attempts")]
    Limited(u32),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("unexpected response from Discord: {0}")]
    Json(#[from] serde_json::Error),
}
