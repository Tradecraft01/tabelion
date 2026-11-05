//! Interactive review (FRICTION-LOG 2026-11-05): `tabelion review` on a terminal walks the
//! waiting proposals one by one, one key each: **a** accept, **r** reject, **l** accept with
//! other labels, **s**/space skip, **q** quit. The data is unlocked once and one owner
//! connection carries every decision, so a batch costs one Keychain read, not one per item.
//!
//! `tabelion review session` does the same off a terminal, reading keys from stdin (whitespace
//! between keys is ignored; after `l` the next line is the labels), which is how it is tested.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::json;
use tabelion_core::import::is_near_duplicate;
use tabelion_core::{Label, MemoryId, MemoryStatus};

use crate::args::{parse_labels, Args};
use crate::client::Owner;
use crate::memories::display_source;
use crate::ui::{clean, dim, green, short, yellow};
use crate::unlock::{config, open_vault, space};

/// What a key means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// `a`
    Accept,
    /// `r`
    Reject,
    /// `l`: accept with other labels.
    Relabel,
    /// `s` or space.
    Skip,
    /// `q`, Ctrl-C, Ctrl-D, Esc.
    Quit,
    /// `?` or `h`.
    Help,
    /// Anything else.
    Other,
}

/// Map one input byte to a [`Key`].
pub fn key_of(b: u8) -> Key {
    match b {
        b'a' | b'A' => Key::Accept,
        b'r' | b'R' => Key::Reject,
        b'l' | b'L' => Key::Relabel,
        b's' | b'S' | b' ' | b'n' | b'N' => Key::Skip,
        b'q' | b'Q' | 0x03 | 0x04 | 0x1b => Key::Quit,
        b'?' | b'h' | b'H' => Key::Help,
        _ => Key::Other,
    }
}

const KEYS: &str = "a accept · r reject · l accept with other labels · s skip · q quit";

/// Where keys and lines come from.
trait Input {
    /// The next key byte; `None` at end of input.
    fn key(&mut self) -> Result<Option<u8>>;
    /// A whole line (cooked mode on a terminal); `None` at end of input.
    fn line(&mut self) -> Result<Option<String>>;
}

