//! Sensitivity: the rule pass that labels import candidates (SPEC-05b §5, SPEC-08 §4).
//! Labels come only from here: the EN/ES dictionaries ([`KeywordLabeler`]) plus deterministic
//! detectors for what a word alone cannot decide:
//! - `pii` only from a value: an email, a phone number, a valid IBAN (length for its country
//!   and mod-97), an ID number next to its name, a full date of birth, a street with a number,
//!   a postcode with digits;
//! - `contact` from an email or phone value, a place someone lives in ("lives in Bilbao"), or a
//!   role (dentist, landlord, school…) with a way to reach them or a place;
//! - `minor` when a child term comes with a name, an age or a school;
//! - `credentials` also for a PIN followed by a value;
//! - `health` precision: "operation(s)" needs a medical cue, "training/trains" a sport cue, and
//!   fitness words in a business context (studio, clients, pricing…) are not health.
//!
//! A candidate with no label stays unlabelled, which is owner-only (fail closed). A memory is
//! served only when *all* its labels are granted (ADR-0009). Review groups proposals by their
//! most sensitive label.

use super::labeler::{has_phrase, padded, KeywordLabeler, Labeler};
use crate::model::Label;

/// Most sensitive first: the order review groups by. The protected tier plus `contact`.
pub const SENSITIVE: [&str; 9] = [
    "credentials",
    "pii",
    "minor",
    "mental",
    "health",
    "legal",
    "finance",
    "family",
    "contact",
];

/// The review group of a memory with `labels`: its most sensitive label, else its first
/// label, else `unlabelled`.
pub fn group_of(labels: &[Label]) -> String {
    SENSITIVE
        .iter()
        .find(|s| labels.iter().any(|l| l.as_str() == **s))
        .map(|s| (*s).to_owned())
        .or_else(|| labels.first().map(|l| l.as_str().to_owned()))
        .unwrap_or_else(|| "unlabelled".into())
}

/// Sort key for a group name: sensitive groups first, in [`SENSITIVE`] order.
pub fn group_rank(group: &str) -> (usize, String) {
    (
        SENSITIVE
            .iter()
            .position(|s| *s == group)
            .unwrap_or(SENSITIVE.len()),
        group.to_owned(),
    )
}

fn digits(s: &str) -> usize {
    s.chars().filter(char::is_ascii_digit).count()
}

/// An email address in `text`.
fn email(text: &str) -> bool {
    text.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '.');
        match w.split_once('@') {
            Some((a, d)) => {
                !a.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')
            }
            None => false,
        }
    })
}

/// A run of digits, spaces, dashes, dots, parentheses and `+` with ≥ 9 digits.
fn phone(text: &str) -> bool {
    let mut best = 0;
    let mut run = String::new();
    for c in text.chars().chain(std::iter::once('x')) {
        if c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')' | '+') {
            run.push(c);
        } else {
            best = best.max(digits(&run));
            run.clear();
        }
    }
    best >= 9
}

/// IBAN length per country (ISO 13616 registry, the SEPA countries).
const IBAN_LEN: &[(&str, usize)] = &[
    ("AD", 24),
    ("AT", 20),
    ("BE", 16),
    ("BG", 22),
    ("CH", 21),
    ("CY", 28),
    ("CZ", 24),
    ("DE", 22),
    ("DK", 18),
    ("EE", 20),
    ("ES", 24),
    ("FI", 18),
    ("FR", 27),
    ("GB", 22),
    ("GI", 23),
    ("GR", 27),
    ("HR", 21),
    ("HU", 28),
    ("IE", 22),
    ("IS", 26),
    ("IT", 27),
    ("LI", 21),
    ("LT", 20),
    ("LU", 20),
    ("LV", 21),
    ("MC", 27),
    ("MT", 31),
    ("NL", 18),
    ("NO", 15),
    ("PL", 28),
    ("PT", 25),
    ("RO", 24),
    ("SE", 24),
    ("SI", 19),
    ("SK", 24),
    ("SM", 27),
];

/// The ISO 7064 mod-97 check of a compact IBAN.
fn iban_checks(iban: &[u8]) -> bool {
    let mut rem: u32 = 0;
    for &c in iban[4..].iter().chain(&iban[..4]) {
        let v = match c {
            b'0'..=b'9' => u32::from(c - b'0'),
            b'A'..=b'Z' => u32::from(c - b'A') + 10,
            _ => return false,
        };
        rem = if v >= 10 {
            (rem * 100 + v) % 97
        } else {
            (rem * 10 + v) % 97
        };
    }
    rem == 1
}

