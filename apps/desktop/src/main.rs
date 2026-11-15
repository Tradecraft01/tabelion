//! Tabelion's menu-bar app (SPEC-07): the Tauri shell around `tabelion_desktop`.
//!
//! A status-bar icon (no Dock icon) with a badge for waiting requests; the approval prompt
//! window, which opens on its own when an agent asks; a main window with Requests, Record,
//! Context, Agents and Settings. Every command here is a thin call into the library, which is
//! tested headless against a real daemon. No chat, no dashboards.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used)]
// Release builds on Windows would otherwise open a console; harmless elsewhere.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tabelion_desktop::home::{self, Settings};
use tabelion_desktop::link::{ensure_daemon, owner_call, Link, LinkEvent};
use tabelion_desktop::session::{Session, Via};
use tabelion_desktop::{idle, login, now_ms, views, Error};
use tabelion_door::daemon::LOCKED;
use tabelion_door::ipc::RequestMsg;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent, Wry};

/// Everything the shell keeps.
struct Core {
    home: PathBuf,
    /// `None` until Tabelion is set up (`tabelion init`).
    session: tokio::sync::Mutex<Option<Session>>,
    setup_error: Mutex<Option<String>>,
    link: OnceLock<Link>,
    pending: Mutex<Vec<RequestMsg>>,
    daemon_up: AtomicBool,
    daemon_locked: AtomicBool,
    settings: Mutex<Settings>,
    last_activity: Mutex<Instant>,
    menu_requests: OnceLock<MenuItem<Wry>>,
    menu_lock: OnceLock<MenuItem<Wry>>,
    /// When this app started (Unix ms) and whether our LaunchAgent started it (at login).
    started_ms: i64,
    by_login_agent: bool,
    /// "Come forward" from a second launch (SIGUSR1), taken by the setup task.
    forward: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<()>>>,
}

type Res<T> = Result<T, String>;

fn m<T>(x: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    x.lock().unwrap_or_else(|p| p.into_inner())
}

fn msg(e: Error) -> String {
    e.to_string()
}

impl Core {
    fn touch(&self) {
        *m(&self.last_activity) = Instant::now();
    }

    fn link(&self) -> Result<&Link, Error> {
        self.link
            .get()
            .ok_or_else(|| Error::Daemon("still starting".into()))
    }

    async fn unlocked(&self) -> bool {
        self.session
            .lock()
            .await
            .as_ref()
            .is_some_and(Session::is_open)
    }
}

/// Tray title (badge), tooltip and menu labels from the current state.
fn refresh_tray(app: &AppHandle) {
    let core = app.state::<Core>();
    let n = m(&core.pending).len();
    let locked = core.daemon_locked.load(Ordering::SeqCst);
    if let Some(tray) = app.tray_by_id("tabelion") {
        let _ = tray.set_title((n > 0).then(|| n.to_string()));
        let tip = if locked {
            "Tabelion — locked".to_owned()
        } else if n > 0 {
            format!("Tabelion — {n} waiting for you")
        } else {
            "Tabelion".to_owned()
        };
        let _ = tray.set_tooltip(Some(tip));
    }
    if let Some(i) = core.menu_requests.get() {
        let _ = i.set_text(if n > 0 {
            format!("Requests ({n})")
        } else {
            "Requests".into()
        });
    }
    if let Some(i) = core.menu_lock.get() {
        let _ = i.set_text(if locked { "Unlock…" } else { "Lock" });
    }
}

fn emit_state(app: &AppHandle) {
    refresh_tray(app);
    let _ = app.emit("state", ());
}