/// A terminal in non-canonical, no-echo, no-signal mode while waiting for a key (Ctrl-C comes
/// in as a byte and quits, so the terminal is always restored).
struct Tty {
    saved: Option<rustix::termios::Termios>,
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
struct Stream<R: BufRead> {
    r: R,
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

/// One proposal as shown.
struct Item {
    id: MemoryId,
    labels: Vec<Label>,
    text: String,
    from: String,
    confidence: f32,
    dup: bool,
}

fn labels_str(l: &[Label]) -> String {
    if l.is_empty() {
        "-".into()
    } else {
        l.iter().map(Label::as_str).collect::<Vec<_>>().join(",")
    }
}

/// Counts for the closing line.
#[derive(Default)]
struct Tally {
    accepted: usize,
    relabelled: usize,
    rejected: usize,
    skipped: usize,
}

/// Whether bare `tabelion review` should be the session (stdin and stdout are a terminal).
pub fn on_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// `tabelion review [--label X] [--from SOURCE]` on a terminal, or `tabelion review session`.
pub async fn session(dir: &Path, a: &Args, max_pos: usize) -> Result<()> {
    a.only(&["label", "from"], max_pos)?;
    let label = a
        .flag("label")
        .map(|s| {
            Label::new(s.trim()).map_err(|_| crate::args::usage(format!("invalid label {s:?}")))
        })
        .transpose()?;
    // One unlock for the whole batch: read everything we will show now.
    let items: Vec<Item> = {
        let cfg = config(dir)?;
        let v = open_vault(dir).await?;
        let st = v
            .state(&space(&cfg, &v))
            .ok_or_else(|| anyhow::anyhow!("space not found"))?;
        let accepted: Vec<&str> = st
            .memories
            .values()
            .filter(|m| m.status == MemoryStatus::Accepted)
            .filter_map(|m| m.content.as_deref())
            .collect();
        crate::review::pending(st)
            .into_iter()
            .filter(|m| crate::review::matches(m, label.as_ref(), a.flag("from")))
            .map(|m| {
                let text = m.content.clone().unwrap_or_default();
                Item {
                    id: m.id,
                    labels: m.labels.clone(),
                    dup: is_near_duplicate(&text, accepted.iter().copied()),
                    from: display_source(&cfg, m),
                    confidence: m.confidence,
                    text,
                }
            })
            .collect()
    };
    if items.is_empty() {
        println!("Nothing waiting for review.");
        return Ok(());
    }
    let mut owner = Owner::open(dir).await?;
    if std::io::stdin().is_terminal() {
        run(&items, &mut owner, &mut Tty { saved: None }).await
    } else {
        let stdin = std::io::stdin();
        run(
            &items,
            &mut owner,
            &mut Stream {
                r: std::io::BufReader::new(stdin.lock()),
            },
        )
        .await
    }
}

async fn run(items: &[Item], owner: &mut Owner, input: &mut dyn Input) -> Result<()> {
    let n = items.len();
    let mut t = Tally::default();
    println!("{n} waiting for review. {}", dim(KEYS));
    let mut i = 0;
    let mut quit = false;
    while i < n && !quit {
        let it = &items[i];
        println!();
        println!(
            "[{}/{n}] {}  {}  from {}  conf {:.1}{}",
            i + 1,
            short(&it.id),
            labels_str(&it.labels),
            it.from,
            it.confidence,
            if it.dup {
                format!("  {}", yellow("dup? close to something you accepted"))
            } else {
                String::new()
            }
        );
        println!("  {}", clean(&it.text));
        print!("{} ", dim("[a/r/l/s/q]"));
        std::io::stdout().flush()?;
        let Some(b) = input.key()? else {
            println!();
            break;
        };
        let k = key_of(b);
        match k {
            Key::Accept => {
                match owner
                    .call(json!({"op": "accept", "memory_id": it.id}))
                    .await
                {
                    Ok(_) => {
                        t.accepted += 1;
                        println!("{} ({})", green("accepted"), labels_str(&it.labels));
                        if it.labels.is_empty() {
                            println!(
                                "{}",
                                yellow("  no labels: no agent will ever see it (use l to label)")
                            );
                        }
                    }
                    Err(e) => println!("{} {e:#}", yellow("not accepted:")),
                }
                i += 1;
            }
            Key::Reject => {
                match owner
                    .call(json!({"op": "reject", "memory_id": it.id}))
                    .await
                {
                    Ok(_) => {
                        t.rejected += 1;
                        println!("{}", yellow("rejected (text destroyed; imports skip it)"));
                    }
                    Err(e) => println!("{} {e:#}", yellow("not rejected:")),
                }
                i += 1;
            }
            Key::Relabel => {
                println!("l");
                print!(
                    "Labels for it (comma-separated; now {}; empty line = back): ",
                    labels_str(&it.labels)
                );
                std::io::stdout().flush()?;
                let Some(line) = input.line()? else {
                    break;
                };
                if line.is_empty() {
                    continue;
                }
                let labels = match parse_labels(&line) {
                    Ok(l) if !l.is_empty() => l,
                    Ok(_) => continue,
                    Err(e) => {
                        println!("{} {e:#}", yellow("not valid:"));
                        continue;
                    }
                };
                match owner
                    .call(json!({"op": "accept", "memory_id": it.id, "labels": labels}))
                    .await
                {
                    Ok(_) => {
                        t.relabelled += 1;
                        println!("{} ({})", green("accepted"), labels_str(&labels));
                    }
                    Err(e) => println!("{} {e:#}", yellow("not accepted:")),
                }
                i += 1;
            }
            Key::Skip => {
                t.skipped += 1;
                println!("skipped");
                i += 1;
            }
            Key::Quit => {
                println!("q");
                quit = true;
            }
            Key::Help | Key::Other => println!("{}", dim(KEYS)),
        }
    }
    let left = n - t.accepted - t.relabelled - t.rejected;
    println!();
    println!(
        "Accepted {}, relabelled {}, rejected {}, skipped {}; {left} still waiting.",
        t.accepted, t.relabelled, t.rejected, t.skipped
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_actions_and_ctrl_c_quits() {
        assert_eq!(key_of(b'a'), Key::Accept);
        assert_eq!(key_of(b'R'), Key::Reject);
        assert_eq!(key_of(b'l'), Key::Relabel);
        assert_eq!(key_of(b' '), Key::Skip);
        assert_eq!(key_of(b's'), Key::Skip);
        for q in [b'q', 0x03, 0x04, 0x1b] {
            assert_eq!(key_of(q), Key::Quit, "{q:#x}");
        }
        assert_eq!(key_of(b'?'), Key::Help);
        assert_eq!(key_of(b'x'), Key::Other);
    }

    #[test]
    fn a_stream_skips_whitespace_between_keys_and_reads_label_lines() {
        let mut s = Stream {
            r: std::io::Cursor::new(&b" a\n r l\nfood, health\n\nq"[..]),
        };
        assert_eq!(s.key().expect("k"), Some(b'a'));
        assert_eq!(s.key().expect("k"), Some(b'r'));
        assert_eq!(s.key().expect("k"), Some(b'l'));
        assert_eq!(s.line().expect("l").as_deref(), Some("food, health"));
        assert_eq!(s.key().expect("k"), Some(b'q'));
        assert_eq!(s.key().expect("k"), None);
    }
}