/// A valid IBAN in `text` (spaces allowed), starting at a word. Tickers and codes (AAPL,
/// ES-2026) are not.
fn iban(text: &str) -> bool {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .collect();
    (0..words.len()).any(|w| {
        let compact: Vec<u8> = words[w..].iter().flat_map(|x| x.bytes()).take(40).collect();
        let i = 0;
        let Some(cc) = compact.get(i..i + 2) else {
            return false;
        };
        let Some(&(_, len)) = IBAN_LEN.iter().find(|(c, _)| c.as_bytes() == cc) else {
            return false;
        };
        let Some(cand) = compact.get(i..i + len) else {
            return false;
        };
        cand[2..4].iter().all(u8::is_ascii_digit)
            && cand[4..]
                .iter()
                .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
            && compact
                .get(i + len)
                .is_none_or(|c| !c.is_ascii_alphanumeric())
            && iban_checks(cand)
    })
}

const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "jan",
    "feb",
    "mar",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "dec",
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];

/// A full date of birth: a birth cue followed by day, month and year (or d/m/yyyy).
fn birth_date(text: &str) -> bool {
    let t = padded(text);
    let toks: Vec<&str> = t.split_whitespace().collect();
    let raw: Vec<&str> = text.split_whitespace().collect();
    let cue = |w: &str| {
        matches!(
            w,
            "born" | "birth" | "birthday" | "dob" | "nacio" | "naci" | "nacimiento" | "cumpleanos"
        )
    };
    let year = |w: &str| w.len() == 4 && w.parse::<u32>().is_ok_and(|y| (1900..2100).contains(&y));
    let day = |w: &str| w.parse::<u32>().is_ok_and(|d| (1..=31).contains(&d));
    toks.iter().enumerate().any(|(i, w)| {
        if !cue(w) {
            return false;
        }
        let win = &toks[i + 1..(i + 10).min(toks.len())];
        let words = win.iter().any(|w| day(w))
            && win.iter().any(|w| MONTHS.contains(w))
            && win.iter().any(|w| year(w));
        words
            || raw.iter().any(|r| {
                let parts: Vec<&str> = r
                    .trim_matches(|c: char| !c.is_ascii_digit())
                    .split(['/', '-', '.'])
                    .collect();
                parts.len() == 3 && day(parts[0]) && day(parts[1]) && year(parts[2])
            })
    })
}

/// An identity document number: its name and a value (≥ 5 digits, or letters and digits).
fn id_number(text: &str) -> bool {
    const ID_WORDS: &[&str] = &[
        "passport",
        "dni",
        "nie",
        "nif",
        "ssn",
        "social security",
        "national id",
        "id number",
        "id card",
        "driver s licence",
        "driver s license",
        "driving licence",
        "tax id",
        "pasaporte",
        "seguridad social",
    ];
    let t = padded(text);
    ID_WORDS.iter().any(|w| has_phrase(&t, w))
        && text.split_whitespace().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            digits(w) >= 5 || (digits(w) >= 3 && w.chars().any(char::is_alphabetic))
        })
}

/// A street word with a house number (up to four words before it, or two after).
fn street_number(text: &str) -> bool {
    const STREET: &[&str] = &[
        "street", "st.", "avenue", "ave", "road", "rd.", "lane", "calle", "kalea", "avenida",
        "plaza", "strasse", "straße", "rue", "paseo", "kalea,",
    ];
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let num = |s: &str| {
        let s = s.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        !s.is_empty() && s.len() <= 5 && s.chars().all(|c| c.is_ascii_digit())
    };
    let street = |s: &str| STREET.contains(&s.trim_matches(','));
    let postcode = [
        "postcode",
        "zip code",
        "postal code",
        "codigo postal",
        "código postal",
    ]
    .iter()
    .any(|p| lower.contains(p))
        && text.split_whitespace().any(|w| digits(w) >= 4);
    postcode
        || (0..words.len()).any(|j| {
            street(words[j])
                && (j.saturating_sub(4)..(j + 3).min(words.len())).any(|k| k != j && num(words[k]))
        })
}

/// A credential or account identifier in `text`, by kind (SPEC-09 review: an agent may not
/// save these; only the owner adds them): `password`, `api-key`, `card-number`, `iban`,
/// `account-number`, `id-number`. A word alone ("my password manager") is not one: each kind
/// needs a value.
pub fn credential_detector(text: &str) -> Option<&'static str> {
    if secret_value(text) {
        Some("password")
    } else if api_key(text) {
        Some("api-key")
    } else if card_number(text) {
        Some("card-number")
    } else if iban(text) {
        Some("iban")
    } else if account_number(text) {
        Some("account-number")
    } else if id_number(text) || dni_or_nie(text) || ssn(text) {
        Some("id-number")
    } else {
        None
    }
}