fn show_prompt(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("prompt") {
        let _ = w.emit("requests", ());
        if !w.is_visible().unwrap_or(false) {
            let _ = w.center();
        }
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn hide_prompt_if_done(app: &AppHandle) {
    let core = app.state::<Core>();
    if m(&core.pending).is_empty() {
        if let Some(w) = app.get_webview_window("prompt") {
            let _ = w.hide();
        }
    }
}

fn open_main(app: &AppHandle, section: &str) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.emit("navigate", section);
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// Lock everything: the daemon refuses every agent call (recorded), the app forgets its key.
/// Fails closed: with no daemon running, the marker makes the next daemon start locked.
async fn lock_all(app: &AppHandle) -> Result<(), Error> {
    let core = app.state::<Core>();
    if let Some(s) = core.session.lock().await.as_mut() {
        s.close();
    }
    let r = match core.link() {
        Ok(l) if l.is_up() => l.call(json!({"op": "lock"})).await.map(|_| ()),
        _ => owner_call(&core.home, json!({"op": "lock"}))
            .await
            .map(|_| ()),
    };
    if r.is_err() {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(core.home.join(LOCKED))?;
    }
    core.daemon_locked.store(true, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window("prompt") {
        let _ = w.hide();
    }
    tracing::info!("locked");
    emit_state(app);
    Ok(())
}

async fn on_link_event(app: &AppHandle, ev: LinkEvent) {
    let core = app.state::<Core>();
    match ev {
        LinkEvent::Up { locked, pending } => {
            core.daemon_up.store(true, Ordering::SeqCst);
            core.daemon_locked.store(locked, Ordering::SeqCst);
            let any = !pending.is_empty();
            *m(&core.pending) = pending;
            emit_state(app);
            if any && !locked {
                show_prompt(app);
            }
        }
        LinkEvent::Down => {
            core.daemon_up.store(false, Ordering::SeqCst);
            emit_state(app);
        }
        LinkEvent::Request(r) => {
            {
                let mut p = m(&core.pending);
                if !p.iter().any(|x| x.request_id == r.request_id) {
                    p.push(r);
                }
            }
            emit_state(app);
            show_prompt(app);
        }
        LinkEvent::Decided { request_id, .. } => {
            m(&core.pending).retain(|x| x.request_id != request_id);
            emit_state(app);
            if let Some(w) = app.get_webview_window("prompt") {
                let _ = w.emit("requests", ());
            }
            hide_prompt_if_done(app);
        }
        LinkEvent::Lock(locked) => {
            core.daemon_locked.store(locked, Ordering::SeqCst);
            if locked {
                if let Some(s) = core.session.lock().await.as_mut() {
                    s.close();
                }
                if let Some(w) = app.get_webview_window("prompt") {
                    let _ = w.hide();
                }
            }
            emit_state(app);
        }
    }
}

/// Auto-lock: after the idle time (keyboard/mouse; or time since the app was last used where
/// the OS doesn't say), on sleep and on screen lock (each configurable).
async fn watch_idle(app: AppHandle) {
    let mut sleep = idle::SleepWatch::default();
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut n: u64 = 0;
    loop {
        tick.tick().await;
        n += 1;
        let core = app.state::<Core>();
        let slept = sleep.tick();
        if core.daemon_locked.load(Ordering::SeqCst) || !core.unlocked().await {
            continue;
        }
        let s = m(&core.settings).clone();
        if slept && s.lock_on_sleep {
            tracing::info!("slept: locking");
            let _ = lock_all(&app).await;
            continue;
        }
        if s.lock_on_screen_lock && idle::screen_locked() == Some(true) {
            tracing::info!("screen locked: locking");
            let _ = lock_all(&app).await;
            continue;
        }
        if s.auto_lock_minutes == 0 || !n.is_multiple_of(6) {
            continue;
        }
        let idle =
            idle::user_idle_secs().unwrap_or_else(|| m(&core.last_activity).elapsed().as_secs());
        if idle >= u64::from(s.auto_lock_minutes) * 60 {
            tracing::info!(idle_secs = idle, "idle: locking");
            let _ = lock_all(&app).await;
        }
    }
}

/// Unlock the app (Keychain, environment or passphrase), start the daemon if needed and
/// unlock it.
async fn unlock_all(app: &AppHandle, passphrase: Option<String>) -> Result<(), Error> {
    let core = app.state::<Core>();
    let mut guard = core.session.lock().await;
    let s = guard
        .as_mut()
        .ok_or_else(|| Error::Setup(m(&core.setup_error).clone().unwrap_or_default()))?;
    match passphrase.as_deref() {
        Some(p) => s.with_passphrase(p)?,
        None => {
            // Optional (off by default): the Mac password or Touch ID before the Keychain.
            if home::Settings::load(&core.home).require_device_auth
                && !tabelion_desktop::device_auth::confirm("unlock Tabelion").await
            {
                return Err(Error::Unlock(
                    "Unlock was not confirmed. Try again, or enter your passphrase.".into(),
                ));
            }
            if !(s.try_keychain()? || s.try_environment()?) {
                return Err(Error::Unlock(
                    "Enter your passphrase to unlock Tabelion.".into(),
                ));
            }
        }
    }
    // The daemon unlocks itself from the Keychain or the environment; otherwise hand it the
    // passphrase the owner just typed (on its stdin, never argv or disk).
    let cli = home::find_cli().ok_or_else(|| {
        Error::Setup("The `tabelion` command isn't installed; see QUICKSTART.".into())
    })?;
    let hand = (s.via() == Some(Via::Passphrase))
        .then_some(passphrase.as_deref())
        .flatten();
    drop(guard);
    ensure_daemon(&core.home, &cli, hand).await?;
    owner_call(&core.home, json!({"op": "unlock"})).await?;
    core.daemon_locked.store(false, Ordering::SeqCst);
    core.touch();
    tracing::info!("unlocked");
    emit_state(app);
    Ok(())
}

// ---- commands ----

#[tauri::command]
async fn app_state(core: State<'_, Core>) -> Res<Value> {
    let g = core.session.lock().await;
    Ok(json!({
        "setup": g.is_some(),
        "setup_error": *m(&core.setup_error),
        "keychain_available": tabelion_desktop::session::keychain_enabled(),
        "unlocked": g.as_ref().is_some_and(Session::is_open),
        "via": g.as_ref().and_then(Session::via),
        "has_passphrase": g.as_ref().is_some_and(Session::has_passphrase),
        "locked": core.daemon_locked.load(Ordering::SeqCst),
        "daemon_up": core.daemon_up.load(Ordering::SeqCst),
        "pending": m(&core.pending).len(),
    }))
}

#[tauri::command]
async fn unlock(app: AppHandle, passphrase: Option<String>) -> Res<()> {
    unlock_all(&app, passphrase.filter(|p| !p.is_empty()))
        .await
        .map_err(msg)
}

#[tauri::command]
async fn lock(app: AppHandle) -> Res<()> {
    lock_all(&app).await.map_err(msg)
}

#[tauri::command]
async fn pending(core: State<'_, Core>) -> Res<Vec<RequestMsg>> {
    Ok(m(&core.pending).clone())
}

/// Answer a request. Allowing needs the app unlocked; denying never does.
#[tauri::command]
async fn decide(app: AppHandle, request_id: String, decision: Value) -> Res<Value> {
    let core = app.state::<Core>();
    core.touch();
    let rid: uuid::Uuid = request_id
        .parse()
        .map_err(|_| "bad request id".to_owned())?;
    if decision != json!("deny") && !core.unlocked().await {
        return Err("Unlock Tabelion to allow this.".into());
    }
    let r = core
        .link()
        .map_err(msg)?
        .call(json!({"op": "decide", "request_id": rid, "decision": decision}))
        .await
        .map_err(msg)?;
    m(&core.pending).retain(|x| x.request_id != rid);
    emit_state(&app);
    hide_prompt_if_done(&app);
    Ok(r)
}

#[tauri::command]
async fn hide_prompt(app: AppHandle) -> Res<()> {
    if let Some(w) = app.get_webview_window("prompt") {
        let _ = w.hide();
    }
    Ok(())
}

#[tauri::command]
async fn show_main(app: AppHandle, section: String) -> Res<()> {
    open_main(&app, &section);
    Ok(())
}

#[tauri::command]
async fn show_requests(app: AppHandle) -> Res<()> {
    show_prompt(&app);
    Ok(())
}

async fn reader(core: &Core) -> Result<tabelion_core::Vault<tabelion_core::SqliteStore>, Error> {
    core.touch();
    let g = core.session.lock().await;
    g.as_ref().ok_or(Error::Locked)?.reader().await
}

#[tauri::command]
async fn decided(core: State<'_, Core>) -> Res<Vec<views::DecidedView>> {
    let (entries, _) = chain(&core).await.map_err(msg)?;
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    views::decided(&v, &cfg, &entries, 50).await.map_err(msg)
}

async fn chain(
    core: &Core,
) -> Result<
    (
        Vec<tabelion_ledger::LedgerEntry>,
        tabelion_ledger::PublicKey,
    ),
    Error,
> {
    // Make every entry so far durable first, as the CLI's ledger reads do.
    let _ = owner_call(&core.home, json!({"op": "flush"})).await;
    let v = reader(core).await?;
    let cfg = home::door_config(&core.home)?;
    let pk = tabelion_ledger::Signer::public_key(v.signer());
    let c = tabelion_door::load_chain(v.store(), &views::space(&cfg, &v), &[pk]).await?;
    Ok((c.map(|c| c.entries().to_vec()).unwrap_or_default(), pk))
}

#[tauri::command]
async fn record(core: State<'_, Core>, offset_min: i32) -> Res<views::RecordView> {
    let (entries, _) = chain(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    Ok(views::record(&entries, &cfg, now_ms(), offset_min))
}

#[tauri::command]
async fn record_entries(
    core: State<'_, Core>,
    actor_key: String,
    day: String,
    offset_min: i32,
) -> Res<Vec<views::EntryView>> {
    let (entries, _) = chain(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    let v = reader(&core).await.map_err(msg)?;
    let st = v.state(&views::space(&cfg, &v));
    Ok(views::entries(
        &entries, &cfg, st, &actor_key, &day, offset_min,
    ))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[tauri::command]
async fn ledger_verify(core: State<'_, Core>) -> Res<Value> {
    let (entries, pk) = chain(&core).await.map_err(msg)?;
    let r = tabelion_ledger::verify(&entries, &[pk]);
    Ok(json!({
        "ok": r.ok,
        "entries": entries.len(),
        "first_bad_seq": r.first_bad_seq,
        "reason": r.reason,
        "head": r.head.map(|h| hex(&h)),
        "public_key": hex(&pk),
    }))
}

async fn pick(app: &AppHandle, save: Option<&str>, folder: bool) -> Option<PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let d = app.dialog().file();
    if folder {
        d.pick_folder(move |p| {
            let _ = tx.send(p);
        });
    } else if let Some(name) = save {
        d.set_file_name(name).save_file(move |p| {
            let _ = tx.send(p);
        });
    } else {
        d.pick_file(move |p| {
            let _ = tx.send(p);
        });
    }
    rx.await.ok().flatten().and_then(|p| p.into_path().ok())
}

#[tauri::command]
async fn ledger_export(app: AppHandle) -> Res<Option<String>> {
    let core = app.state::<Core>();
    let (entries, pk) = chain(&core).await.map_err(msg)?;
    let Some(path) = pick(&app, Some("tabelion-record.jsonl"), false).await else {
        return Ok(None);
    };
    std::fs::write(&path, tabelion_ledger::to_jsonl(&entries)).map_err(|e| e.to_string())?;
    let mut pubkey = path.clone().into_os_string();
    pubkey.push(".pubkey");
    std::fs::write(&pubkey, hex(&pk) + "\n").map_err(|e| e.to_string())?;
    Ok(Some(path.display().to_string()))
}

#[tauri::command]
async fn context(core: State<'_, Core>, label: Option<String>) -> Res<views::ContextView> {
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    views::context(&v, &cfg, label.as_deref(), now_ms()).map_err(msg)
}

#[tauri::command]
async fn memory(core: State<'_, Core>, id: String) -> Res<Option<views::MemoryView>> {
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    views::memory(&v, &cfg, &id, now_ms()).map_err(msg)
}

/// Owner writes go to the daemon; the app must be unlocked to make them.
async fn owner(core: &Core, op: Value) -> Res<Value> {
    if !core.unlocked().await {
        return Err(Error::Locked.to_string());
    }
    core.touch();
    owner_call(&core.home, op).await.map_err(msg)
}

#[tauri::command]
async fn forget(core: State<'_, Core>, id: String) -> Res<Value> {
    owner(&core, json!({"op": "forget", "memory_id": id})).await
}

#[tauri::command]
async fn relabel(core: State<'_, Core>, id: String, labels: Vec<String>) -> Res<Value> {
    owner(
        &core,
        json!({"op": "relabel", "memory_id": id, "labels": labels}),
    )
    .await
}

#[tauri::command]
async fn accept(core: State<'_, Core>, id: String, labels: Option<Vec<String>>) -> Res<Value> {
    owner(
        &core,
        json!({"op": "accept", "memory_id": id, "labels": labels}),
    )
    .await
}

#[tauri::command]
async fn reject(core: State<'_, Core>, id: String) -> Res<Value> {
    owner(&core, json!({"op": "reject", "memory_id": id})).await
}

#[tauri::command]
async fn revoke(core: State<'_, Core>, grant_id: String) -> Res<Value> {
    owner(&core, json!({"op": "revoke", "grant_id": grant_id})).await
}

#[tauri::command]
async fn set_redaction(
    core: State<'_, Core>,
    flagged: Vec<String>,
    shown_in: Option<Vec<String>>,
) -> Res<Value> {
    let flagged: Vec<String> = flagged
        .into_iter()
        .map(|f| f.trim().to_owned())
        .filter(|f| !f.is_empty())
        .collect();
    let mut op = json!({"op": "set_redaction", "flagged": flagged});
    if let Some(shown) = shown_in {
        op["shown_in"] = json!(shown);
    }
    owner(&core, op).await
}

#[tauri::command]
async fn agents(core: State<'_, Core>) -> Res<Vec<views::AgentView>> {
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    views::agents(&v, &cfg, now_ms()).await.map_err(msg)
}

/// Run the CLI for what it already does well (import, install into a client). Output is the
/// CLI's own (no colour off a TTY); keys are never printed when installing.
async fn cli(core: &Core, args: &[&str]) -> Res<String> {
    if !core.unlocked().await {
        return Err(Error::Locked.to_string());
    }
    core.touch();
    run_cli(core, args, None).await
}

/// Run the CLI on this home (no unlock needed: first run, uninstall). `stdin`: a line to hand
/// it (the new passphrase), never argv or disk.
async fn run_cli(core: &Core, args: &[&str], stdin: Option<&str>) -> Res<String> {
    use tokio::io::AsyncWriteExt as _;
    let bin = home::find_cli().ok_or("The `tabelion` command isn't installed.")?;
    let mut child = tokio::process::Command::new(bin)
        .args(args)
        .arg("--dir")
        .arg(&core.home)
        // The record marks owner decisions made through the CLI it runs as the app's.
        .env("TABELION_OWNER_CLIENT", "app")
        // Client configs launch this app's own CLI, never a cargo one (owner's Mac, 2026-11-15).
        .envs(home::bundled_cli().map(|b| ("TABELION_DOOR_BIN", b)))
        .stdin(if stdin.is_some() {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let (Some(line), Some(mut w)) = (stdin, child.stdin.take()) {
        let mut buf = zeroize::Zeroizing::new(line.as_bytes().to_vec());
        buf.push(b'\n');
        w.write_all(&buf).await.map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .trim_start_matches("error: ")
            .to_owned())
    }
}

fn client_arg(client: &str) -> Res<&'static str> {
    match client {
        "claude-desktop" => Ok("claude-desktop"),
        "cursor" => Ok("cursor"),
        "claude-code" => Ok("claude-code"),
        _ => Err("unknown client".into()),
    }
}

// ---- first run and uninstall (SPEC-09 §8, §8b) ----

/// First run: create the home (a passphrase, or the Keychain only), then unlock it and start
/// the daemon. Returns the recovery code to show once.
#[tauri::command]
async fn setup_home(app: AppHandle, passphrase: Option<String>) -> Res<Value> {
    let core = app.state::<Core>();
    if core.session.lock().await.is_some() {
        return Err("Tabelion is already set up.".into());
    }
    let pass = passphrase.filter(|p| !p.is_empty());
    if pass.as_ref().is_some_and(|p| p.chars().count() < 8) {
        return Err("The passphrase needs at least 8 characters.".into());
    }
    let out = match &pass {
        Some(p) => run_cli(&core, &["init", "--json"], Some(p)).await?,
        None => run_cli(&core, &["init", "--json", "--keychain-only"], None).await?,
    };
    let j: Value = serde_json::from_str(out.lines().last().unwrap_or_default())
        .map_err(|_| "Setup did not finish.".to_owned())?;
    let s = Session::new(&core.home).map_err(msg)?;
    *core.session.lock().await = Some(s);
    *m(&core.setup_error) = None;
    unlock_all(&app, pass).await.map_err(msg)?;
    Ok(json!({"recovery_code": j["recovery_code"], "keychain": j["keychain"]}))
}

/// "What should agents call you?" (SPEC-09 §8b.1): the owner's stored names.
#[tauri::command]
async fn set_owner_names(core: State<'_, Core>, names: Vec<String>) -> Res<Value> {
    owner(&core, json!({"op": "owner_names_set", "names": names})).await
}

/// The clients on this Mac and whether each is connected.
#[tauri::command]
async fn clients() -> Res<Vec<tabelion_desktop::onboarding::ClientView>> {
    Ok(tabelion_desktop::onboarding::clients(
        &tabelion_desktop::onboarding::user_home(),
    ))
}

/// Write the "ask Tabelion first" rule into Claude Code's rules file (with the owner's click).
#[tauri::command]
async fn write_rule(core: State<'_, Core>, client: String) -> Res<String> {
    let c = client_arg(&client)?;
    cli(&core, &["rule", "add", c]).await
}

/// Clean uninstall (SPEC-09 §8b.3): the login item, every client's config entry and any rule
/// Tabelion wrote, the CLI link; with `destroy` and the typed word "destroy", the data folder
/// and its Keychain key too. Returns what was done, one line each.
#[tauri::command]
async fn uninstall_everything(app: AppHandle, destroy: bool, confirm: String) -> Res<Vec<String>> {
    use tabelion_desktop::onboarding;
    let core = app.state::<Core>();
    if destroy && confirm.trim() != "destroy" {
        return Err("Type destroy to erase your data, or keep it.".into());
    }
    let mut done = Vec::new();
    let user_home = onboarding::user_home();
    if login::is_set(&user_home) {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        login::set(&user_home, &exe, false).map_err(msg)?;
        done.push("Removed the login item.".to_owned());
    }
    // Also any "Open at Login" item someone added by hand: only here, at the owner's request
    // (macOS asks once whether Tabelion may control System Events; never an admin password).
    match tauri::async_runtime::spawn_blocking(login::remove_login_items).await {
        Ok(Ok(0)) => {}
        Ok(Ok(n)) => done.push(format!("Removed Tabelion from macOS Login Items ({n}).")),
        _ => done.push(
            "Couldn't check macOS Login Items. Open System Settings → General → Login Items & \
             Extensions and, if Tabelion is under “Open at Login”, select it and click −."
                .to_owned(),
        ),
    }
    let _ = std::fs::remove_file(core.home.join(tabelion_desktop::instance::TWIN_MARKER));
    for c in onboarding::clients(&user_home) {
        let had_rule = c.client == "claude-code";
        if c.connected || had_rule && c.detected {
            match run_cli(&core, &["uninstall", c.client], None).await {
                Ok(out) => done.extend(out.lines().map(str::to_owned)),
                Err(e) => done.push(format!("{}: {e}", c.name)),
            }
        }
    }
    if onboarding::unlink_cli(&user_home.join(".local/bin")).unwrap_or(false) {
        done.push("Removed ~/.local/bin/tabelion.".to_owned());
    }
    if destroy {
        let _ = lock_all(&app).await;
        *core.session.lock().await = None;
        let out = run_cli(&core, &["destroy", "--confirm", "destroy"], None).await?;
        done.push(out);
    } else {
        done.push(format!(
            "Kept your data in {} (delete that folder to erase it).",
            core.home.display()
        ));
    }
    done.push("Now quit Tabelion and move it to the Trash.".to_owned());
    Ok(done)
}

/// Connect a client. A new agent is asked once whether it may save what it learns
/// (SPEC-09 §7): `save` true issues the write-only save grant, false issues none.
#[tauri::command]
async fn install(
    core: State<'_, Core>,
    agent: String,
    client: String,
    new: bool,
    save: Option<bool>,
) -> Res<String> {
    let c = client_arg(&client)?;
    let verb = if new { "add" } else { "rekey" };
    let mut args = vec!["agent", verb, &agent, "--install", c];
    if new {
        args.push(if save == Some(true) {
            "--save"
        } else {
            "--no-save"
        });
    }
    cli(&core, &args).await
}

/// Let an agent save what it learns (the save grant), after it was connected without.
#[tauri::command]
async fn allow_saving(core: State<'_, Core>, agent: String) -> Res<String> {
    cli(&core, &["agent", "save", &agent]).await
}

/// The wizard's import (SPEC-09 §3): quick setup through the CLI (`--quick --json`). `path`:
/// a dropped file or folder; none opens the picker. Returns `None` when nothing was picked.
#[tauri::command]
async fn quick_import(
    app: AppHandle,
    path: Option<String>,
    folder: bool,
    conversations: bool,
) -> Res<Option<Value>> {
    let core = app.state::<Core>();
    let path = match path {
        Some(p) => PathBuf::from(p),
        None => match pick(&app, None, folder).await {
            Some(p) => p,
            None => return Ok(None),
        },
    };
    let p = path.display().to_string();
    let mut args = vec!["import", p.as_str(), "--quick", "--json"];
    if conversations {
        args.push("--conversations");
    }
    let out = cli(&core, &args).await?;
    let last = out.lines().last().unwrap_or_default();
    let mut v: Value = serde_json::from_str(last)
        .map_err(|_| "The import did not finish; nothing it found is shared.".to_owned())?;
    // The wizard imports the same file again after "Whose is this?" (SPEC-09 §8b.4).
    v["path"] = json!(p);
    Ok(Some(v))
}

/// "Whose is this?" (SPEC-09 §8b.4): the owner's decisions for sources the import held back
/// (`tag`: me, other, roleplay; `name` only with other). Saved like the CLI's attribution
/// decisions; the next import applies them.
#[tauri::command]
async fn decide_whose(core: State<'_, Core>, decisions: Vec<Value>) -> Res<Value> {
    owner(
        &core,
        json!({"op": "attribution_set", "decisions": decisions}),
    )
    .await
}

#[tauri::command]
async fn replace(
    core: State<'_, Core>,
    id: String,
    old_id: String,
    labels: Option<Vec<String>>,
) -> Res<Value> {
    owner(
        &core,
        json!({"op": "replace", "memory_id": id, "old_id": old_id, "labels": labels}),
    )
    .await
}

/// TTL of a standing grant for a protected label, set in settings (SPEC-09 §9, ADR-0026).
const PROTECTED_STANDING_SECS: u64 = 90 * 86_400;

/// "Always allow <label>" for one agent, from settings only (SPEC-09 §9): a read grant on one
/// protected label for 90 days. Never offered in the prompt.
#[tauri::command]
async fn allow_protected(core: State<'_, Core>, agent_id: String, label: String) -> Res<Value> {
    if !tabelion_core::vocabulary::is_protected(&label) {
        return Err(
            "Everyday labels are allowed from the prompt (\"Always for this app\").".into(),
        );
    }
    owner(
        &core,
        json!({"op": "grant", "agent_id": agent_id, "labels": [label],
               "ops": {"read": true, "write": false, "act": false},
               "ttl_secs": PROTECTED_STANDING_SECS}),
    )
    .await
}

/// The "Keep it?" answer for a protected standing grant ending within 7 days (asked once).
#[tauri::command]
async fn renewal_answer(
    core: State<'_, Core>,
    grant_id: String,
    agent_id: String,
    label: String,
    keep: bool,
) -> Res<Value> {
    let r = if keep {
        allow_protected(core.clone(), agent_id, label).await?
    } else {
        json!({})
    };
    let mut s = m(&core.settings).clone();
    if !s.renewals_asked.contains(&grant_id) {
        s.renewals_asked.push(grant_id);
    }
    s.save(&core.home).map_err(msg)?;
    *m(&core.settings) = s;
    Ok(r)
}

/// After "Not sensitive" left nothing protected (SPEC-09 §8b.5): complete the call or replace
/// the request with one for the facts' new labels. Never a Deny.
#[tauri::command]
async fn rerequest(app: AppHandle, request_id: String, labels: Vec<String>) -> Res<Value> {
    let core = app.state::<Core>();
    let r = owner(
        &core,
        json!({"op": "rerequest", "request_id": request_id, "labels": labels}),
    )
    .await?;
    if r["completed"] == true {
        if let Ok(id) = request_id.parse::<uuid::Uuid>() {
            m(&core.pending).retain(|x| x.request_id != id);
        }
        emit_state(&app);
        hide_prompt_if_done(&app);
    }
    Ok(r)
}

/// Memories by id (the facts behind a prompt, SPEC-09 §5): read here, never over the socket.
#[tauri::command]
async fn memories(core: State<'_, Core>, ids: Vec<String>) -> Res<Vec<views::MemoryView>> {
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    let mut out = Vec::new();
    for id in ids.iter().take(5) {
        if let Some(m) = views::memory(&v, &cfg, id, now_ms()).map_err(msg)? {
            out.push(m);
        }
    }
    Ok(out)
}

/// "N sensitive facts saved today, locked" (owner's review of phase 1).
#[tauri::command]
async fn saved_locked_today(core: State<'_, Core>, offset_min: i32) -> Res<Vec<views::MemoryView>> {
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    views::saved_locked_today(&v, &cfg, now_ms(), offset_min).map_err(msg)
}

/// "Shared for the first time" (SPEC-09 §4).
#[tauri::command]
async fn first_shared(core: State<'_, Core>) -> Res<Vec<views::FirstShared>> {
    let (entries, _) = chain(&core).await.map_err(msg)?;
    let v = reader(&core).await.map_err(msg)?;
    let cfg = home::door_config(&core.home).map_err(msg)?;
    views::first_shared(&entries, &v, &cfg, now_ms()).map_err(msg)
}

#[tauri::command]
async fn export_markdown(app: AppHandle) -> Res<Option<Value>> {
    let core = app.state::<Core>();
    let v = reader(&core).await.map_err(msg)?;
    let Some(dir) = pick(&app, None, true).await else {
        return Ok(None);
    };
    let cfg = home::door_config(&core.home).map_err(msg)?;
    let n = v
        .export_markdown(&views::space(&cfg, &v), &dir)
        .map_err(|e| e.to_string())?;
    Ok(Some(json!({"count": n, "dir": dir.display().to_string()})))
}

#[tauri::command]
async fn check_recovery(core: State<'_, Core>, words: String) -> Res<bool> {
    let g = core.session.lock().await;
    let s = g.as_ref().ok_or("Tabelion isn't set up")?;
    let words = zeroize::Zeroizing::new(words);
    s.check_recovery(&words).map_err(msg)
}

#[tauri::command]
async fn settings(core: State<'_, Core>) -> Res<Value> {
    let (redaction, shown_in) = match reader(&core).await {
        Ok(v) => {
            let cfg = home::door_config(&core.home);
            (
                cfg.as_ref()
                    .ok()
                    .and_then(|cfg| views::redaction(&v, cfg).ok())
                    .unwrap_or_default(),
                cfg.ok().and_then(|cfg| views::shown_in(&v, &cfg).ok()),
            )
        }
        Err(_) => (Vec::new(), None),
    };
    let user_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut s = m(&core.settings).clone();
    s.launch_at_login = login::is_set(&user_home);
    // Started twice at login lately: Tabelion is also in macOS Login Items (instance.rs).
    let also_login_item =
        s.launch_at_login && tabelion_desktop::instance::login_twin_seen(&core.home).is_some();
    Ok(
        json!({"settings": s, "redaction": redaction, "shown_in": shown_in, "home": core.home.display().to_string(), "also_login_item": also_login_item}),
    )
}

#[tauri::command]
async fn save_settings(core: State<'_, Core>, settings: Settings) -> Res<()> {
    core.touch();
    let user_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    login::set(&user_home, &exe, settings.launch_at_login).map_err(msg)?;
    settings.save(&core.home).map_err(msg)?;
    *m(&core.settings) = settings;
    Ok(())
}

/// Open System Settings at Login Items, where the owner removes a second "Open at Login" entry.
/// Opening a settings pane needs no permission; nothing is scripted.
#[tauri::command]
async fn open_login_items() -> Res<()> {
    std::process::Command::new("/usr/bin/open")
        .arg(login::LOGIN_ITEMS_PANE)
        .status()
        .map_err(|e| e.to_string())
        .and_then(|s| {
            s.success()
                .then_some(())
                .ok_or_else(|| "Couldn't open System Settings.".to_owned())
        })
}

// ---- shell ----

fn tray(app: &tauri::App) -> tauri::Result<()> {
    let h = app.handle();
    let requests = MenuItem::with_id(h, "requests", "Requests", true, None::<&str>)?;
    let lock = MenuItem::with_id(h, "lock", "Lock", true, None::<&str>)?;
    let menu = Menu::with_items(
        h,
        &[
            &requests,
            &PredefinedMenuItem::separator(h)?,
            &MenuItem::with_id(h, "agents", "Agents", true, None::<&str>)?,
            &MenuItem::with_id(h, "record", "Record", true, None::<&str>)?,
            &MenuItem::with_id(h, "context", "Context", true, None::<&str>)?,
            &MenuItem::with_id(h, "settings", "Settings…", true, None::<&str>)?,
            &PredefinedMenuItem::separator(h)?,
            &lock,
            &MenuItem::with_id(h, "quit", "Quit Tabelion", true, None::<&str>)?,
        ],
    )?;
    let core = app.state::<Core>();
    let _ = core.menu_requests.set(requests);
    let _ = core.menu_lock.set(lock);
    TrayIconBuilder::with_id("tabelion")
        .icon(tauri::image::Image::from_bytes(include_bytes!(
            "../icons/tray@2x.png"
        ))?)
        .icon_as_template(true)
        .tooltip("Tabelion")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, e| {
            let app = app.clone();
            match e.id.as_ref() {
                // Always the main window's Requests screen, even with a prompt open (SPEC-09
                // §14): the prompt stays where it is; the list is where every request waits.
                "requests" => open_main(&app, "requests"),
                "lock" => {
                    tauri::async_runtime::spawn(async move {
                        let core = app.state::<Core>();
                        if core.daemon_locked.load(Ordering::SeqCst) || !core.unlocked().await {
                            // Keychain first; the window asks for the passphrase if needed.
                            if unlock_all(&app, None).await.is_err() {
                                open_main(&app, "unlock");
                            }
                        } else {
                            let _ = lock_all(&app).await;
                        }
                    });
                }
                "quit" => app.exit(0),
                section => open_main(&app, section),
            }
        })
        .build(app)?;
    Ok(())
}

/// At start: a moved app takes its login entry along, and every client entry for this home is
/// pointed at this app's CLI (`tabelion repoint`): a config written by a `cargo install`ed CLI
/// or an older copy of the app heals itself. Only from an app bundle: a development build
/// never rewrites them.
fn heal_login_and_clients(app: AppHandle) {
    if home::bundled_cli().is_none() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        match login::heal(&tabelion_desktop::onboarding::user_home(), &exe) {
            Ok(true) => tracing::info!("login entry now points at this app"),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "could not update the login entry"),
        }
    }
    tauri::async_runtime::spawn(async move {
        let core = app.state::<Core>();
        match run_cli(&core, &["repoint", "--json"], None).await {
            Ok(out) => {
                let v: Value =
                    serde_json::from_str(out.lines().last().unwrap_or("{}")).unwrap_or_default();
                let n = v["changed"].as_array().map_or(0, Vec::len);
                let failed = v["failed"].as_array().map_or(0, Vec::len);
                if n + failed > 0 {
                    tracing::info!(changed = n, failed, "client entries repointed");
                }
            }
            Err(_) => tracing::warn!("could not check the client entries"),
        }
    });
}

/// Started by the LaunchAgent: if no second launch came within the login window, a login-twin
/// marker from an earlier login is stale (the other mechanism was removed) and goes.
fn forget_old_twin(app: AppHandle) {
    let core = app.state::<Core>();
    if !core.by_login_agent {
        return;
    }
    let (home, started) = (core.home.clone(), core.started_ms);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(tabelion_desktop::instance::LOGIN_TWIN).await;
        if tabelion_desktop::instance::clear_stale_login_twin(&home, started) {
            tracing::info!("no second start at this login; login-twin marker cleared");
        }
    });
}

