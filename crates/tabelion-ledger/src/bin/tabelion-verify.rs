//! `tabelion-verify` — independent ledger verifier (NEVER-BREAK §3). Depends only on
//! `tabelion-ledger`; never on the core.
//!
//! Usage: tabelion-verify --pubkey <hex> [--pubkey <hex> ...] [--format cbor|jsonl] <file>
//! Exit codes: 0 valid, 1 invalid, 2 usage or I/O error.

use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use tabelion_ledger::{hex, verify_bytes, verify_jsonl_bytes, PublicKey, Report};

const USAGE: &str =
    "usage: tabelion-verify --pubkey <hex> [--pubkey <hex> ...] [--format cbor|jsonl] <file>";

#[derive(Debug, PartialEq)]
enum Format {
    Cbor,
    Jsonl,
}

struct Args {
    pubkeys: Vec<PublicKey>,
    format: Option<Format>,
    file: String,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let (mut pubkeys, mut format, mut file) = (Vec::new(), None, None);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--pubkey" => {
                let v = it.next().context("--pubkey needs a value")?;
                pubkeys.push(
                    hex::decode_array::<32>(&v.to_lowercase())
                        .context("--pubkey must be 64 hex characters")?,
                );
            }
            "--format" => {
                format = Some(match it.next().as_deref() {
                    Some("cbor") => Format::Cbor,
                    Some("jsonl") => Format::Jsonl,
                    _ => bail!("--format must be cbor or jsonl"),
                })
            }
            "-h" | "--help" => bail!("{USAGE}"),
            f if file.is_none() && !f.starts_with("--") => file = Some(f.to_string()),
            other => bail!("unexpected argument {other:?}\n{USAGE}"),
        }
    }
    if pubkeys.is_empty() {
        bail!("at least one --pubkey is required\n{USAGE}");
    }
    Ok(Args {
        pubkeys,
        format,
        file: file.context(USAGE)?,
    })
}

fn run(args: &Args) -> Result<Report> {
    let bytes = std::fs::read(&args.file).with_context(|| format!("cannot read {}", args.file))?;
    let format = match &args.format {
        Some(f) if *f == Format::Jsonl => Format::Jsonl,
        Some(_) => Format::Cbor,
        None if args.file.ends_with(".jsonl") || bytes.first() == Some(&b'{') => Format::Jsonl,
        None => Format::Cbor,
    };
    Ok(match format {
        Format::Cbor => verify_bytes(&bytes, &args.pubkeys),
        Format::Jsonl => verify_jsonl_bytes(&bytes, &args.pubkeys),
    })
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(r) if r.ok => {
            println!(
                "OK: {} entries; space {}; head {}",
                r.entries,
                r.space.map(|s| hex::encode(&s)).unwrap_or_default(),
                r.head.map(|h| hex::encode(&h)).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Ok(r) => {
            println!(
                "INVALID: first bad entry at seq {}: {}",
                r.first_bad_seq.unwrap_or(0),
                r.reason.unwrap_or_default()
            );
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
