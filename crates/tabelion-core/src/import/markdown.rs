//! Claude's Markdown memory export (owner's review of SPEC-09 phase 1): a `.zip` of Markdown
//! files, `profile.md`, `preferences.md`, `topics/*.md`, `areas/*.md`, `people/*.md`,
//! `projects/*.md`. Each bullet is one candidate fact, verbatim. The file's title and summary
//! paragraphs are never facts. The path and the title are label hints for the rule pass:
//! `people/` → `family` when the rule pass finds it, else `contact`; `areas/` → `work`;
//! `projects/` → `projects`; `preferences.md` → `preferences`; a title that names a label
//! ("Finances", "Salud") → that label. Hints only add labels; the protected detectors run on
//! every bullet as on any import.

use std::io::{Read, Seek};

use super::extract::Candidate;
use super::{ImportError, Labeler, Source};
use crate::Label;

/// Derivation recorded for these facts.
pub const DERIVATION: &str = "markdown_v1";

/// Most bytes read from one Markdown file.
const MAX_FILE: u64 = 1 << 20;

/// Longest bullet kept (characters).
const MAX_LEN: usize = 600;

/// One bullet of the export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MdFact {
    /// Path in the zip (`people/laura.md`).
    pub path: String,
    /// The file's title (its first `#` heading, else the file name).
    pub title: String,
    /// The bullet, verbatim (marker removed, whitespace collapsed).
    pub text: String,
}

/// The folders and files that make an export this format.
fn known(path: &str) -> bool {
    let p = path.trim_start_matches("./");
    let base = p.rsplit('/').next().unwrap_or(p);
    matches!(base, "profile.md" | "preferences.md")
        || ["topics/", "areas/", "people/", "projects/"]
            .iter()
            .any(|d| p.contains(d))
}

/// The path inside the export (drops a leading folder the zip may wrap everything in).
fn inner(path: &str) -> String {
    let p = path.trim_start_matches("./");
    for d in ["topics/", "areas/", "people/", "projects/"] {
        if let Some(i) = p.find(d) {
            return p[i..].to_owned();
        }
    }
    p.rsplit('/').next().unwrap_or(p).to_owned()
}

/// Parse one Markdown file into its bullets.
pub fn parse(path: &str, md: &str) -> Vec<MdFact> {
    let path = inner(path);
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(&path)
        .trim_end_matches(".md")
        .replace(['-', '_'], " ");
    let title = md
        .lines()
        .find_map(|l| l.trim().strip_prefix("# ").map(str::trim))
        .filter(|t| !t.is_empty())
        .map_or(stem, str::to_owned);
    let mut out = Vec::new();
    let mut fence = false;
    for line in md.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let Some(rest) = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
        else {
            continue;
        };
        // A task box is a list marker too.
        let rest = rest
            .strip_prefix("[ ] ")
            .or_else(|| rest.strip_prefix("[x] "))
            .unwrap_or(rest);
        let text = rest.split_whitespace().collect::<Vec<_>>().join(" ");
        let n = text.chars().count();
        if !(3..=MAX_LEN).contains(&n) || !text.chars().any(char::is_alphabetic) {
            continue;
        }
        out.push(MdFact {
            path: path.clone(),
            title: title.clone(),
            text,
        });
    }
    out
}

/// The labels the path and the title suggest for a bullet that the rule pass labelled `rule`.
pub fn hints(f: &MdFact, rule: &[Label]) -> Vec<Label> {
    let mut out: Vec<&str> = crate::vocabulary::labels_named(&format!("{} {}", f.path, f.title));
    let p = f.path.as_str();
    if p.starts_with("people/") && !rule.iter().any(|l| l.as_str() == "family") {
        out.push("contact");
    } else if p.starts_with("areas/") {
        out.push("work");
    } else if p.starts_with("projects/") {
        out.push("projects");
    } else if p == "preferences.md" {
        out.push("preferences");
    }
    out.into_iter().filter_map(|l| Label::new(l).ok()).collect()
}

/// The candidates of the export's bullets: the rule pass's labels plus the hints.
pub fn candidates(facts: &[MdFact], labeler: &dyn Labeler) -> Vec<Candidate> {
    facts
        .iter()
        .map(|f| {
            let mut labels = labeler.suggest(&f.text);
            for h in hints(f, &labels) {
                if !labels.contains(&h) {
                    labels.push(h);
                }
            }
            labels.sort();
            Candidate {
                text: f.text.clone(),
                labels,
                source: Source::Claude,
                conversation_id: format!("memories/{}", f.path),
                message_ts: 0,
                confidence: 0.8,
                part: Some("memories".into()),
                derivation: DERIVATION.into(),
                note: None,
            }
        })
        .collect()
}

/// Read the export from a zip, or `None` when the zip is not this format (no Markdown file
/// in its layout).
pub fn read_zip<R: Read + Seek>(r: R) -> Result<Option<Vec<MdFact>>, ImportError> {
    let mut z = zip::ZipArchive::new(r).map_err(|e| ImportError::Zip(e.to_string()))?;
    let names: Vec<String> = z
        .file_names()
        .filter(|n| n.ends_with(".md") && !n.contains("__MACOSX") && known(n))
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    let mut sorted = names;
    sorted.sort();
    for n in sorted {
        let f = z.by_name(&n).map_err(|e| ImportError::Zip(e.to_string()))?;
        let mut md = String::new();
        f.take(MAX_FILE)
            .read_to_string(&mut md)
            .map_err(|e| ImportError::Zip(format!("{n}: {e}")))?;
        out.extend(parse(&n, &md));
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::sensitivity::SensitiveLabeler;

    #[test]
    fn bullets_are_facts_and_the_summary_is_not() {
        let md = "# Finances\n\nAitor keeps a close eye on money and investing.\n\n- Has a mortgage with Kutxabank\n- Saves 20% of his salary every month\n\n```\n- not a fact\n```\n";
        let f = parse("export/topics/finances.md", md);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].path, "topics/finances.md");
        assert_eq!(f[0].title, "Finances");
        assert_eq!(f[0].text, "Has a mortgage with Kutxabank");
        let c = candidates(&f, &SensitiveLabeler);
        assert!(c
            .iter()
            .all(|c| c.labels.iter().any(|l| l.as_str() == "finance")));
        assert_eq!(c[0].provenance_source(), "import:claude:memories");
        assert_eq!(c[0].origin_ref(), "memories/topics/finances.md");
    }

    #[test]
    fn paths_hint_labels() {
        let l = |p: &str, t: &str| {
            let f = parse(p, &format!("# {}\n\n- {t}\n", p));
            candidates(&f, &SensitiveLabeler)[0]
                .labels
                .iter()
                .map(|l| l.as_str().to_owned())
                .collect::<Vec<_>>()
        };
        assert!(l("people/laura.md", "Laura is Aitor's sister").contains(&"family".into()));
        assert!(l("people/mikel.md", "Mikel runs a bike shop in Irun").contains(&"contact".into()));
        assert!(
            l("areas/data-platform.md", "Owns the nightly ingestion jobs").contains(&"work".into())
        );
        assert!(l("projects/txori.md", "Txori books climbing gyms").contains(&"projects".into()));
        assert!(l("preferences.md", "Prefers window seats").contains(&"preferences".into()));
        // The protected detectors still run on every bullet.
        assert!(l(
            "projects/txori.md",
            "Paid the domain with IBAN ES91 2100 0418 4502 0005 1332"
        )
        .contains(&"pii".into()));
    }
}
