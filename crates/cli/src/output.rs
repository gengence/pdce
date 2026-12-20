use std::{
    fmt,
    io::{self, BufWriter, IsTerminal, Write},
    path::Path,
};

use anyhow::{Context, Result};
use pdce_core::export;

pub fn stdout() -> BufWriter<io::StdoutLock<'static>> {
    BufWriter::new(io::stdout().lock())
}

pub type Target = (Box<dyn Write>, Pending);

pub struct Pending(Option<export::Pending>);

impl Pending {
    pub fn stdout() -> Target {
        (Box::new(stdout()), Self(None))
    }

    pub fn file(path: &Path) -> Result<Target> {
        let (file, pending) = export::Pending::create(path)
            .with_context(|| format!("cannot create {}", path.display()))?;
        Ok((Box::new(BufWriter::new(file)), Self(Some(pending))))
    }

    pub fn commit(self) -> Result<()> {
        if let Some(pending) = self.0 {
            pending.commit()?;
        }
        Ok(())
    }
}

pub struct Meter {
    live: bool,
}

impl Meter {
    pub fn new() -> Self {
        Self {
            live: io::stderr().is_terminal(),
        }
    }

    pub fn show(&self, text: fmt::Arguments<'_>) {
        if self.live {
            eprint!("\r\x1b[2K{text}");
        }
    }

    pub fn clear(&self) {
        if self.live {
            eprint!("\r\x1b[2K");
        }
    }
}

pub fn tally(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        count => format!("{count} {noun}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tallies() {
        assert_eq!(tally(0, "channel"), "0 channels");
        assert_eq!(tally(1, "channel"), "1 channel");
        assert_eq!(tally(2, "message"), "2 messages");
    }
}
