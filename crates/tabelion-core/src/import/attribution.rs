//! Attribution (SPEC-05b §4): shared accounts are normal, so candidates are grouped by origin
//! (each conversation, each memories file) and groups whose identity facts are incompatible
//! (two employers, two professions) are flagged "possibly more than one person". The owner
//! profile is the memories file when there is one (Claude's own summary of the account), else
//! the majority across conversations. The owner then tags flagged groups: me, another person,
//! or role-play; nothing tagged other than "me" goes into the owner's space.

use std::collections::{BTreeMap, BTreeSet};

/// What the owner says a group is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tag {
    /// About the owner: import it.
    Me,
    /// About someone else (named): never into the owner's space.
    Other(String),
    /// Fiction: never imported.
    RolePlay,
}

impl Tag {
    /// Parse `me`, `other:<name>` (or `other`), `roleplay` / `role-play`.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        match s.to_lowercase().as_str() {
            "me" | "mine" | "self" => Some(Tag::Me),
            "roleplay" | "role-play" | "fiction" => Some(Tag::RolePlay),
            "other" => Some(Tag::Other(String::new())),
            _ => s
                .split_once(':')
                .filter(|(k, _)| k.eq_ignore_ascii_case("other"))
                .map(|(_, n)| Tag::Other(n.trim().chars().take(64).collect())),
        }
    }
}

/// Identity slots read from a fact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slots {
    /// Normalized employer names.
    pub employers: BTreeSet<String>,
    /// Profession heads (`engineer`, `nurse`, …).
    pub professions: BTreeSet<String>,
}

/// Professions recognised as the head of "a(n) …" / "works as …".
const PROFESSIONS: &[&str] = &[
    "engineer",
    "developer",
    "programmer",
    "nurse",
    "doctor",
    "physician",
    "surgeon",
    "teacher",
    "lawyer",
    "attorney",
    "designer",
    "architect",
    "accountant",
    "analyst",
    "scientist",
    "student",
    "manager",
    "consultant",
    "researcher",
    "writer",
    "journalist",
    "chef",
    "cook",
    "pharmacist",
    "dentist",
    "photographer",
    "electrician",
    "plumber",
    "mechanic",
    "pilot",
    "professor",
    "lecturer",
    "founder",
    "ceo",
    "cto",
    "economist",
    "translator",
    "therapist",
    "psychologist",
    "veterinarian",
    "vet",
    "paramedic",
    "firefighter",
    "officer",
    "soldier",
    "musician",
    "artist",
    "actor",
    "farmer",
    "carpenter",
    "driver",
    "salesperson",
    "recruiter",
    "librarian",
    "midwife",
    "biologist",
    "chemist",
    "physicist",
    "mathematician",
    "banker",
    "trader",
    "entrepreneur",
    "freelancer",
    "barista",
    "waiter",
    "waitress",
    "cashier",
];

const STOP_AFTER: &[&str] = &[
    "as", "in", "since", "and", "where", "for", "on", "with", "but", "who", "which", "from",
    "while", "doing", "near", "during", "because", "so", "to", "at", "the", "a", "an",
];

fn words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '&' && c != '\'')
                .to_owned()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// The subject is the owner (first person, "the user", or the profile name) — not "my wife".
fn about_subject(w: &[String], i: usize, names: &BTreeSet<String>) -> bool {
    let before: Vec<String> = w[..i].iter().map(|x| x.to_lowercase()).collect();
    match before.as_slice() {
        [s] => s == "i" || s == "i'm" || names.contains(s),
        [a, b] => (a == "the" && b == "user") || names.contains(a),
        [] => true, // "Works at Acme." (memories prose, subject omitted)
        _ => false,
    }
}

fn employer_after(w: &[String], j: usize) -> Option<String> {
    let mut out = Vec::new();
    for x in w.iter().skip(j) {
        let l = x.to_lowercase();
        if out.is_empty() && matches!(l.as_str(), "the" | "a" | "an") {
            continue;
        }
        if STOP_AFTER.contains(&l.as_str()) || out.len() == 4 {
            break;
        }
        // Employers are names: capitalised (or all-caps / digits).
        if !x
            .chars()
            .next()
            .is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
        {
            break;
        }
        out.push(l);
    }
    (!out.is_empty()).then(|| out.join(" "))
}