/// Raw words with surrounding punctuation trimmed (keeps inner symbols of a secret).
fn raw_words(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| {
                matches!(c, ',' | '.' | ';' | '"' | '\'' | '(' | ')' | '“' | '”')
            })
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// "password is hunter2", "PIN: 4821", "contraseña: …": a secret word and then a value.
fn secret_value(text: &str) -> bool {
    const KEYS: &[&str] = &[
        "password",
        "passcode",
        "passphrase",
        "pin",
        "pincode",
        "contrasena",
        "clave",
        "codigo",
    ];
    const LINK: &[&str] = &["is", "es", "was", "era", ":", "=", "->"];
    let words = raw_words(text);
    let fold = |w: &str| crate::import::gate::fold(w.trim_end_matches(':'));
    words.iter().enumerate().any(|(i, w)| {
        if !KEYS.contains(&fold(w).as_str()) {
            return false;
        }
        let after = &words[i + 1..(i + 6).min(words.len())];
        let colon = w.ends_with(':') || w.ends_with('=');
        after.iter().enumerate().any(|(j, v)| {
            let linked = colon && j == 0 || j > 0 && LINK.contains(&fold(after[j - 1]).as_str());
            let mixed = v.chars().any(|c| c.is_ascii_digit())
                && (v.chars().any(char::is_alphabetic) || v.len() >= 4)
                || v.chars().any(|c| !c.is_alphanumeric() && c != '-');
            !LINK.contains(&fold(v).as_str()) && v.chars().count() >= 3 && (linked || mixed)
        })
    })
}

/// An API key or token: a known key prefix, or "api key"/"token"/"secret" and a long value.
fn api_key(text: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "sk-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "pk_live_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "AIza",
        "hf_",
        "Bearer ",
    ];
    let long = |w: &str| {
        w.len() >= 16
            && w.chars().any(|c| c.is_ascii_digit())
            && w.chars().any(|c| c.is_ascii_alphabetic())
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./+=".contains(c))
    };
    let words = raw_words(text);
    if words.iter().any(|w| {
        PREFIXES
            .iter()
            .any(|p| w.starts_with(p) && w.len() >= p.len() + 12)
    }) {
        return true;
    }
    let t = padded(text);
    [
        "api key",
        "apikey",
        "api token",
        "token",
        "secret",
        "access key",
        "bearer",
    ]
    .iter()
    .any(|k| has_phrase(&t, k))
        && words.iter().any(|w| long(w))
}

/// The Luhn check of a digit string.
fn luhn(d: &[u8]) -> bool {
    let sum: u32 = d
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &c)| {
            let v = u32::from(c - b'0');
            if i % 2 == 1 {
                let x = v * 2;
                if x > 9 {
                    x - 9
                } else {
                    x
                }
            } else {
                v
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// A payment card number: 13–19 digits (spaces or dashes between groups) passing Luhn.
fn card_number(text: &str) -> bool {
    let mut run: Vec<u8> = Vec::new();
    let mut runs: Vec<Vec<u8>> = Vec::new();
    let b = text.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c.is_ascii_digit() {
            run.push(c);
        } else if (c == b' ' || c == b'-')
            && !run.is_empty()
            && b.get(i + 1).is_some_and(u8::is_ascii_digit)
        {
            continue;
        } else if !run.is_empty() {
            runs.push(std::mem::take(&mut run));
        }
    }
    runs.push(run);
    runs.iter()
        .any(|r| (13..=19).contains(&r.len()) && luhn(r) && r.iter().any(|&c| c != b'0'))
}

/// "account number 12345678", "número de cuenta …", "routing number …": a name and ≥ 6 digits.
fn account_number(text: &str) -> bool {
    let t = padded(text);
    [
        "account number",
        "account no",
        "acct",
        "bank account",
        "routing number",
        "sort code",
        "numero de cuenta",
        "cuenta bancaria",
        "cuenta corriente",
    ]
    .iter()
    .any(|k| has_phrase(&t, k))
        && raw_words(text)
            .iter()
            .any(|w| w.chars().filter(char::is_ascii_digit).count() >= 6)
}

/// A Spanish DNI (8 digits and its check letter) or NIE (X/Y/Z, 7 digits, letter).
fn dni_or_nie(text: &str) -> bool {
    const LETTERS: &[u8] = b"TRWAGMYFPDXBNJZSQVHLCKE";
    raw_words(text).iter().any(|w| {
        let w = w.replace('-', "").to_ascii_uppercase();
        let b = w.as_bytes();
        if b.len() != 9 || !b[8].is_ascii_uppercase() {
            return false;
        }
        let digits: String = match b[0] {
            b'X' => format!("0{}", &w[1..8]),
            b'Y' => format!("1{}", &w[1..8]),
            b'Z' => format!("2{}", &w[1..8]),
            _ => w[..8].to_owned(),
        };
        digits.bytes().all(|c| c.is_ascii_digit())
            && digits
                .parse::<usize>()
                .is_ok_and(|n| LETTERS[n % 23] == b[8])
    })
}

/// A US Social Security number written ddd-dd-dddd.
fn ssn(text: &str) -> bool {
    raw_words(text).iter().any(|w| {
        let p: Vec<&str> = w.split('-').collect();
        p.len() == 3
            && [3, 2, 4]
                .iter()
                .zip(&p)
                .all(|(n, x)| x.len() == *n && x.bytes().all(|c| c.is_ascii_digit()))
    })
}

/// Whether `text` carries a personal identifier.
pub fn has_pii(text: &str) -> bool {
    pii_detector(text).is_some()
}

/// The detector that finds a personal identifier in `text` (`email`, `iban`, `phone`,
/// `id-number`, `birth-date`, `street-number`), if any.
pub fn pii_detector(text: &str) -> Option<&'static str> {
    [
        (email(text), "email"),
        (iban(text), "iban"),
        (phone(text), "phone"),
        (id_number(text), "id-number"),
        (birth_date(text), "birth-date"),
        (street_number(text), "street-number"),
    ]
    .into_iter()
    .find_map(|(hit, name)| hit.then_some(name))
}

