use crate::{archive, discord};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Discord(#[from] discord::Error),
    #[error(transparent)]
    Archive(#[from] archive::Error),
}