/// Put the app's signed CLI on PATH (`~/.local/bin/tabelion`) so terminal commands and client
/// configs written by `--install` use a binary macOS keeps trusting (FRICTION-LOG 2026-11-05).
fn link_bundled_cli() {
    let (Some(cli), Some(h)) = (home::bundled_cli(), std::env::var_os("HOME")) else {
        return;
    };
    match home::link_cli(&cli, &std::path::PathBuf::from(h).join(".local/bin")) {
        Ok(home::CliLink::Linked(_)) => tracing::info!("bundled CLI linked into ~/.local/bin"),
        Ok(home::CliLink::AlreadyLinked(_)) => {}
        Ok(home::CliLink::Kept(_)) => {
            tracing::info!("~/.local/bin/tabelion is another binary; left alone")
        }
        Err(e) => tracing::warn!(error = %e, "could not link the bundled CLI"),
    }
}

/// Show the main window where it was (a second launch asked this app to come forward).
fn come_forward(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// SIGUSR1 = "come forward" from a second launch, received on a thread of its own. It is
/// listening before this returns, so the pid can be published after: a signal sent earlier
/// would end the app. `None` if it can't listen (then no pid is published; a second launch
/// just exits).
fn listen_forward() -> Option<tokio::sync::mpsc::UnboundedReceiver<()>> {
    use tokio::signal::unix::{signal, SignalKind};
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (ready, is_ready) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("forward".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready.send(false);
                return;
            };
            rt.block_on(async move {
                let Ok(mut sig) = signal(SignalKind::user_defined1()) else {
                    let _ = ready.send(false);
                    return;
                };
                let _ = ready.send(true);
                while sig.recv().await.is_some() {
                    if tx.send(()).is_err() {
                        break;
                    }
                }
            });
        })
        .ok()?;
    is_ready.recv().ok().filter(|ok| *ok).map(|_| rx)
}

