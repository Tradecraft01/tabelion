//! `ledger export|verify|tail` (SPEC-06 §4). The ledger holds ids and hashes only; so does
//! everything printed here.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use tabelion_core::{GrantId, Label, MemoryId, SqliteStore, Vault};
use tabelion_door::{load_chain, DoorConfig};
use tabelion_ledger::{hex, ActorKind, Chain, LedgerEntry, PublicKey, Report, Signer};

use crate::args::{tilde, usage, Args};
use crate::memories::agent_name;
use crate::ui::{dim, green, red, table, utc};
use crate::unlock::{config, open_vault, space};

async fn stored_chain(dir: &Path) -> Result<(DoorConfig, Vault<SqliteStore>, Chain, PublicKey)> {
    let cfg = config(dir)?;
    // Entries are written after the response; make everything enqueued so far durable.
    crate::client::flush_if_running(dir).await?;
    let v = open_vault(dir).await?;
    let pk = Signer::public_key(v.signer());
    let chain = load_chain(v.store(), &space(&cfg, &v), &[pk])
        .await?
        .context("no ledger yet: no agent has connected through the door")?;
    Ok((cfg, v, chain, pk))
}

fn pubkey_path(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".pubkey");
    PathBuf::from(s)
}

/// `tabelion ledger export [--out FILE] [--format jsonl|cbor]`
pub async fn export(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["out", "format"], 2)?;
    let format = a.flag("format").unwrap_or("jsonl");
    if !matches!(format, "jsonl" | "cbor") {
        return Err(usage(format!(
            "unknown format {format:?}; use jsonl or cbor"
        )));
    }
    let (_, _, chain, pk) = stored_chain(dir).await?;
    let bytes = match format {
        "cbor" => tabelion_ledger::encode_chain(chain.entries()),
        _ => tabelion_ledger::to_jsonl(chain.entries()).into_bytes(),
    };
    let pk_hex = hex::encode(&pk);
    eprintln!("pubkey {pk_hex}");
    match a.flag("out") {
        Some(out) => {
            let out = PathBuf::from(out);
            std::fs::write(&out, &bytes)
                .with_context(|| format!("cannot write {}", tilde(&out)))?;
            let pkp = pubkey_path(&out);
            std::fs::write(&pkp, format!("{pk_hex}\n"))
                .with_context(|| format!("cannot write {}", tilde(&pkp)))?;
            println!(
                "Wrote {} entries to {} and the signing key to {}.",
                chain.len(),
                tilde(&out),
                tilde(&pkp)
            );
            println!(
                "{}",
                dim(&format!("Check it: tabelion ledger verify {}", tilde(&out)))
            );
        }
        None => std::io::stdout().lock().write_all(&bytes)?,
    }
    Ok(())
}

fn print_report(r: &Report, source: &str) -> Result<()> {
    if r.ok {
        println!(
            "{} {} entries in {source}, every hash and signature valid. Head {}.",
            green("OK:"),
            r.entries,
            r.head.map_or_else(|| "-".into(), |h| hex::encode(&h[..8]))
        );
        Ok(())
    } else {
        println!(
            "{} {source} fails at entry {}: {}",
            red("INVALID:"),
            r.first_bad_seq
                .map_or_else(|| "?".into(), |s| s.to_string()),
            r.reason.as_deref().unwrap_or("unknown")
        );
        crate::exit(1);
    }
}

/// `tabelion ledger verify [FILE]`: the stored ledger, or an exported file with the key from
/// `FILE.pubkey` (else this device's key). Same checks as `tabelion-verify`.
pub async fn verify(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 3)?;
    let Some(file) = a.arg(2) else {
        let (_, _, chain, pk) = stored_chain(dir).await?;
        // load_chain already verified chain + head; run the independent verifier as well.
        let r = tabelion_ledger::verify(chain.entries(), &[pk]);
        return print_report(&r, "the stored ledger");
    };
    let file = PathBuf::from(file);
    let bytes = std::fs::read(&file).with_context(|| format!("cannot read {}", tilde(&file)))?;
    let pkp = pubkey_path(&file);
    let pk: PublicKey = match std::fs::read_to_string(&pkp) {
        Ok(s) => hex::decode_array::<32>(s.trim())
            .with_context(|| format!("{} does not hold a 64-hex-digit key", tilde(&pkp)))?,
        Err(_) => {
            let v = open_vault(dir).await?;
            eprintln!(
                "{}",
                dim(&format!(
                    "{} not found; using this device's key",
                    tilde(&pkp)
                ))
            );
            Signer::public_key(v.signer())
        }
    };
    let r = if bytes.first() == Some(&b'{') {
        tabelion_ledger::verify_jsonl_bytes(&bytes, &[pk])
    } else {
        tabelion_ledger::verify_bytes(&bytes, &[pk])
    };
    print_report(&r, &tilde(&file))
}