fn profession_after(w: &[String], j: usize) -> Option<String> {
    let mut k = j;
    if w.get(k)
        .is_some_and(|x| matches!(x.to_lowercase().as_str(), "a" | "an" | "the"))
    {
        k += 1;
    }
    // Head = the first profession word within three words.
    w.iter()
        .skip(k)
        .take(3)
        .map(|x| x.to_lowercase())
        .take_while(|x| !STOP_AFTER.contains(&x.as_str()) || PROFESSIONS.contains(&x.as_str()))
        .find(|x| {
            PROFESSIONS.contains(&x.trim_end_matches('s')) || PROFESSIONS.contains(&x.as_str())
        })
        .map(|x| {
            if PROFESSIONS.contains(&x.as_str()) {
                x
            } else {
                x.trim_end_matches('s').to_owned()
            }
        })
}

/// Identity slots of one fact. `names` are the profile's name tokens (lowercase).
pub fn slots(text: &str, names: &BTreeSet<String>) -> Slots {
    let w = words(text);
    let mut s = Slots::default();
    for (i, x) in w.iter().enumerate() {
        let l = x.to_lowercase();
        let next = w.get(i + 1).map(|n| n.to_lowercase());
        let works = matches!(l.as_str(), "work" | "works" | "worked" | "working");
        if works && matches!(next.as_deref(), Some("at" | "for")) && about_subject(&w, i, names) {
            if let Some(e) = employer_after(&w, i + 2) {
                s.employers.insert(e);
            }
        }
        if works && next.as_deref() == Some("as") && about_subject(&w, i, names) {
            if let Some(p) = profession_after(&w, i + 2) {
                s.professions.insert(p);
            }
        }
        if matches!(l.as_str(), "am" | "is" | "i'm") {
            let at = if l == "i'm" { i + 1 } else { i };
            let subj_ok = if l == "i'm" {
                i == 0 || about_subject(&w, i, names)
            } else {
                about_subject(&w, i, names)
            };
            if subj_ok
                && w.get(at + usize::from(l != "i'm"))
                    .is_some_and(|a| matches!(a.to_lowercase().as_str(), "a" | "an"))
            {
                let from = at + usize::from(l != "i'm");
                if let Some(p) = profession_after(&w, from) {
                    s.professions.insert(p.clone());
                    // "… is a nurse at Hospital Cruces": the employer too.
                    if let Some(pos) = w
                        .iter()
                        .skip(from)
                        .position(|y| y.eq_ignore_ascii_case("at"))
                    {
                        if let Some(e) = employer_after(&w, from + pos + 1) {
                            s.employers.insert(e);
                        }
                    }
                }
            }
        }
    }
    s
}

/// The profile's name tokens: the most frequent capitalised first word of memories facts
/// (Claude's summary names the person), plus its possessive.
pub fn profile_names<'a>(memories_facts: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for f in memories_facts {
        if let Some(first) = f.split_whitespace().next() {
            let n = first.trim_end_matches("'s").trim_end_matches('’');
            let skip = [
                "The", "They", "He", "She", "I", "My", "Their", "His", "Her", "User",
            ];
            if n.chars().next().is_some_and(char::is_uppercase) && !skip.contains(&n) {
                *count.entry(n.to_lowercase()).or_default() += 1;
            }
        }
    }
    let mut v: Vec<(String, usize)> = count.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    v.into_iter()
        .take(1)
        .filter(|(_, n)| *n >= 2)
        .map(|(n, _)| n)
        .collect()
}