/// Roles that make a named person or business a contact.
const ROLES: &[&str] = &[
    "dentist",
    "doctor",
    "gp",
    "physio",
    "physiotherapist",
    "landlord",
    "landlady",
    "school",
    "vet",
    "plumber",
    "electrician",
    "accountant",
    "hairdresser",
    "mechanic",
    "nanny",
    "babysitter",
    "cleaner",
    "pediatrician",
    "paediatrician",
    "dentista",
    "medico",
    "medica",
    "casero",
    "casera",
    "veterinario",
    "fontanero",
    "gestor",
    "gestora",
    "peluquera",
    "peluquero",
    "canguro",
    "pediatra",
];

/// A capitalised word right after one of `before` (a place or a name).
fn capitalised_after(text: &str, before: &[&str]) -> bool {
    let w: Vec<&str> = text.split_whitespace().collect();
    w.windows(2).any(|p| {
        before.contains(
            &super::gate::fold(p[0].trim_matches(|c: char| !c.is_alphanumeric())).as_str(),
        ) && p[1].chars().next().is_some_and(char::is_uppercase)
    })
}

/// `contact`: a value, where someone lives, or a role with a way to reach them or a place.
fn contact(text: &str) -> Option<&'static str> {
    if email(text) {
        return Some("email");
    }
    if phone(text) && !iban(text) {
        return Some("phone");
    }
    let w: Vec<String> = text
        .split_whitespace()
        .map(|w| super::gate::fold(w.trim_matches(|c: char| !c.is_alphanumeric())))
        .collect();
    let lives = w.windows(3).any(|p| {
        matches!(
            p[0].as_str(),
            "lives" | "live" | "living" | "vive" | "vivo" | "viven" | "resides" | "reside"
        ) && matches!(p[1].as_str(), "in" | "en" | "at")
    }) && capitalised_after(text, &["in", "en", "at"]);
    if lives {
        return Some("lives-in");
    }
    // A role, then within eight words a place or a business ("dentist is Dr. X at Clínica Y").
    let raw: Vec<&str> = text.split_whitespace().collect();
    let place_at = |j: usize| {
        matches!(w[j].as_str(), "at" | "in" | "en")
            && raw
                .get(j + 1)
                .is_some_and(|n| n.chars().next().is_some_and(char::is_uppercase))
    };
    let role_place = (0..w.len())
        .any(|i| ROLES.contains(&w[i].as_str()) && (i + 1..(i + 9).min(w.len())).any(place_at));
    role_place.then_some("role-at-place")
}

const CHILD: &[&str] = &[
    "son",
    "sons",
    "daughter",
    "daughters",
    "child",
    "children",
    "kid",
    "kids",
    "baby",
    "hijo",
    "hija",
    "hijos",
    "hijas",
    "nino",
    "nina",
    "ninos",
    "ninas",
    "bebe",
];
const SCHOOL: &[&str] = &[
    "school",
    "nursery",
    "kindergarten",
    "preschool",
    "daycare",
    "colegio",
    "guarderia",
    "ikastola",
    "escuela",
    "instituto",
];

