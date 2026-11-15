//! Helpers: run the `tabelion` binary in an isolated HOME and Tabelion home, and a minimal
//! MCP client that speaks newline JSON-RPC to `tabelion door` like Claude Desktop and Cursor.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

pub const PASS: &str = "correct horse battery staple";

/// An isolated user: `$HOME` and the Tabelion home live in one temp dir.
pub struct Env {
    pub tmp: tempfile::TempDir,
}

impl Env {
    pub fn new() -> Self {
        Self {
            tmp: tempfile::tempdir().expect("tmp"),
        }
    }

    pub fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    pub fn dir(&self) -> PathBuf {
        self.home().join(".tabelion")
    }

    /// The binary's folder, to put on PATH (doctor checks it).
    pub fn bin_dir() -> PathBuf {
        Path::new(env!("CARGO_BIN_EXE_tabelion"))
            .parent()
            .expect("bin dir")
            .to_path_buf()
    }

    /// `tabelion` with HOME/TABELION_HOME isolated, no Keychain, the CI passphrase fallback,
    /// the binary on PATH and colour impossible (not a TTY).
    pub fn cmd(&self) -> Command {
        std::fs::create_dir_all(self.home()).expect("home");
        let mut c = Command::new(env!("CARGO_BIN_EXE_tabelion"));
        let path = format!("{}:/usr/bin:/bin", Self::bin_dir().display());
        c.env_clear()
            .env("HOME", self.home())
            .env("TABELION_HOME", self.dir())
            .env("TABELION_PASSPHRASE", PASS)
            .env("TABELION_NO_KEYCHAIN", "1")
            .env("TABELION_NO_AUTO_LOCK", "1")
            .env("TABELION_IDLE_TIMEOUT", "3")
            // Don't wait for an owner who isn't there (ADR-0019); tests that do set it.
            .env("TABELION_APPROVAL_WAIT", "0")
            // No real /Applications/Tabelion.app may change what `--install` writes.
            .env("TABELION_APPS_DIR", self.tmp.path().join("Applications"))
            .env("PATH", path)
            .env("SHELL", "/bin/zsh")
            .stdin(Stdio::null());
        c
    }

    pub fn out(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().expect("run tabelion")
    }

    /// Run; must succeed; returns stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let o = self.out(args);
        assert!(
            o.status.success(),
            "{args:?} failed ({:?}):\nstdout: {}\nstderr: {}",
            o.status.code(),
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        let s = String::from_utf8(o.stdout).expect("utf8");
        assert!(!s.contains('\x1b'), "no colour when stdout is not a TTY");
        s
    }

    /// Run; must fail with `code`; returns stderr, checked to be one line.
    pub fn fails(&self, args: &[&str], code: i32) -> String {
        let o = self.out(args);
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(
            o.status.code(),
            Some(code),
            "{args:?}: stdout {} stderr {err}",
            String::from_utf8_lossy(&o.stdout)
        );
        let lines: Vec<&str> = err
            .lines()
            .filter(|l| !l.starts_with("warning: using TABELION_PASSPHRASE"))
            .collect();
        assert_eq!(lines.len(), 1, "one-line error for {args:?}: {err:?}");
        assert!(lines[0].starts_with("error: "), "{err}");
        assert!(!err.contains("Caused by") && !err.contains("backtrace") && !err.contains('\x1b'));
        lines[0].to_owned()
    }

    pub fn init(&self) {
        let out = self.ok(&["init"]);
        assert!(out.contains("RECOVERY CODE"));
    }

    pub fn cursor_config(&self) -> PathBuf {
        self.home().join(".cursor/mcp.json")
    }

    pub fn claude_config(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home()
                .join("Library/Application Support/Claude/claude_desktop_config.json")
        } else {
            self.home()
                .join(".config/Claude/claude_desktop_config.json")
        }
    }
}

/// `(name, key)` of the `tabelion` entry in a client config.
pub fn installed_agent(config: &Path) -> (String, String) {
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(config).expect("config")).expect("json");
    let e = &v["mcpServers"]["tabelion"];
    let args: Vec<&str> = e["args"]
        .as_array()
        .expect("args")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let i = args.iter().position(|a| *a == "--agent").expect("--agent");
    (
        args[i + 1].to_owned(),
        e["env"]["TABELION_AGENT_KEY"]
            .as_str()
            .expect("key")
            .to_owned(),
    )
}

/// Minimal MCP client over the door's stdio.
pub struct Client {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Client {
    pub fn spawn(c: Command, agent: Option<(&str, &str)>) -> Self {
        let mut me = Self::start(c, agent);
        me.initialize();
        me
    }

    /// Launch `tabelion door` without speaking yet (to race several starts).
    pub fn start(mut c: Command, agent: Option<(&str, &str)>) -> Self {
        c.arg("door");
        if let Some((name, key)) = agent {
            c.args(["--agent", name]).env("TABELION_AGENT_KEY", key);
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn door");
        let out = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            out,
            next: 1,
        }
    }

    pub fn initialize(&mut self) {
        let init = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "e2e", "version": "0"}
            }),
        );
        assert_eq!(
            init["result"]["serverInfo"]["name"], "tabelion.v1",
            "{init}"
        );
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    /// Send a tool call without waiting for the answer (pipelining).
    pub fn call_no_wait(&mut self, tool: &str, args: Value) {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                         "params": {"name": tool, "arguments": args}}));
    }

    /// Next message from the door (after pipelined sends).
    pub fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            self.out.read_line(&mut line).expect("read") > 0,
            "door closed stdout"
        );
        serde_json::from_str(&line).expect("json-rpc line")
    }

    /// Wait for the door process to exit (after the daemon went away); returns success.
    /// Reads its stdout to the end first: unread answers to a pipelined burst can fill the
    /// pipe (64 KB on Linux), and a door blocked writing never exits.
    pub fn wait_exit(mut self) -> bool {
        drop(self.child.stdin.take());
        std::io::copy(&mut self.out, &mut std::io::sink()).expect("drain stdout");
        self.child.wait().expect("wait").success()
    }

    fn send(&mut self, msg: Value) {
        let stdin = self.child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{msg}").expect("write");
        stdin.flush().expect("flush");
    }

    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(
                self.out.read_line(&mut line).expect("read") > 0,
                "door closed stdout"
            );
            let msg: Value = serde_json::from_str(&line).expect("json-rpc line");
            if msg["id"] == id {
                return msg;
            }
        }
    }

    pub fn call(&mut self, tool: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        r["result"].clone()
    }

    pub fn close(mut self) {
        drop(self.child.stdin.take());
        let status = self.child.wait().expect("wait");
        assert!(status.success(), "door exit {status}");
    }
}