/// Facts of a memories file that are about another named person who has a job there (a
/// shared account, a partner's employer): per fact, that person's name (SPEC-08 acceptance 3).
/// The subject must be a bare name other than the profile name ("Mikel works as a nurse…");
/// "Her daughter Ane…" and "Nora's dentist…" stay the owner's. These facts go to the
/// attribution path instead of straight into the owner's space.
pub fn memories_others(facts: &[&str]) -> Vec<Option<String>> {
    let names = profile_names(facts.iter().copied());
    let about: Vec<Option<String>> = facts
        .iter()
        .map(|f| {
            let subj = super::gate::subject(f)?;
            let first = subj.split_whitespace().next()?;
            if !first.chars().next().is_some_and(char::is_uppercase) {
                return None;
            }
            let ps = super::gate::persons(&subj);
            let [p] = ps.as_slice() else {
                return None;
            };
            let head = p.split(' ').next()?;
            let first_key = super::gate::fold(first.trim_end_matches("'s").trim_end_matches("’s"));
            (first_key == head && !names.contains(head) && !first.ends_with("'s"))
                .then(|| head.to_owned())
        })
        .collect();
    let has_job = |f: &str| {
        let w = words(f);
        w.iter().any(|x| {
            let l = x.to_lowercase();
            matches!(
                l.as_str(),
                "works" | "worked" | "working" | "employed" | "trabaja" | "trabajaba"
            ) || PROFESSIONS.contains(&l.as_str())
        })
    };
    let with_job: BTreeSet<&String> = facts
        .iter()
        .zip(&about)
        .filter(|(f, a)| a.is_some() && has_job(f))
        .filter_map(|(_, a)| a.as_ref())
        .collect();
    about
        .iter()
        .map(|a| a.as_ref().filter(|p| with_job.contains(p)).cloned())
        .collect()
}

/// A group of candidates from one origin.
#[derive(Clone, Debug)]
pub struct Group<'a> {
    /// `origin_ref` (conversation id, `memories/<id>`).
    pub origin: String,
    /// True for a memories file (the profile).
    pub is_memories: bool,
    /// The facts' texts.
    pub facts: Vec<&'a str>,
}

/// A group flagged "possibly more than one person".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flag {
    /// The group's origin.
    pub origin: String,
    /// Why, e.g. `works at globex (elsewhere: acme robotics)`.
    pub reasons: Vec<String>,
}

fn describe(kind: &str, mine: &BTreeSet<String>, others: &BTreeSet<String>) -> String {
    let m: Vec<&str> = mine.iter().map(String::as_str).collect();
    let o: Vec<&str> = others.iter().map(String::as_str).collect();
    if o.is_empty() {
        format!("{kind} {} in the same place", m.join(" and "))
    } else {
        format!("{kind} {} (elsewhere: {})", m.join(", "), o.join(", "))
    }
}

