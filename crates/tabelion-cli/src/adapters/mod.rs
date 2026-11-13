//! Thin adapters to on-device models (NEVER-BREAK §8, §12: behind the core's `Extractor`
//! trait; no vendor is treated specially beyond this folder). Import uses a local model when
//! one answers, else the core's heuristic, with a note (SPEC-05b §2).

pub mod http;
pub mod ollama;

use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);

/// `--verbose`: adapters report per-request counts (sizes, tokens, times; never text).
pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

/// Is `--verbose` on?
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

use anyhow::Result;
use tabelion_core::import::extract2::{Extractor, HeuristicExtractor};

use crate::args::usage;

/// `--extractor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// A local model if one answers, else the heuristic (default).
    Auto,
    /// The zero-dependency heuristic.
    Heuristic,
    /// Ollama (fails if it does not answer).
    Ollama,
}

impl Choice {
    /// Parse the flag.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "auto" => Ok(Choice::Auto),
            "heuristic" => Ok(Choice::Heuristic),
            "ollama" => Ok(Choice::Ollama),
            _ => Err(usage(format!(
                "--extractor {s:?}: use auto, heuristic or ollama"
            ))),
        }
    }
}

/// The extractor for `choice`, and a note to show the owner (none today: a local model is
/// mentioned only when the owner asked for one, and then a failure is an error).
pub fn extractor(choice: Choice) -> Result<(Box<dyn Extractor>, Option<String>)> {
    match choice {
        Choice::Heuristic => Ok((Box::new(HeuristicExtractor), None)),
        Choice::Ollama => Ok((Box::new(ollama::Ollama::connect()?), None)),
        // No model asked for: the heuristic, without a note about models (SPEC-09 §7b).
        Choice::Auto => match ollama::Ollama::connect() {
            Ok(o) => Ok((Box::new(o), None)),
            Err(e) => {
                tracing::info!(error = %e, "no local model; heuristic extractor");
                Ok((Box::new(HeuristicExtractor), None))
            }
        },
    }
}

/// The triage veto (SPEC-09 §1): a local model when one answers, else the stricter rule pass.
/// Same `choice` as the extractor (`--extractor heuristic` means no model at all).
pub fn veto(choice: Choice) -> Box<dyn tabelion_core::import::triage::Veto> {
    use tabelion_core::import::triage::RuleVeto;
    match choice {
        Choice::Heuristic => Box::new(RuleVeto),
        Choice::Ollama | Choice::Auto => match ollama::Ollama::connect() {
            Ok(o) => Box::new(ollama::ModelVeto(o)),
            Err(_) => Box::new(RuleVeto),
        },
    }
}
