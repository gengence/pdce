#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the message or author does not match the signed-in account. Nothing was deleted for this message"
    )]
    Ownership,
    #[error("direct message discovery requires a personal account")]
    BotDms,
    #[error("operation cancelled")]
    Cancelled,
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
    #[error("Discord still asked to wait after {0} attempts")]
    Limited(u32),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("unexpected response from Discord: {0}")]
    Json(#[from] serde_json::Error),
}

impl Error {
    pub(crate) const UNKNOWN_MESSAGE: u32 = 10_008;
    pub(crate) const SYSTEM_MESSAGE: u32 = 50_021;
}
