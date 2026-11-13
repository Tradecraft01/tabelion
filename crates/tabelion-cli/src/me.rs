//! `tabelion me [set NAME… | clear]` (SPEC-09 §7): the owner's stored names, which tell the
//! door which facts are the owner's ("I …", "The user …" and these names) and which are about
//! someone else. Set from "Treating '<Name>' as you" at import; the app's settings and the
//! first-run wizard (phase 2) edit the same list. Sealed in the KeyStore; no event.

use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::args::{usage, Args};
use crate::client::Owner;
use crate::ui::clean;

fn names_of(r: &Value) -> Vec<String> {
    r["names"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|n| n.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Add `new` to the stored names (case-insensitive; kept in order). Prints what was added.
pub async fn add_names(owner: &mut Owner, new: &[String]) -> Result<()> {
    let mut names = names_of(&owner.call(json!({"op": "owner_names_get"})).await?);
    let mut added = Vec::new();
    for n in new {
        if !names.iter().any(|x| x.to_lowercase() == n.to_lowercase()) {
            names.push(n.clone());
            added.push(n.clone());
        }
    }
    if added.is_empty() {
        return Ok(());
    }
    owner
        .call(json!({"op": "owner_names_set", "names": names}))
        .await?;
    for n in added {
        println!(
            "Saved '{}' as one of your names (agents saving facts about '{}' save yours; see `tabelion me`).",
            clean(&n),
            clean(&n)
        );
    }
    Ok(())
}

/// `tabelion me`, `tabelion me set NAME…`, `tabelion me clear`.
pub async fn me(dir: &Path, a: &Args) -> Result<()> {
    a.only(&[], 10)?;
    let mut owner = Owner::open(dir).await?;
    let r = match a.arg(1) {
        None => owner.call(json!({"op": "owner_names_get"})).await?,
        Some("set") => {
            let names: Vec<String> = (2..).map_while(|i| a.arg(i)).map(str::to_owned).collect();
            if names.is_empty() {
                return Err(usage("tabelion me set \"Your Name\" [\"Other Name\"]…"));
            }
            owner
                .call(json!({"op": "owner_names_set", "names": names}))
                .await?
        }
        Some("clear") => {
            owner
                .call(json!({"op": "owner_names_set", "names": []}))
                .await?
        }
        Some(other) => {
            return Err(usage(format!(
                "tabelion me [set NAME… | clear]: unknown {other:?}"
            )))
        }
    };
    let names = names_of(&r);
    if names.is_empty() {
        println!(
            "No names stored. Facts agents save in the first person (\"I …\") are still yours."
        );
        println!("Add yours: tabelion me set \"Your Name\"");
    } else {
        println!(
            "Your names: {}.",
            names
                .iter()
                .map(|n| format!("'{}'", clean(n)))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
}