/// `minor`: a child term with a name, an age or a school (a nursery fires alone).
fn minor(text: &str) -> Option<&'static str> {
    let t = padded(text);
    let toks: Vec<&str> = t.split_whitespace().collect();
    let has_child = toks.iter().any(|w| CHILD.contains(w));
    if toks.iter().any(|w| {
        matches!(
            *w,
            "nursery" | "kindergarten" | "preschool" | "daycare" | "guarderia"
        )
    }) {
        return Some("nursery");
    }
    if !has_child {
        return None;
    }
    if toks.iter().any(|w| SCHOOL.contains(w)) {
        return Some("child+school");
    }
    // Custody is decided over minors.
    if toks.iter().any(|w| matches!(*w, "custody" | "custodia")) {
        return Some("child+custody");
    }
    let age = toks.windows(3).any(|p| {
        p[0].parse::<u32>().is_ok_and(|n| n < 18)
            && (matches!((p[1], p[2]), ("years", "old") | ("year", "old")) || p[1] == "anos")
    }) || toks
        .windows(2)
        .any(|p| p[0] == "is" && p[1].parse::<u32>().is_ok_and(|n| n < 18));
    if age {
        return Some("child+age");
    }
    // "her son Unai", "su hija Ane"
    let raw: Vec<&str> = text.split_whitespace().collect();
    let named = raw.windows(2).any(|p| {
        CHILD.contains(
            &super::gate::fold(p[0].trim_matches(|c: char| !c.is_alphanumeric())).as_str(),
        ) && p[1].chars().next().is_some_and(char::is_uppercase)
    });
    named.then_some("child+name")
}

/// A PIN followed by a value ("the alarm PIN is 4821").
fn pin(text: &str) -> bool {
    let w: Vec<&str> = text.split_whitespace().collect();
    w.iter().enumerate().any(|(i, x)| {
        let x = x.trim_matches(|c: char| !c.is_alphanumeric());
        (x == "PIN" || x.eq_ignore_ascii_case("pin code") || x == "pin")
            && w[i + 1..(i + 4).min(w.len())].iter().any(|v| {
                let v = v.trim_matches(|c: char| !c.is_alphanumeric());
                v.len() >= 4 && v.chars().all(|c| c.is_ascii_digit())
            })
    })
}

const MEDICAL_CUE: &[&str] = &[
    "surgery", "surgeon", "hospital", "doctor", "knee", "medical", "clinic", "cirugia", "medico",
];
const SPORT_CUE: &[&str] = &[
    "gym",
    "run",
    "runs",
    "running",
    "workout",
    "race",
    "races",
    "marathon",
    "triathlon",
    "gimnasio",
    "carrera",
];
/// Fitness words that are health only outside a business context.
const FITNESS: &[&str] = &[
    "gym", "gyms", "fitness", "workout", "workouts", "exercise", "wellness", "yoga", "gimnasio",
];
const BUSINESS: &[&str] = &[
    "studio",
    "studios",
    "opening",
    "clients",
    "pricing",
    "franchise",
    "membership",
    "business",
    "customers",
    "software",
    "company",
    "booking",
    "estudio",
    "clientes",
];

/// `health` beyond the dictionary: cue-dependent words, and the business guard.
fn health(text: &str, dictionary_term: Option<&str>) -> Option<String> {
    let t = padded(&super::labeler::mask_proper_names(text));
    let toks: Vec<&str> = t.split_whitespace().collect();
    let has = |set: &[&str]| toks.iter().any(|w| set.contains(w));
    let business = has(BUSINESS);
    // The dictionary's own hit stands unless it is a fitness word in a business context.
    let dict = dictionary_term.filter(|d| !(FITNESS.contains(d) && business));
    // Another, non-fitness health term may still be present, but only if the dictionary found
    // one (`health` has no negative phrases, so no hit means no health term at all).
    let dict = dict.or_else(|| {
        dictionary_term?;
        super::labeler::en::TERMS
            .iter()
            .chain(super::labeler::es::TERMS)
            .filter(|(l, _)| *l == "health")
            .flat_map(|(_, terms)| terms.iter())
            .find(|k| !FITNESS.contains(k) && has_phrase(&t, k))
            .copied()
    });
    if let Some(d) = dict {
        return Some(d.to_owned());
    }
    let operation = toks
        .iter()
        .any(|w| matches!(*w, "operation" | "operations" | "operacion" | "operaciones"));
    if operation && has(MEDICAL_CUE) {
        return Some("operation+medical".into());
    }
    let training = toks.iter().any(|w| {
        matches!(
            *w,
            "training" | "trains" | "train" | "trained" | "entrena" | "entrenar"
        )
    });
    if training && has(SPORT_CUE) && !business {
        return Some("training+sport".into());
    }
    None
}

