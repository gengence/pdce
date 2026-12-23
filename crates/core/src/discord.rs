mod client;
mod error;
mod limit;
mod model;
pub(crate) mod permission;

pub(crate) use client::BATCH;
pub use client::{Client, Token};
pub use error::Error;
pub use model::{
    Attachment, Author, Channel, Guild, Member, Message, Overwrite, Record, Role, User,
};
