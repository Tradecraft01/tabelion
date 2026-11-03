//! `tabelion door`: the MCP client's process. A line-level proxy between the client (stdio)
//! and the daemon's socket that keeps the client's MCP session across a daemon restart
//! (ADR-0012 §5):
//!
//! - it remembers the client's `initialize` request and `notifications/initialized`;
//! - it tracks requests sent to the daemon and not yet answered;
//! - when the daemon goes away, every in-flight request is answered at once: tool calls with
//!   the refusal `{"error":"unavailable","reason":"daemon_restarted"}`, anything else with a
//!   JSON-RPC error;
//! - it reconnects (eagerly if calls failed, so the new daemon can record them; otherwise on
//!   the client's next message), replays `initialize` (swallowing the answer) and
//!   `initialized`, and passes the failed calls' tools in `hello.resumed`;
//! - the client's next call goes to the new daemon.
//!
//! Never reads a passphrase: stdin is the MCP channel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines, Stdout};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::client;

/// Refusal body for calls lost with the daemon.
pub const RESTARTED: &str = "daemon_restarted";
const REINIT: &str = "tabelion-proxy-reinit-";

struct Conn {
    lines: Lines<BufReader<OwnedReadHalf>>,
    w: OwnedWriteHalf,
}

struct Proxy {
    dir: PathBuf,
    agent: Option<String>,
    key: Option<String>,
    init: Option<Value>,
    initialized: bool,
    /// id (JSON text) → (id, tool or method).
    inflight: HashMap<String, (Value, String)>,
    /// Tools of calls failed while no daemon was up; reported on the next hello.
    failed: Vec<String>,
    reinits: u64,
    out: Stdout,
}

fn id_key(id: &Value) -> String {
    id.to_string()
}

impl Proxy {
    async fn emit(&mut self, v: &Value) -> Result<()> {
        self.out
            .write_all((v.to_string() + "\n").as_bytes())
            .await?;
        self.out.flush().await?;
        Ok(())
    }

    async fn emit_raw(&mut self, line: &str) -> Result<()> {
        self.out.write_all(line.as_bytes()).await?;
        self.out.write_all(b"\n").await?;
        self.out.flush().await?;
        Ok(())
    }

    /// Answer a request the daemon will never answer.
    async fn fail(&mut self, id: Value, what: &str) -> Result<()> {
        let body = json!({"error": "unavailable", "reason": RESTARTED});
        let msg = if what.starts_with("tool:") {
            json!({"jsonrpc": "2.0", "id": id, "result": {
                "content": [{"type": "text", "text": body.to_string()}],
                "structuredContent": body,
                "isError": true
            }})
        } else {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": RESTARTED}})
        };
        self.emit(&msg).await
    }

    /// Connect (starting a daemon if needed), report failed calls, replay the handshake.
    async fn connect(&mut self) -> Result<Conn> {
        let resumed: Vec<String> = self
            .failed
            .iter()
            .map(|t| t.trim_start_matches("tool:").to_owned())
            .collect();
        let (r, w) = client::connect_as(
            &self.dir,
            None,
            json!({"role": "door", "agent": self.agent, "key": self.key, "resumed": resumed}),
        )
        .await?;
        self.failed.clear();
        let mut c = Conn {
            lines: r.lines(),
            w,
        };
        if let Some(init) = self.init.clone() {
            self.reinits += 1;
            let rid = format!("{REINIT}{}", self.reinits);
            let mut replay = init;
            replay["id"] = json!(rid);
            c.w.write_all((replay.to_string() + "\n").as_bytes())
                .await?;
            // Swallow the new daemon's answer to the replayed initialize.
            loop {
                let line = tokio::time::timeout(Duration::from_secs(10), c.lines.next_line())
                    .await
                    .context("the new daemon did not answer initialize")??
                    .context("the new daemon closed during initialize")?;
                let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                if v["id"] == json!(rid) {
                    break;
                }
            }
            if self.initialized {
                let n = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
                c.w.write_all((n.to_string() + "\n").as_bytes()).await?;
            }
        }
        Ok(c)
    }

    /// The daemon is gone: answer everything in flight; reconnect now if anything failed.
    async fn lost(&mut self) -> Result<Option<Conn>> {
        let lost: Vec<(Value, String)> = self.inflight.drain().map(|(_, v)| v).collect();
        for (id, what) in lost {
            self.fail(id, &what).await?;
            self.failed.push(what);
        }
        if self.failed.is_empty() {
            return Ok(None);
        }
        Ok(self.connect().await.ok())
    }

    /// A message from the client: track it, make sure we're connected, forward it.
    async fn on_client(&mut self, conn: &mut Option<Conn>, line: String) -> Result<()> {
        let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        let method = v["method"].as_str().unwrap_or_default().to_owned();
        if method == "initialize" {
            self.init = Some(v.clone());
        }
        if method == "notifications/initialized" {
            self.initialized = true;
        }
        let request = v.get("id").filter(|_| !method.is_empty()).cloned();
        let what = if method == "tools/call" {
            format!("tool:{}", v["params"]["name"].as_str().unwrap_or("unknown"))
        } else {
            method.clone()
        };
        if conn.is_none() {
            match self.connect().await {
                Ok(c) => *conn = Some(c),
                Err(e) => {
                    tracing::warn!(error = %e, "daemon unavailable");
                    if let Some(id) = request {
                        self.fail(id, &what).await?;
                        self.failed.push(what);
                    }
                    return Ok(());
                }
            }
        }
        if let Some(id) = &request {
            self.inflight.insert(id_key(id), (id.clone(), what));
        }
        let sent = match conn.as_mut() {
            Some(c) => c.w.write_all((line + "\n").as_bytes()).await.is_ok(),
            None => false,
        };
        if !sent {
            *conn = self.lost().await?;
        }
        Ok(())
    }

    /// A message from the daemon: settle in-flight requests, forward it.
    async fn on_daemon(&mut self, line: String) -> Result<()> {
        let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        if let Some(id) = v.get("id") {
            if v.get("method").is_none() {
                self.inflight.remove(&id_key(id));
            }
        }
        self.emit_raw(&line).await
    }
}

async fn next_line(conn: &mut Option<Conn>) -> std::io::Result<Option<String>> {
    match conn {
        Some(c) => c.lines.next_line().await,
        None => std::future::pending().await,
    }
}

/// Run the proxy until the client closes stdin.
pub async fn run(dir: &Path, agent: Option<String>, key: Option<String>) -> Result<()> {
    let mut p = Proxy {
        dir: dir.to_path_buf(),
        agent,
        key,
        init: None,
        initialized: false,
        inflight: HashMap::new(),
        failed: Vec::new(),
        reinits: 0,
        out: tokio::io::stdout(),
    };
    // Connect up front so a daemon that cannot start is reported before the client talks.
    let mut conn = Some(p.connect().await?);
    let mut stdin = BufReader::new(tokio::io::stdin()).lines();
    loop {
        tokio::select! {
            line = stdin.next_line() => match line? {
                Some(l) => p.on_client(&mut conn, l).await?,
                None => break,
            },
            line = next_line(&mut conn) => match line {
                Ok(Some(l)) => p.on_daemon(l).await?,
                Ok(None) | Err(_) => conn = p.lost().await?,
            },
        }
    }
    // The client is done: let the daemon finish its answers.
    if let Some(mut c) = conn {
        let _ = c.w.shutdown().await;
        while let Ok(Ok(Some(l))) =
            tokio::time::timeout(Duration::from_secs(10), c.lines.next_line()).await
        {
            p.on_daemon(l).await?;
        }
    }
    Ok(())
}
