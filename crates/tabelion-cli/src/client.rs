//! Talking to the daemon (ADR-0011): connect to `<home>/door.sock`, starting `tabelion serve`
//! if nobody answers, and the owner request/response channel.

use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tabelion_door::ipc::{ServerHello, PROTOCOL};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;

use crate::unlock::{from_keychain, key_file, passphrase, with_passphrase};

/// How long to wait for a daemon we started.
const START_WAIT: Duration = Duration::from_secs(10);

/// Connect if a daemon is listening.
pub async fn connect(dir: &Path) -> Option<UnixStream> {
    UnixStream::connect(tabelion_door::ipc::connect_path(dir))
        .await
        .ok()
}

fn last_log_line(dir: &Path) -> Option<String> {
    let log = std::fs::read_to_string(dir.join("daemon.log")).ok()?;
    log.lines()
        .rev()
        .find(|l| {
            !l.trim().is_empty()
                && !l.starts_with("warning: using TABELION_PASSPHRASE")
                && !l.starts_with("note: ")
        })
        .map(|l| l.trim_start_matches("error: ").to_owned())
}

/// Start `tabelion serve` detached (own process group, so the MCP client stopping a door does
/// not stop the daemon), passing `pass` on its stdin if given. Its stderr goes to
/// `<home>/daemon.log`.
fn spawn(dir: &Path, pass: Option<&str>) -> Result<std::process::Child> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::process::CommandExt;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.join("daemon.log"))
        .context("cannot open daemon.log")?;
    let exe = std::env::current_exe().context("cannot find the tabelion binary")?;
    let mut c = std::process::Command::new(exe);
    c.arg("serve").arg("--dir").arg(dir);
    if pass.is_some() {
        c.arg("--passphrase-stdin").stdin(Stdio::piped());
    } else {
        c.stdin(Stdio::null());
    }
    c.stdout(Stdio::null()).stderr(log).process_group(0);
    let mut child = c.spawn().context("cannot start the Tabelion daemon")?;
    if let (Some(p), Some(mut stdin)) = (pass, child.stdin.take()) {
        stdin.write_all(p.as_bytes())?;
        stdin.write_all(b"\n")?;
    }
    Ok(child)
}

/// Connect, starting the daemon first if needed. `pass` unlocks a daemon that has no Keychain
/// item or environment passphrase to use.
pub async fn ensure(dir: &Path, pass: Option<&str>) -> Result<UnixStream> {
    if let Some(s) = connect(dir).await {
        return Ok(s);
    }
    let mut child = spawn(dir, pass)?;
    let start = Instant::now();
    while start.elapsed() < START_WAIT {
        if let Some(s) = connect(dir).await {
            return Ok(s);
        }
        // A daemon that lost the start race exits 0 and we keep waiting for the winner.
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                bail!(
                    "the Tabelion daemon did not start: {}",
                    last_log_line(dir).unwrap_or_else(|| format!("exit {status}"))
                );
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!(
        "the Tabelion daemon did not answer within {}s (see {})",
        START_WAIT.as_secs(),
        dir.join("daemon.log").display()
    )
}

/// Say hello on `stream`; returns the halves after `welcome`.
pub async fn hello(
    stream: UnixStream,
    role: Value,
) -> Result<(BufReader<OwnedReadHalf>, OwnedWriteHalf)> {
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    let line = json!({"v": PROTOCOL, "hello": role}).to_string() + "\n";
    w.write_all(line.as_bytes()).await?;
    let mut back = String::new();
    tokio::time::timeout(Duration::from_secs(10), r.read_line(&mut back))
        .await
        .context("the daemon did not answer")??;
    let sh: ServerHello =
        serde_json::from_str(&back).context("the daemon answered something unexpected")?;
    if let Some(e) = sh.error {
        bail!("the daemon refused the connection: {}", e.message);
    }
    Ok((r, w))
}

/// [`ensure`] + [`hello`], retried: a daemon that is stopping (idle timeout, `stop`) can accept
/// a connection and close it unanswered; the next attempt starts a fresh one.
pub async fn connect_as(
    dir: &Path,
    pass: Option<&str>,
    role: Value,
) -> Result<(BufReader<OwnedReadHalf>, OwnedWriteHalf)> {
    let mut last = None;
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let stream = ensure(dir, pass).await?;
        match hello(stream, role.clone()).await {
            Ok(halves) => return Ok(halves),
            Err(e) if e.to_string().contains("refused the connection") => return Err(e),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("cannot reach the daemon")))
}

