pub mod archive;
pub mod discord;
mod error;
pub mod export;
pub mod fetch;
mod id;
pub mod media;
pub mod package;
pub mod purge;
pub mod scope;
pub mod sync;

pub use error::Error;
pub use id::Id;

pub const PARALLEL: usize = 8;

pub(crate) const AGENT: &str = concat!("pdce/", env!("CARGO_PKG_VERSION"));