/// Detect incompatible identity facts. Returns flags in group order.
pub fn detect(groups: &[Group<'_>]) -> Vec<Flag> {
    let names = profile_names(
        groups
            .iter()
            .filter(|g| g.is_memories)
            .flat_map(|g| g.facts.iter().copied()),
    );
    let per: Vec<Slots> = groups
        .iter()
        .map(|g| {
            let mut s = Slots::default();
            for f in &g.facts {
                let x = slots(f, &names);
                s.employers.extend(x.employers);
                s.professions.extend(x.professions);
            }
            s
        })
        .collect();
    // The owner profile per slot: the memories files' values, else the most common value.
    let profile = |pick: fn(&Slots) -> &BTreeSet<String>| -> BTreeSet<String> {
        let from_memories: BTreeSet<String> = groups
            .iter()
            .zip(&per)
            .filter(|(g, _)| g.is_memories)
            .flat_map(|(_, s)| pick(s).iter().cloned())
            .collect();
        if !from_memories.is_empty() {
            return from_memories;
        }
        let mut count: BTreeMap<&String, usize> = BTreeMap::new();
        for s in &per {
            for v in pick(s) {
                *count.entry(v).or_default() += 1;
            }
        }
        let max = count.values().copied().max().unwrap_or(0);
        let top: Vec<&String> = count
            .iter()
            .filter(|(_, n)| **n == max)
            .map(|(v, _)| *v)
            .collect();
        // A tie between different values has no majority: nothing is the profile.
        if top.len() == 1 {
            top.into_iter().cloned().collect()
        } else {
            BTreeSet::new()
        }
    };
    let emp = profile(|s| &s.employers);
    let prof = profile(|s| &s.professions);
    let all_emp: BTreeSet<String> = per
        .iter()
        .flat_map(|s| s.employers.iter().cloned())
        .collect();
    let all_prof: BTreeSet<String> = per
        .iter()
        .flat_map(|s| s.professions.iter().cloned())
        .collect();

    let mut flags = Vec::new();
    for (g, s) in groups.iter().zip(&per) {
        // A memories file is about its document subject, presumed the owner (SPEC-08 review
        // D): never flagged. Other named people in it are separate groups (`memories_others`).
        if g.is_memories {
            continue;
        }
        let mut reasons = Vec::new();
        for (kind, mine, prof_set, all) in [
            ("works at", &s.employers, &emp, &all_emp),
            ("is a", &s.professions, &prof, &all_prof),
        ] {
            if mine.len() > 1 {
                reasons.push(describe(kind, mine, &BTreeSet::new()));
                continue;
            }
            let conflict = if g.is_memories {
                false
            } else if prof_set.is_empty() {
                // No profile: any disagreement between groups flags both sides.
                all.len() > 1 && !mine.is_empty()
            } else {
                mine.iter().any(|v| !prof_set.contains(v))
            };
            if conflict {
                let others: BTreeSet<String> =
                    all.iter().filter(|v| !mine.contains(*v)).cloned().collect();
                reasons.push(describe(kind, mine, &others));
            }
        }
        if !reasons.is_empty() {
            flags.push(Flag {
                origin: g.origin.clone(),
                reasons,
            });
        }
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> BTreeSet<String> {
        ["alex".to_owned()].into_iter().collect()
    }

    #[test]
    fn identity_slots() {
        let s = slots(
            "Alex is a software engineer at Acme Robotics in Bilbao",
            &names(),
        );
        assert_eq!(s.professions, ["engineer".to_owned()].into_iter().collect());
        assert_eq!(
            s.employers,
            ["acme robotics".to_owned()].into_iter().collect()
        );
        let s = slots("I work at Hospital Cruces", &names());
        assert!(s.employers.contains("hospital cruces"));
        let s = slots("I'm a nurse and I work night shifts", &names());
        assert!(s.professions.contains("nurse"));
        let s = slots("My wife works at Globex", &names());
        assert!(s.employers.is_empty(), "someone else's job is not identity");
        let s = slots("I work for the money", &names());
        assert!(s.employers.is_empty(), "not a name");
        assert_eq!(Tag::parse("other:Sam"), Some(Tag::Other("Sam".into())));
        assert_eq!(Tag::parse("ROLEPLAY"), Some(Tag::RolePlay));
        assert_eq!(Tag::parse("me"), Some(Tag::Me));
        assert_eq!(Tag::parse("x"), None);
    }

    #[test]
    fn flags_groups_that_contradict_the_profile() {
        let g = |o: &str, m: bool, f: &[&'static str]| Group {
            origin: o.into(),
            is_memories: m,
            facts: f.to_vec(),
        };
        let groups = [
            g(
                "memories/1",
                true,
                &[
                    "Alex is a software engineer at Acme Robotics",
                    "Alex lives in Bilbao",
                ],
            ),
            g(
                "c-ok",
                false,
                &["I work at Acme Robotics", "I prefer dark mode"],
            ),
            g(
                "c-mixed",
                false,
                &["I'm a nurse at Hospital Cruces", "I work night shifts"],
            ),
            g("c-none", false, &["I prefer tea"]),
        ];
        let f = detect(&groups);
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].origin, "c-mixed");
        assert!(f[0].reasons.iter().any(|r| r.contains("nurse")), "{f:?}");
        // Without a memories file, disagreement flags both sides.
        let f = detect(&groups[1..]);
        assert_eq!(
            f.iter().map(|x| x.origin.as_str()).collect::<Vec<_>>(),
            ["c-ok", "c-mixed"]
        );
        // A memories file is never flagged, even with two employers (SPEC-08 review D: its
        // subject is presumed the owner; --tag overrides).
        let f = detect(&[g(
            "memories/2",
            true,
            &["Alex works at Acme", "Alex works at Globex"],
        )]);
        assert!(f.is_empty(), "{f:?}");
    }
}

#[cfg(test)]
mod spec08 {
    use super::memories_others;

    #[test]
    fn another_persons_job_in_a_memories_file_goes_to_attribution() {
        let facts = [
            "Nora is a product designer at Hiru Labs",
            "Nora goes to the gym three times a week",
            "Mikel is Nora's brother and works as a nurse at Hospital Donostia",
            "Mikel lives in Pamplona with his partner and their dog",
            "Her daughter Ane is 7 years old",
            "Nora's dentist is Dr. Arana",
            "Jordan likes jazz",
        ];
        let got = memories_others(&facts);
        assert_eq!(
            got,
            [
                None,
                None,
                Some("mikel".into()),
                Some("mikel".into()),
                None,
                None,
                None
            ]
        );
    }
}