fn main() {
    let home = match home::default_home() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("tabelion-desktop: {e}");
            std::process::exit(1);
        }
    };
    // One app per home: a second launch brings this one forward and exits before it draws an
    // icon or starts anything.
    use tabelion_desktop::instance::{self, Holder, Instance};
    let started_ms = now_ms();
    let by_login_agent = instance::started_by_login_agent();
    let (_instance, forward) = match instance::acquire(&home) {
        Ok(Instance::First(mut guard)) => {
            let forward = listen_forward();
            if forward.is_some() {
                let me = Holder {
                    pid: std::process::id(),
                    started_ms,
                    by_login_agent,
                };
                if let Err(e) = guard.publish(&me) {
                    tracing::warn!(error = %e, "could not publish the app's pid");
                }
            }
            (guard, forward)
        }
        Ok(Instance::Running(holder)) => {
            // Started by the login (twice): exit silently, leave the marker for Settings and
            // doctor. Started by the owner: bring the running app forward.
            if instance::is_login_twin(holder.as_ref(), by_login_agent, started_ms) {
                instance::mark_login_twin(&home, started_ms);
                std::process::exit(0);
            }
            let shown = holder.is_some_and(|h| instance::bring_forward(&home, h.pid));
            eprintln!(
                "tabelion-desktop: already running for {}{}",
                home.display(),
                if shown { "; brought it forward" } else { "" }
            );
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("tabelion-desktop: {e}");
            std::process::exit(1);
        }
    };
    let (session, setup_error) = match Session::new(&home) {
        Ok(s) => (Some(s), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let core = Core {
        settings: Mutex::new(Settings::load(&home)),
        home,
        session: tokio::sync::Mutex::new(session),
        setup_error: Mutex::new(setup_error),
        link: OnceLock::new(),
        pending: Mutex::new(Vec::new()),
        daemon_up: AtomicBool::new(false),
        daemon_locked: AtomicBool::new(false),
        last_activity: Mutex::new(Instant::now()),
        menu_requests: OnceLock::new(),
        menu_lock: OnceLock::new(),
        started_ms,
        by_login_agent,
        forward: Mutex::new(forward),
    };
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(core)
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            tray(app)?;
            link_bundled_cli();
            heal_login_and_clients(app.handle().clone());
            forget_old_twin(app.handle().clone());
            if let Some(mut rx) = m(&app.state::<Core>().forward).take() {
                let h = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    while rx.recv().await.is_some() {
                        come_forward(&h);
                    }
                });
            }
            let h = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let core = h.state::<Core>();
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let _ = core.link.set(Link::start(core.home.clone(), tx));
                // On launch: unlock from the Keychain if we can; otherwise show the unlock
                // screen. Never auto-approve anything.
                let ready = core.session.lock().await.is_some();
                if ready && !core.home.join(LOCKED).exists() {
                    if let Err(e) = unlock_all(&h, None).await {
                        tracing::info!(error = %e, "not unlocked at launch");
                        open_main(&h, "unlock");
                    }
                } else {
                    open_main(&h, "unlock");
                }
                tauri::async_runtime::spawn(watch_idle(h.clone()));
                while let Some(ev) = rx.recv().await {
                    on_link_event(&h, ev).await;
                }
            });
            Ok(())
        })
        .on_window_event(|w, e| {
            // Closing a window hides it; the app lives in the menu bar. A closed prompt leaves
            // the request pending.
            if let WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_state,
            unlock,
            lock,
            pending,
            decide,
            hide_prompt,
            show_requests,
            show_main,
            decided,
            record,
            record_entries,
            ledger_verify,
            ledger_export,
            context,
            memory,
            forget,
            relabel,
            accept,
            reject,
            replace,
            memories,
            first_shared,
            saved_locked_today,
            quick_import,
            decide_whose,
            rerequest,
            allow_protected,
            renewal_answer,
            allow_saving,
            setup_home,
            set_owner_names,
            clients,
            write_rule,
            uninstall_everything,
            revoke,
            set_redaction,
            agents,
            install,
            export_markdown,
            check_recovery,
            settings,
            save_settings,
            open_login_items,
        ])
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|_, e| {
            if let RunEvent::ExitRequested { api, code, .. } = e {
                // Hidden windows never end the app; only Quit does.
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        }),
        Err(e) => {
            eprintln!("tabelion-desktop: {e}");
            std::process::exit(1);
        }
    }
}