fn actor(cfg: &DoorConfig, e: &LedgerEntry) -> String {
    match e.actor.kind {
        ActorKind::Agent if e.actor.id == [0; 16] => "unidentified".into(),
        ActorKind::Agent => agent_name(
            cfg,
            &uuid::Uuid::from_bytes(e.actor.id).hyphenated().to_string(),
        ),
        ActorKind::Member => "owner".into(),
        ActorKind::System => "system".into(),
        ActorKind::Device => "device".into(),
        #[allow(unreachable_patterns)]
        _ => e.actor.kind.name(),
    }
}

/// Labels of every grant request on record (pending and decided), by request id, so entries
/// that name a request (`grant_requested`, a refusal that asked the owner) count its labels.
async fn request_labels(
    v: &Vault<SqliteStore>,
    sp: &tabelion_core::SpaceId,
) -> std::collections::HashMap<uuid::Uuid, Vec<Label>> {
    let mut m = std::collections::HashMap::new();
    if let Ok(p) = tabelion_door::requests::pending(v, sp).await {
        m.extend(p.into_iter().map(|r| (r.request_id, r.labels)));
    }
    if let Ok(d) = tabelion_door::requests::decided(v, sp).await {
        m.extend(
            d.into_iter()
                .map(|d| (d.request.request_id, d.request.labels)),
        );
    }
    m
}

/// Labels involved in an entry: distinct labels of the memories, grants and grant requests it
/// names, as currently known (forgotten memories have none). Counted, never shown.
fn label_count(
    v: &Vault<SqliteStore>,
    sp: &tabelion_core::SpaceId,
    requests: &std::collections::HashMap<uuid::Uuid, Vec<Label>>,
    e: &LedgerEntry,
) -> usize {
    let Some(st) = v.state(sp) else { return 0 };
    let mut labels: BTreeSet<&Label> = BTreeSet::new();
    for id in e.objects() {
        let u = uuid::Uuid::from_bytes(*id);
        if let Some(m) = st.memories.get(&MemoryId::from_uuid(u)) {
            labels.extend(m.labels.iter());
        }
        if let Some(g) = st.grants.get(&GrantId::from_uuid(u)) {
            labels.extend(g.labels.iter());
        }
        if let Some(r) = requests.get(&u) {
            labels.extend(r.iter());
        }
    }
    labels.len()
}

/// `tabelion ledger tail [-n 20]`
pub async fn tail(dir: &Path, a: &Args) -> Result<()> {
    a.only(&["n"], 2)?;
    let n: usize = a.num("n")?.unwrap_or(20);
    if n == 0 {
        bail!("-n must be at least 1");
    }
    let (cfg, v, chain, _) = stored_chain(dir).await?;
    let sp = space(&cfg, &v);
    let requests = request_labels(&v, &sp).await;
    let entries = chain.entries();
    let rows: Vec<Vec<String>> = entries[entries.len().saturating_sub(n)..]
        .iter()
        .map(|e| {
            vec![
                e.seq.to_string(),
                utc(e.ts) + if e.clock_adjusted() { "*" } else { "" },
                actor(&cfg, e),
                e.op.name(),
                e.objects().len().to_string(),
                label_count(&v, &sp, &requests, e).to_string(),
            ]
        })
        .collect();
    table(
        &["SEQ", "TIME (UTC)", "AGENT", "OP", "OBJECTS", "LABELS"],
        &rows,
    );
    println!(
        "{}",
        dim(&format!(
            "{} entries in total. Ids and counts only; no memory text is recorded.",
            entries.len()
        ))
    );
    Ok(())
}