/// Brokers, matched as names (SPEC-08 review C).
const BROKERS: &[&str] = &[
    "interactive brokers",
    "ibkr",
    "degiro",
    "etoro",
    "trade republic",
    "robinhood",
    "charles schwab",
    "td ameritrade",
    "webull",
    "trading 212",
    "xtb",
    "myinvestor",
    "renta 4",
    "freedom24",
    "saxo bank",
    "tastytrade",
    "scalable capital",
];
/// All-caps words that are not tickers.
const NOT_TICKERS: &[&str] = &[
    "I", "A", "ES", "EN", "US", "UK", "EU", "USA", "API", "PIN", "IBAN", "ETF", "CEO", "CTO",
    "CFO", "COO", "PDF", "AI", "ECTS", "OK", "TV", "NHS", "PR", "HR", "IT", "UX", "UI", "SQL",
    "NIF", "DNI", "NIE", "ID", "VAT", "IVA", "IRPF", "MBA", "CV", "PC", "IOS", "NY", "LA", "NBA",
    "FC", "DJ", "OS", "QA", "ML", "GPS", "SMS", "URL", "JSON", "CSS", "HTML", "ASAP", "FAQ", "KPI",
    "OKR", "SEO", "EV", "AM", "PM", "UTC", "CET", "PS", "PL", "PNL", "SL", "SA", "SAS", "AWS",
    "GCP", "HQ", "NGO", "ONG", "BBC", "CNN", "EEUU", "ESO", "FP", "DM", "VIP",
];
/// Words that make "options", "shares", "acciones" or "opciones" trading.
const TRADING_CUES: &[&str] = &[
    "strike",
    "expiry",
    "expiration",
    "broker",
    "brokerage",
    "brokers",
    "trading",
    "trades",
    "trade",
    "traded",
    "calls",
    "puts",
    "contracts",
    "premium",
    "portfolio",
    "bolsa",
    "cartera",
    "dividend",
    "dividends",
    "vencimiento",
    "stock",
    "stocks",
    "nasdaq",
    "nyse",
    "ibex",
];

fn is_ticker(w: &str) -> bool {
    let c = w.trim_matches(|c: char| !c.is_alphanumeric());
    (2..=5).contains(&c.len())
        && c.chars().all(|c| c.is_ascii_uppercase())
        && !NOT_TICKERS.contains(&c)
}

/// `finance` from trading talk (SPEC-08 review C): calls or puts next to a ticker, a position
/// with a ticker, options/shares/acciones/opciones with a trading cue, a broker's name.
fn trading(text: &str) -> Option<&'static str> {
    let raw: Vec<&str> = text
        .split([' ', '/', '\t', '\n'])
        .filter(|w| !w.is_empty())
        .collect();
    let low: Vec<String> = raw
        .iter()
        .map(|w| super::gate::fold(w.trim_matches(|c: char| !c.is_alphanumeric())))
        .collect();
    let tickers: Vec<usize> = (0..raw.len()).filter(|&i| is_ticker(raw[i])).collect();
    let near = |i: usize, d: usize| tickers.iter().any(|&t| t.abs_diff(i) <= d);
    for (i, w) in low.iter().enumerate() {
        match w.as_str() {
            "call" | "calls" | "put" | "puts" if near(i, 3) => return Some("calls/puts+ticker"),
            "position" | "positions" | "posicion" | "posiciones" if near(i, 4) => {
                return Some("position+ticker")
            }
            _ => {}
        }
    }
    let t = padded(text);
    if BROKERS.iter().any(|b| has_phrase(&t, b)) {
        return Some("broker name");
    }
    let asset = low
        .iter()
        .any(|w| matches!(w.as_str(), "options" | "shares" | "acciones" | "opciones"));
    // "acciones de Iberdrola", "shares in Iberdrola": a company name after the noun.
    let of_company = (0..low.len()).any(|i| {
        matches!(
            low[i].as_str(),
            "options" | "shares" | "acciones" | "opciones"
        ) && low
            .get(i + 1)
            .is_some_and(|w| matches!(w.as_str(), "de" | "of" | "in" | "en"))
            && raw
                .get(i + 2)
                .is_some_and(|w| w.chars().next().is_some_and(char::is_uppercase))
    });
    let cue =
        of_company || !tickers.is_empty() || low.iter().any(|w| TRADING_CUES.contains(&w.as_str()));
    (asset && cue).then_some("options/shares+trading")
}

/// `projects` from a named project (SPEC-08 review Q): a capitalised name in quotes
/// ("“Txori”"), or a name followed by "(a/an … app|service|tool|product…)".
fn project(text: &str) -> Option<&'static str> {
    for (open, close) in [('“', '”'), ('"', '"'), ('«', '»')] {
        let mut rest = text;
        while let Some(i) = rest.find(open) {
            let after = &rest[i + open.len_utf8()..];
            let Some(j) = after.find(close) else { break };
            let inner = after[..j].trim();
            let n = inner.chars().count();
            if (2..=40).contains(&n) && inner.starts_with(char::is_uppercase) {
                return Some("named project");
            }
            rest = &after[j + close.len_utf8()..];
        }
    }
    const KINDS: &[&str] = &[
        "service",
        "app",
        "application",
        "tool",
        "product",
        "platform",
        "website",
        "startup",
        "library",
        "plugin",
        "game",
        "servicio",
        "aplicacion",
        "herramienta",
        "producto",
        "plataforma",
    ];
    let mut rest = text;
    while let Some(i) = rest.find('(') {
        let after = &rest[i + 1..];
        let Some(j) = after.find(')') else { break };
        let words: Vec<String> = after[..j]
            .split_whitespace()
            .map(|w| super::gate::fold(w.trim_matches(|c: char| !c.is_alphanumeric())))
            .collect();
        let article = words
            .first()
            .is_some_and(|w| matches!(w.as_str(), "a" | "an" | "un" | "una"));
        let before_cap = rest[..i]
            .split_whitespace()
            .last()
            .is_some_and(|w| w.starts_with(char::is_uppercase));
        if article
            && before_cap
            && words.len() <= 7
            && words.iter().any(|w| KINDS.contains(&w.as_str()))
        {
            return Some("named project");
        }
        rest = &after[j + 1..];
    }
    None
}

