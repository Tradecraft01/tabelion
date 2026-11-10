//! Keys for the one-key prompts (review session, import attribution): a terminal in raw mode,
//! or a stream (stdin piped; tests). Ctrl-C arrives as a byte, so the terminal is always
//! restored.

use std::io::{BufRead, IsTerminal, Read};

use anyhow::Result;

/// Where keys and lines come from.
pub trait Input {
    /// The next key byte; `None` at end of input.
    fn key(&mut self) -> Result<Option<u8>>;
    /// A whole line (cooked mode on a terminal); `None` at end of input.
    fn line(&mut self) -> Result<Option<String>>;
}

/// A terminal in non-canonical, no-echo, no-signal mode while waiting for a key (Ctrl-C comes
/// in as a byte and quits, so the terminal is always restored).
pub struct Tty {
    /// Saved terminal mode while raw.
    pub saved: Option<rustix::termios::Termios>,
}

impl Tty {
    fn raw(&mut self) -> Result<()> {
        use rustix::termios::{
            tcgetattr, tcsetattr, LocalModes, OptionalActions, SpecialCodeIndex,
        };
        if self.saved.is_some() {
            return Ok(());
        }
        let fd = rustix::stdio::stdin();
        let saved = tcgetattr(fd)?;
        let mut t = saved.clone();
        t.local_modes
            .remove(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG);
        t.special_codes[SpecialCodeIndex::VMIN] = 1;
        t.special_codes[SpecialCodeIndex::VTIME] = 0;
        tcsetattr(fd, OptionalActions::Now, &t)?;
        self.saved = Some(saved);
        Ok(())
    }

    fn cooked(&mut self) {
        if let Some(t) = self.saved.take() {
            let _ = rustix::termios::tcsetattr(
                rustix::stdio::stdin(),
                rustix::termios::OptionalActions::Now,
                &t,
            );
        }
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        self.cooked();
    }
}

impl Input for Tty {
    fn key(&mut self) -> Result<Option<u8>> {
        self.raw()?;
        let mut b = [0u8; 1];
        let n = std::io::stdin().lock().read(&mut b)?;
        Ok((n == 1).then_some(b[0]))
    }

    fn line(&mut self) -> Result<Option<String>> {
        self.cooked();
        let mut s = String::new();
        let n = std::io::stdin().lock().read_line(&mut s)?;
        Ok((n > 0).then(|| s.trim().to_owned()))
    }
}

/// Keys from a stream (tests, scripts): whitespace between keys is ignored.
pub struct Stream<R: BufRead> {
    /// The stream.
    pub r: R,
}

impl<R: BufRead> Input for Stream<R> {
    fn key(&mut self) -> Result<Option<u8>> {
        loop {
            let mut b = [0u8; 1];
            if self.r.read(&mut b)? == 0 {
                return Ok(None);
            }
            if !b[0].is_ascii_whitespace() {
                return Ok(Some(b[0]));
            }
        }
    }

    fn line(&mut self) -> Result<Option<String>> {
        let mut s = String::new();
        // The rest of the current line, if the key was not the last thing on it.
        loop {
            s.clear();
            if self.r.read_line(&mut s)? == 0 {
                return Ok(None);
            }
            if !s.trim().is_empty() {
                return Ok(Some(s.trim().to_owned()));
            }
        }
    }
}

/// Keys from the terminal when stdin is one, else from stdin as a stream.
pub fn stdin_input() -> Box<dyn Input> {
    if std::io::stdin().is_terminal() {
        Box::new(Tty { saved: None })
    } else {
        Box::new(Stream {
            r: std::io::BufReader::new(std::io::stdin()),
        })
    }
}

/// Ask a yes/no confirmation with one key (`y` = yes).
pub fn confirm(input: &mut dyn Input) -> Result<bool> {
    Ok(matches!(input.key()?, Some(b'y' | b'Y')))
}