/// Wait until no daemon holds the home's lock (after `shutdown`).
pub async fn wait_stopped(dir: &Path) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < START_WAIT {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join(tabelion_door::ipc::LOCK));
        match f {
            Err(_) => return Ok(()),
            Ok(f) => {
                if f.try_lock().is_ok() {
                    return Ok(());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("the daemon did not stop within {}s", START_WAIT.as_secs())
}

/// The owner channel.
pub struct Owner {
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
    next: u64,
}

impl Owner {
    /// Connect as owner, starting and unlocking the daemon if needed: Keychain or
    /// `TABELION_PASSPHRASE` let the daemon unlock itself; otherwise the passphrase is asked
    /// here (checked against the key file) and handed to the daemon's stdin.
    pub async fn open(dir: &Path) -> Result<Self> {
        // The desktop app runs the CLI for imports; it says so, so the record marks its
        // decisions `app` (ADR-0018: the channel is self-declared, never a permission).
        let role = if std::env::var("TABELION_OWNER_CLIENT").as_deref() == Ok("app") {
            json!({"role": "owner", "client": "app"})
        } else {
            json!({"role": "owner"})
        };
        if let Some(s) = connect(dir).await {
            if let Ok((r, w)) = hello(s, role.clone()).await {
                return Ok(Self { r, w, next: 1 });
            }
        }
        let kf = key_file(dir)?;
        let pass = if from_keychain(&kf)?.is_some() {
            None
        } else if std::env::var_os("TABELION_PASSPHRASE").is_some() {
            eprintln!(
                "warning: using TABELION_PASSPHRASE (fallback for Linux/CI). \
                 On macOS run `tabelion keychain add` and remove the variable."
            );
            None
        } else {
            let p = passphrase()?;
            with_passphrase(&kf, &p)?;
            Some(p)
        };
        let (r, w) = connect_as(dir, pass.as_ref().map(|p| p.as_str()), role).await?;
        Ok(Self { r, w, next: 1 })
    }

    /// Only if a daemon is already running.
    pub async fn if_running(dir: &Path) -> Result<Option<Self>> {
        match connect(dir).await {
            Some(s) => Ok(Some(Self::over(s).await?)),
            None => Ok(None),
        }
    }

    async fn over(stream: UnixStream) -> Result<Self> {
        let (r, w) = hello(stream, json!({"role": "owner"})).await?;
        Ok(Self { r, w, next: 1 })
    }

    /// One operation; the daemon's error becomes a one-line error.
    pub async fn call(&mut self, mut op: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        op["id"] = json!(id);
        self.w
            .write_all((op.to_string() + "\n").as_bytes())
            .await
            .context("lost the connection to the daemon")?;
        let mut line = String::new();
        if self.r.read_line(&mut line).await? == 0 {
            bail!("the daemon closed the connection");
        }
        let reply: Value = serde_json::from_str(&line)?;
        if reply["id"] != id {
            bail!("the daemon answered out of order");
        }
        if let Some(e) = reply.get("err") {
            return Err(anyhow!(
                "{}",
                e["message"].as_str().unwrap_or("the daemon refused")
            ));
        }
        Ok(reply.get("ok").cloned().unwrap_or(Value::Null))
    }
}

/// Ask a running daemon to make the ledger durable (before reading it from the store).
pub async fn flush_if_running(dir: &Path) -> Result<()> {
    if let Some(mut o) = Owner::if_running(dir).await? {
        o.call(json!({"op": "flush"})).await?;
    }
    Ok(())
}