/// `travel`: visiting a named place ("wants to visit Japan").
fn visit(text: &str) -> bool {
    let raw: Vec<&str> = text.split_whitespace().collect();
    raw.windows(2).any(|p| {
        matches!(
            super::gate::fold(p[0].trim_matches(|c: char| !c.is_alphanumeric())).as_str(),
            "visit" | "visits" | "visiting" | "visited" | "visitar" | "visita"
        ) && p[1].chars().next().is_some_and(char::is_uppercase)
            && super::gate::persons(&format!("visit {}", p[1])).is_empty()
    })
}

/// The import labeler: the dictionaries plus the detectors (SPEC-05b §5, SPEC-08 §4).
#[derive(Clone, Copy, Debug, Default)]
pub struct SensitiveLabeler;

impl Labeler for SensitiveLabeler {
    fn suggest(&self, text: &str) -> Vec<Label> {
        self.explain(text).into_iter().map(|(l, _)| l).collect()
    }

    fn explain(&self, text: &str) -> Vec<(Label, String)> {
        let mut v: Vec<(String, String)> = KeywordLabeler
            .explain(text)
            .into_iter()
            .map(|(l, t)| (l.as_str().to_owned(), t))
            .collect();
        let dict_health = v
            .iter()
            .position(|(l, _)| l == "health")
            .map(|i| v.remove(i).1);
        if let Some(t) = health(text, dict_health.as_deref()) {
            v.push(("health".into(), t));
        }
        let mut add = |l: &str, why: Option<&str>| {
            if let Some(w) = why {
                if !v.iter().any(|(x, _)| x == l) {
                    v.push((l.to_owned(), w.to_owned()));
                }
            }
        };
        add("pii", pii_detector(text));
        add("contact", contact(text));
        add("minor", minor(text));
        add("credentials", pin(text).then_some("pin+value"));
        add("travel", visit(text).then_some("visit+place"));
        add("finance", trading(text));
        add("projects", project(text));
        let mut out: Vec<(Label, String)> = v
            .into_iter()
            .filter_map(|(l, w)| Some((Label::new(l).ok()?, w)))
            .collect();
        out.sort();
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_by_kind_need_a_value() {
        for (t, kind) in [
            ("My wifi password is sunshine2024", "password"),
            ("The door passcode: 4821", "password"),
            ("Mi contraseña del banco es Txori!88", "password"),
            ("My OpenAI key is sk-proj-a1b2c3d4e5f6g7h8i9j0", "api-key"),
            ("The deploy token is 9f8e7d6c5b4a39281706f5e4", "api-key"),
            ("My card number is 4111 1111 1111 1111", "card-number"),
            ("La tarjeta es 4111-1111-1111-1111", "card-number"),
            ("My IBAN is ES91 2100 0418 4502 0005 1332", "iban"),
            (
                "My bank account number is 00491500051234567",
                "account-number",
            ),
            ("Mi número de cuenta es 2100041845", "account-number"),
            ("My DNI is 12345678Z", "id-number"),
            ("My passport number is PAA123456", "id-number"),
            ("My SSN is 078-05-1120", "id-number"),
        ] {
            assert_eq!(credential_detector(t), Some(kind), "{t}");
        }
        for t in [
            "I use a password manager for everything",
            "I changed my PIN last week",
            "I keep my API tokens in 1Password",
            "I paid with my card at the market",
            "I opened a bank account in 2021",
            "I renewed my passport in March",
            "I ran 10 km on 2024-05-12",
            "Aitor's phone ends in 4521",
        ] {
            assert_eq!(credential_detector(t), None, "{t}");
        }
    }

    fn s(t: &str) -> Vec<String> {
        SensitiveLabeler
            .suggest(t)
            .iter()
            .map(|l| l.as_str().to_owned())
            .collect()
    }

    #[test]
    fn sensitive_is_the_protected_tier_plus_contact() {
        let mut a: Vec<&str> = SENSITIVE.to_vec();
        let mut b: Vec<&str> = crate::vocabulary::PROTECTED.to_vec();
        b.push("contact");
        a.sort();
        b.sort();
        assert_eq!(a, b);
    }

    #[test]
    fn pii_only_from_a_value() {
        for t in [
            "My email is alex.doe@example.com",
            "Call me on +34 600 123 456",
            "My IBAN is ES91 2100 0418 4502 0005 1332",
            "My passport number is X1234567",
            "I was born on 3 March 1990",
            "Nació el 3 de marzo de 1989",
            "I live at 12 Gran Via street",
            "Alex's address is Calle Mayor 5",
        ] {
            assert!(has_pii(t), "{t}");
        }
        for t in [
            "I prefer green tea",
            "I run 10 km on Tuesdays",
            "Alex is 34",
            "The meeting is at 10.30",
            "Version 2.0.1 shipped in 2024",
            "Alex lives in Bilbao",
            "Holds positions in AAPL and MSFT",
            "The supplier code is ES-2026 and the model is XR2000",
            "My passport is in the drawer",
            "My birthday is in March",
        ] {
            assert!(!has_pii(t), "{t}");
        }
        assert_eq!(s("My email is a@b.es"), ["contact", "pii"]);
        // A failed mod-97 is not an IBAN (a long number is still caught as a phone-like value).
        assert!(!iban("ES12 3456 7890 1234 5678 9012"));
        assert!(iban("Her IBAN is ES91 2100 0418 4502 0005 1332."));
        assert!(!iban("Holds AAPL and MSFT"));
    }

    #[test]
    fn precision_rules() {
        assert_eq!(s("Nora lives in Getxo"), ["contact"]);
        assert!(s("I'd love to live in a big city").contains(&"preferences".into()));
        assert!(!s("I'd love to live in a big city").contains(&"contact".into()));
        assert_eq!(
            s("Nora had two knee operations after a skiing accident"),
            ["health"]
        );
        assert!(s("Nora runs operations for the design team")
            .iter()
            .all(|l| l != "health"));
        assert_eq!(
            s("Nora trains for trail races with a running club"),
            ["health"]
        );
        assert!(s("She is training as a pilates instructor")
            .iter()
            .all(|l| l != "health"));
        assert!(s("Booking software for gyms and studios")
            .iter()
            .all(|l| l != "health"));
        assert_eq!(s("Nora goes to the gym three times a week"), ["health"]);
        assert!(s("The course gives students two ECTS credit points").is_empty());
        assert!(s("Nora usually rents a car in Asturias")
            .iter()
            .all(|l| l != "finance"));
        assert!(s("The app calculates tax for freelancers")
            .iter()
            .all(|l| l != "finance"));
        assert_eq!(
            s("The onboarding screen looks like a paper ticket"),
            Vec::<String>::new()
        );
        assert_eq!(
            s("Nora's dentist is Dr. Arana at Clínica Arana"),
            ["contact", "health"]
        );
    }

    #[test]
    fn protected_detectors() {
        assert_eq!(s("Her daughter Ane is 7 years old"), ["family", "minor"]);
        assert_eq!(s("Su hijo Unai tiene 4 años"), ["family", "minor"]);
        assert!(s("Unai goes to the nursery").contains(&"minor".into()));
        assert!(!s("Nora wants to speak Basque with the children").contains(&"minor".into()));
        assert_eq!(s("The alarm PIN is 4821"), ["credentials"]);
        assert!(s("Pin the tab to the left").is_empty());
        assert_eq!(
            s("La contraseña del wifi está en la nevera"),
            ["credentials"]
        );
        assert_eq!(s("Nora's lawyer is handling a contract dispute"), ["legal"]);
        assert_eq!(s("Nora va a terapia por la ansiedad"), ["mental"]);
    }

    /// SPEC-08 acceptance 3: the day-3 cases (2026-11-10 import) through the rule pass.
    #[test]
    fn day_three_cases() {
        let has = |t: &str, l: &str| s(t).contains(&l.to_owned());
        assert!(has("I go to the gym four times a week", "health"));
        assert!(has("I sleep about six hours a night", "health"));
        assert!(has("I take creatine and magnesium supplements", "health"));
        assert!(has("My parents live in Algorta", "family"));
        assert!(has("I do swing trading with a small account", "finance"));
    }

    #[test]
    fn groups_by_most_sensitive_label() {
        let l = |v: &[&str]| {
            v.iter()
                .map(|x| Label::new(*x).expect("l"))
                .collect::<Vec<_>>()
        };
        assert_eq!(group_of(&l(&["contact", "pii"])), "pii");
        assert_eq!(group_of(&l(&["family", "health"])), "health");
        assert_eq!(group_of(&l(&["credentials", "pii"])), "credentials");
        assert_eq!(group_of(&l(&["minor", "family"])), "minor");
        assert_eq!(group_of(&l(&["preferences", "work"])), "preferences");
        assert_eq!(group_of(&[]), "unlabelled");
        assert!(group_rank("pii") < group_rank("contact"));
        assert!(group_rank("contact") < group_rank("aaa"));
    }
}
