//! The atomic-fact gate (SPEC-08 §2), applied to every extractor's output. A fact starts with a
//! subject, holds a finite verb and at least three content words, has no dangling end and is
//! not a heading, meta or narrative line. Repair before reject:
//! - a clause that fails only on its opening gets its parent sentence's subject, once, when the
//!   parent names exactly one person;
//! - a sentence that opens with a bare pronoun or no subject gets the subject of the nearest
//!   preceding sentence in its paragraph when that is unambiguous (one named person, pronoun
//!   agrees), else is joined verbatim to that sentence (≤ 300 chars), else dropped;
//! - otherwise the unsplit sentence is kept when it passes, else the fact is dropped.
//!
//! An unsplit sentence is better than a fragment. Everything here is deterministic and works on
//! EN and ES text; nothing is logged.

use std::collections::HashMap;

/// Why a fact is not well formed. Counted by [`Malformed::cause`]; never carries text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Malformed {
    /// Opens with a conjunction or connector ("and …", "which …", "y …").
    Connector,
    /// Opens with a relative pronoun ("which …", "que …"): never repaired.
    Relative,
    /// Opens with a bare pronoun ("She …", "Él …").
    Pronoun,
    /// No subject: opens with a verb, a preposition or a clitic ("Nació el …", "at Acme").
    NoSubject,
    /// No finite verb.
    NoVerb,
    /// Fewer than three content words.
    TooShort,
    /// Ends mid-statement (", and", ":", "such as").
    Dangling,
    /// A heading, list intro, meta or narrative line ("In recent conversations…").
    Meta,
}

impl Malformed {
    /// The drop cause shown in the dry-run summary.
    pub fn cause(self) -> &'static str {
        match self {
            Malformed::Connector | Malformed::Relative => "connector opening",
            Malformed::Pronoun => "pronoun, no clear referent",
            Malformed::NoSubject => "no subject",
            Malformed::NoVerb => "no verb",
            Malformed::TooShort => "too few words",
            Malformed::Dangling => "dangling end",
            Malformed::Meta => "meta or narrative",
        }
    }

    /// Fails only on its opening (so a subject repair may fix it).
    fn opening(self) -> bool {
        matches!(
            self,
            Malformed::Connector | Malformed::Pronoun | Malformed::NoSubject
        )
    }
}

/// Longest joined pair.
const MAX_JOINED: usize = 300;

/// Lowercase, accents folded (`está` → `esta`, `ñ` → `n`).
pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            '’' => '\'',
            c => c,
        })
        .collect()
}

/// A word without surrounding punctuation (apostrophes and hyphens inside are kept).
fn core(w: &str) -> &str {
    w.trim_matches(|c: char| !c.is_alphanumeric())
}

/// Folded word without punctuation or a possessive `'s`.
fn key(w: &str) -> String {
    let f = fold(core(w));
    f.strip_suffix("'s").map(str::to_owned).unwrap_or(f)
}

const CONNECTORS: &[&str] = &[
    "and", "as", "but", "or", "because", "while", "whereas", "also", "so", "then", "plus",
    "although", "when", "y", "e", "o", "u", "pero", "porque", "mientras", "tambien", "aunque",
    "ademas", "cuando", "sino", "ni",
];
const RELATIVES: &[&str] = &[
    "which", "who", "whom", "whose", "that", "where", "que", "donde", "quien", "cuyo", "cuya",
];
/// Bare personal pronouns (unfolded: `él` is a pronoun, `el` an article).
const PRONOUNS: &[&str] = &["he", "she", "they", "it", "él", "ella", "ellos", "ellas"];
const PREPOSITIONS: &[&str] = &[
    "at", "in", "on", "after", "before", "for", "with", "from", "to", "of", "by", "during",
    "since", "about", "into", "near", "en", "de", "del", "con", "para", "por", "desde", "durante",
    "tras", "sobre", "entre",
];
const CLITICS: &[&str] = &["le", "les", "se", "me", "te", "nos"];
/// Not counted as content words.
const FUNCTION: &[&str] = &[
    "the", "a", "an", "of", "to", "in", "on", "at", "for", "with", "and", "or", "but", "by",
    "from", "as", "el", "la", "los", "las", "un", "una", "de", "del", "en", "y", "o", "con", "por",
    "para", "que",
];
const META: &[&str] = &[
    "the user ",
    "user asked",
    "in this conversation",
    "in recent conversations",
    "in a recent conversation",
    "in our conversation",
    "in previous conversations",
    "this account",
    "esta cuenta",
    " asked for ",
    " asked about ",
    " asked me ",
    " asked claude",
    " asked how ",
    " asked whether ",
    " asked if ",
    " asked to ",
    " pidio ",
    " pregunto ",
    "en esta conversacion",
    "en conversaciones recientes",
    " include:",
    " includes:",
    " incluyen:",
    " incluye:",
];
/// Time-bound openers: a state that was true when written.
const TIME_BOUND: &[&str] = &[
    "recently",
    "lately",
    "these days",
    "recientemente",
    "ultimamente",
    "estos dias",
];
const DANGLING: &[&str] = &[
    "and",
    "or",
    "but",
    "y",
    "o",
    "e",
    "pero",
    "including",
    "incluyendo",
    "like",
    "como",
    "with",
    "of",
    "the",
    "a",
    "to",
    "que",
];

/// English base verbs; inflected forms are derived (`s`, `es`, `ies`, `ed`, `d`, `ied`, doubled
/// consonant).
const EN_BASE: &[&str] = &[
    "accept",
    "add",
    "advise",
    "agree",
    "allow",
    "answer",
    "appear",
    "apply",
    "arrange",
    "arrive",
    "ask",
    "attend",
    "avoid",
    "bake",
    "become",
    "begin",
    "believe",
    "belong",
    "book",
    "borrow",
    "bring",
    "build",
    "buy",
    "call",
    "care",
    "carry",
    "catch",
    "cause",
    "change",
    "charge",
    "check",
    "choose",
    "clean",
    "climb",
    "close",
    "coach",
    "collect",
    "come",
    "compare",
    "complete",
    "confuse",
    "consider",
    "contain",
    "continue",
    "cook",
    "cost",
    "count",
    "cover",
    "create",
    "cycle",
    "dance",
    "deal",
    "decide",
    "deliver",
    "depend",
    "design",
    "develop",
    "dislike",
    "draw",
    "dream",
    "dress",
    "drink",
    "drive",
    "earn",
    "eat",
    "edit",
    "end",
    "enjoy",
    "expect",
    "explain",
    "fall",
    "feel",
    "fight",
    "fill",
    "find",
    "finish",
    "fit",
    "fix",
    "fly",
    "follow",
    "forget",
    "get",
    "give",
    "go",
    "grade",
    "grow",
    "handle",
    "hate",
    "hear",
    "help",
    "hike",
    "hire",
    "hold",
    "hope",
    "host",
    "include",
    "invest",
    "join",
    "keep",
    "know",
    "lack",
    "launch",
    "lead",
    "learn",
    "leave",
    "lend",
    "let",
    "like",
    "listen",
    "live",
    "look",
    "lose",
    "love",
    "maintain",
    "make",
    "manage",
    "marry",
    "mean",
    "meet",
    "mentor",
    "miss",
    "move",
    "need",
    "open",
    "organise",
    "organize",
    "own",
    "paint",
    "pay",
    "pick",
    "plan",
    "play",
    "practice",
    "practise",
    "prefer",
    "prepare",
    "present",
    "produce",
    "publish",
    "quit",
    "reach",
    "read",
    "receive",
    "recommend",
    "record",
    "redesign",
    "reduce",
    "refuse",
    "remember",
    "rent",
    "repair",
    "report",
    "rest",
    "return",
    "review",
    "ride",
    "rise",
    "run",
    "save",
    "say",
    "see",
    "seem",
    "sell",
    "send",
    "serve",
    "share",
    "shop",
    "show",
    "sing",
    "sit",
    "ski",
    "sleep",
    "smoke",
    "speak",
    "spend",
    "stand",
    "start",
    "stay",
    "stop",
    "study",
    "suffer",
    "support",
    "swim",
    "take",
    "talk",
    "teach",
    "tell",
    "tend",
    "test",
    "think",
    "track",
    "trade",
    "train",
    "travel",
    "treat",
    "try",
    "turn",
    "understand",
    "use",
    "visit",
    "vote",
    "wait",
    "wake",
    "walk",
    "want",
    "watch",
    "wear",
    "win",
    "wish",
    "work",
    "worry",
    "write",
    "calculate",
    "offer",
    "handle",
    "expect",
    "store",
    "volunteer",
    "cancel",
    "upload",
];
/// Finite forms that derivation misses: auxiliaries, modals, irregular pasts, contractions.
const EN_FINITE: &[&str] = &[
    "is",
    "are",
    "was",
    "were",
    "am",
    "has",
    "have",
    "had",
    "does",
    "do",
    "did",
    "will",
    "would",
    "can",
    "could",
    "should",
    "may",
    "might",
    "must",
    "shall",
    "cannot",
    "isn't",
    "aren't",
    "wasn't",
    "weren't",
    "hasn't",
    "haven't",
    "doesn't",
    "don't",
    "didn't",
    "won't",
    "can't",
    "couldn't",
    "shouldn't",
    "made",
    "took",
    "went",
    "came",
    "gave",
    "got",
    "grew",
    "knew",
    "left",
    "lost",
    "met",
    "ran",
    "said",
    "saw",
    "sold",
    "sent",
    "spent",
    "stood",
    "taught",
    "thought",
    "told",
    "wore",
    "won",
    "wrote",
    "began",
    "became",
    "bought",
    "brought",
    "built",
    "caught",
    "chose",
    "drew",
    "drove",
    "ate",
    "fell",
    "felt",
    "fought",
    "found",
    "flew",
    "held",
    "heard",
    "kept",
    "led",
    "lent",
    "paid",
    "rode",
    "rose",
    "sat",
    "slept",
    "spoke",
    "swam",
    "goes",
    "does",
    "i'm",
    "she's",
    "he's",
    "it's",
    "they're",
    "we're",
    "i've",
    "i'd",
];
/// Spanish finite forms (folded).
const ES_FINITE: &[&str] = &[
    "es",
    "son",
    "esta",
    "estan",
    "era",
    "eran",
    "fue",
    "fueron",
    "sera",
    "tiene",
    "tienen",
    "tenia",
    "tuvo",
    "vive",
    "viven",
    "vivia",
    "vivio",
    "trabaja",
    "trabajan",
    "trabajo",
    "habla",
    "hablan",
    "va",
    "van",
    "iba",
    "prefiere",
    "prefieren",
    "gusta",
    "gustan",
    "encanta",
    "encantan",
    "nacio",
    "nacieron",
    "estudia",
    "estudio",
    "usa",
    "usan",
    "utiliza",
    "lleva",
    "llevan",
    "hace",
    "hacen",
    "quiere",
    "quieren",
    "necesita",
    "necesitan",
    "toma",
    "toman",
    "come",
    "comen",
    "cocina",
    "viaja",
    "viajan",
    "juega",
    "juegan",
    "corre",
    "corren",
    "entrena",
    "entrenan",
    "duerme",
    "duermen",
    "paga",
    "pagan",
    "ahorra",
    "invierte",
    "dirige",
    "ensena",
    "cuida",
    "visita",
    "visitan",
    "conduce",
    "sufre",
    "padece",
    "busca",
    "buscan",
    "guarda",
    "ha",
    "han",
    "habia",
    "hay",
    "puede",
    "pueden",
    "debe",
    "suele",
    "sigue",
    "tengo",
    "soy",
    "estoy",
    "vivo",
    "prefiero",
    "uso",
    "voy",
    "hago",
    "quiero",
    "necesito",
    "me",
    "llama",
    "llamo",
    "asiste",
    "acude",
    "nada",
];

type Set = std::collections::HashSet<&'static str>;

fn set(cell: &'static std::sync::OnceLock<Set>, words: &'static [&'static str]) -> &'static Set {
    cell.get_or_init(|| words.iter().copied().collect())
}

fn en_base(w: &str) -> bool {
    static S: std::sync::OnceLock<Set> = std::sync::OnceLock::new();
    set(&S, EN_BASE).contains(w)
}

fn en_verb(w: &str) -> bool {
    static FIN: std::sync::OnceLock<Set> = std::sync::OnceLock::new();
    if set(&FIN, EN_FINITE).contains(w) || en_base(w) {
        return true;
    }
    if !w.ends_with(['s', 'd']) {
        return false;
    }
    let mut stems: Vec<String> = Vec::new();
    if let Some(s) = w.strip_suffix("ies") {
        stems.push(format!("{s}y"));
    }
    if let Some(s) = w.strip_suffix("ied") {
        stems.push(format!("{s}y"));
    }
    if let Some(s) = w.strip_suffix("es") {
        stems.push(s.to_owned());
    }
    if let Some(s) = w.strip_suffix('s') {
        stems.push(s.to_owned());
    }
    if let Some(s) = w.strip_suffix("ed") {
        stems.push(s.to_owned());
        stems.push(format!("{s}e"));
        let c: Vec<char> = s.chars().collect();
        if c.len() >= 2 && c[c.len() - 1] == c[c.len() - 2] {
            stems.push(c[..c.len() - 1].iter().collect());
        }
    }
    if let Some(s) = w.strip_suffix('d') {
        stems.push(s.to_owned());
    }
    stems.iter().any(|s| en_base(s))
}

/// Is `w` a finite verb form (EN or ES)?
pub fn is_finite_verb(w: &str) -> bool {
    let k = fold(core(w));
    static ES: std::sync::OnceLock<Set> = std::sync::OnceLock::new();
    !k.is_empty() && (en_verb(&k) || set(&ES, ES_FINITE).contains(k.as_str()))
}

/// The subject of a sentence: the 1–4 words before its first finite verb.
pub fn subject(sentence: &str) -> Option<String> {
    let words: Vec<&str> = sentence.split_whitespace().collect();
    let i = words.iter().position(|w| is_finite_verb(w))?;
    (1..=4)
        .contains(&i)
        .then(|| words[..i].join(" ").trim_end_matches([',', ';']).to_owned())
}

const STOP_CAPS: &[&str] = &[
    "the",
    "a",
    "an",
    "i",
    "my",
    "her",
    "his",
    "their",
    "our",
    "its",
    "your",
    "this",
    "that",
    "these",
    "those",
    "su",
    "sus",
    "mi",
    "mis",
    "el",
    "la",
    "los",
    "las",
    "un",
    "una",
    "y",
    "in",
    "at",
    "on",
    "for",
    "with",
    "and",
    "but",
    "while",
    "when",
    "after",
    "before",
    "since",
    "during",
    "dr",
    "mr",
    "mrs",
    "ms",
    "prof",
    "sr",
    "sra",
    "st",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
    "mondays",
    "tuesdays",
    "wednesdays",
    "thursdays",
    "fridays",
    "saturdays",
    "sundays",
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
    "lunes",
    "martes",
    "miercoles",
    "jueves",
    "viernes",
    "sabado",
    "domingo",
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
    "english",
    "spanish",
    "basque",
    "catalan",
    "french",
    "german",
    "portuguese",
    "italian",
    "japanese",
    "euskera",
    "castellano",
    "ingles",
    "espanol",
    "recently",
    "recientemente",
    "nacio",
    "also",
    "she",
    "he",
    "they",
    "it",
    "ella",
    "el",
    "ellos",
    "we",
    "you",
    "y",
    "tambien",
    // Languages and everyday tools, which a sentence names like people.
    "rust",
    "python",
    "java",
    "javascript",
    "typescript",
    "kotlin",
    "swift",
    "ruby",
    "php",
    "sql",
    "go",
    "excel",
    "figma",
    "notion",
    "slack",
    "linux",
    "android",
    "docker",
];
/// A capitalised run with one of these is a place or an organisation.
const ORG_WORDS: &[&str] = &[
    "labs",
    "lab",
    "hospital",
    "clinica",
    "clinic",
    "colegio",
    "school",
    "university",
    "universidad",
    "council",
    "studio",
    "club",
    "bank",
    "inc",
    "ltd",
    "gmbh",
    "calle",
    "avenida",
    "street",
    "road",
    "avenue",
    "plaza",
    "kalea",
    "company",
    "group",
    "institute",
    "instituto",
];
/// A capitalised run right after one of these is a place or a thing, not a person.
const PLACE_BEFORE: &[&str] = &[
    "in", "at", "from", "to", "near", "into", "visit", "visits", "en", "a", "de", "desde", "hacia",
    "called", "named", "llamado", "llamada", "uses", "use", "using", "usa",
];

/// Named people in `sentence` (capitalised runs that are not places, organisations, days,
/// months, languages, tickers or tools). Over-counting is the safe side: it only prevents a
/// split or a repair.
pub fn persons(sentence: &str) -> Vec<String> {
    let toks: Vec<&str> = sentence.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let name_like = |w: &str| {
            let c = core(w);
            let c = c
                .strip_suffix("'s")
                .or_else(|| c.strip_suffix("’s"))
                .unwrap_or(c);
            let mut ch = c.chars();
            let first_up = ch.next().is_some_and(char::is_uppercase);
            let rest: Vec<char> = ch.collect();
            first_up
                && !rest.is_empty()
                && rest.iter().all(|c| !c.is_uppercase())
                && rest.iter().all(|c| c.is_alphabetic() || *c == '-')
                && !STOP_CAPS.contains(&key(c).as_str())
                && !is_finite_verb(c)
        };
        if !name_like(toks[i]) {
            i += 1;
            continue;
        }
        let start = i;
        let mut run: Vec<&str> = Vec::new();
        while i < toks.len() && name_like(toks[i]) {
            run.push(toks[i]);
            let ends = toks[i].ends_with([',', '.', ';', ':']) || toks[i].contains('\'');
            i += 1;
            if ends {
                break;
            }
        }
        let before = start
            .checked_sub(1)
            .map(|j| key(toks[j]))
            .unwrap_or_default();
        let org = run
            .iter()
            .any(|w| ORG_WORDS.contains(&key(w).as_str()) || key(w).ends_with("bank"));
        if org || PLACE_BEFORE.contains(&before.as_str()) {
            continue;
        }
        let name = run.iter().map(|w| key(w)).collect::<Vec<_>>().join(" ");
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

const F_KIN: &[&str] = &[
    "daughter",
    "sister",
    "wife",
    "mother",
    "mum",
    "mom",
    "girlfriend",
    "grandmother",
    "aunt",
    "niece",
    "hija",
    "hermana",
    "esposa",
    "madre",
    "mujer",
    "novia",
    "abuela",
    "tia",
    "sobrina",
];
const M_KIN: &[&str] = &[
    "son",
    "brother",
    "husband",
    "father",
    "dad",
    "boyfriend",
    "grandfather",
    "uncle",
    "nephew",
    "hijo",
    "hermano",
    "esposo",
    "marido",
    "padre",
    "novio",
    "abuelo",
    "tio",
    "sobrino",
];

/// What the text says about each person's grammatical gender: `f`, `m`, or `x` (both seen).
fn genders(sentences: &[String]) -> HashMap<String, char> {
    let mut g: HashMap<String, char> = HashMap::new();
    let mut set = |name: &str, c: char| {
        let e = g.entry(name.to_owned()).or_insert(c);
        if *e != c {
            *e = 'x';
        }
    };
    for s in sentences {
        let toks: Vec<String> = s.split_whitespace().map(key).collect();
        let ps = persons(s);
        // "her daughter Ane", "su hijo Unai"
        for w in toks.windows(2) {
            if ps.contains(&w[1]) {
                if F_KIN.contains(&w[0].as_str()) {
                    set(&w[1], 'f');
                } else if M_KIN.contains(&w[0].as_str()) {
                    set(&w[1], 'm');
                }
            }
        }
        // "Mikel is Nora's brother"
        if let (Some(subj), Some(first)) = (subject(s), ps.first()) {
            if key(&subj) == *first || subj.split_whitespace().map(key).any(|w| &w == first) {
                let after: Vec<&String> = toks
                    .iter()
                    .skip_while(|w| !matches!(w.as_str(), "is" | "es" | "was" | "fue"))
                    .take(4)
                    .collect();
                if after.iter().any(|w| F_KIN.contains(&w.as_str())) {
                    set(first, 'f');
                } else if after.iter().any(|w| M_KIN.contains(&w.as_str())) {
                    set(first, 'm');
                }
            }
        }
        // One person, the subject, and only feminine or only masculine pronouns.
        if let ([one], Some(subj)) = (ps.as_slice(), subject(s)) {
            if fold(&subj).contains(one.as_str()) {
                let raw: Vec<String> = s
                    .split_whitespace()
                    .map(|w| core(w).to_lowercase())
                    .collect();
                let f = raw
                    .iter()
                    .any(|w| matches!(w.as_str(), "she" | "her" | "hers" | "herself" | "ella"));
                let m = raw
                    .iter()
                    .any(|w| matches!(w.as_str(), "he" | "his" | "him" | "himself" | "él"));
                match (f, m) {
                    (true, false) => set(one, 'f'),
                    (false, true) => set(one, 'm'),
                    _ => {}
                }
            }
        }
    }
    g
}

fn tidy(s: &str) -> String {
    let s = s.trim().trim_end_matches(['.', '!', ';', ',']).trim();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Check a fact (SPEC-08 §2). With a `parent_sentence`, a clause that fails only on its
/// opening is repaired with the parent's subject when the parent names exactly one person;
/// the result is the repaired text (compare with the input to tell).
pub fn well_formed(text: &str, parent_sentence: Option<&str>) -> Result<String, Malformed> {
    match check(text) {
        Ok(()) => Ok(tidy(text)),
        Err(e) if e.opening() => {
            let p = parent_sentence.ok_or(e)?;
            let (r, _) = repair_with(text, p, &genders(&[p.to_owned()])).ok_or(e)?;
            check(&r).map(|()| r).map_err(|_| e)
        }
        Err(e) => Err(e),
    }
}

/// The checks, without repair.
fn check(text: &str) -> Result<(), Malformed> {
    let t = tidy(text);
    let words: Vec<&str> = t.split_whitespace().collect();
    let first = words.first().ok_or(Malformed::TooShort)?;
    let low = format!(" {} ", fold(&t));
    if t.ends_with(':') || META.iter().any(|m| low.contains(m)) {
        return Err(Malformed::Meta);
    }
    if TIME_BOUND.iter().any(|m| low.trim_start().starts_with(m)) {
        return Err(Malformed::Meta);
    }
    let f = key(first);
    let raw_first = core(first).to_lowercase();
    let raw_first = raw_first.split(['\'', '’']).next().unwrap_or("").to_owned();
    if RELATIVES.contains(&f.as_str()) {
        return Err(Malformed::Relative);
    }
    if CONNECTORS.contains(&f.as_str()) {
        return Err(Malformed::Connector);
    }
    if PRONOUNS.contains(&raw_first.as_str()) {
        return Err(Malformed::Pronoun);
    }
    if PREPOSITIONS.contains(&f.as_str())
        || CLITICS.contains(&f.as_str())
        || (is_finite_verb(first) && !matches!(raw_first.as_str(), "i" | "yo"))
    {
        return Err(Malformed::NoSubject);
    }
    if !words.iter().any(|w| is_finite_verb(w)) {
        return Err(Malformed::NoVerb);
    }
    let content = words
        .iter()
        .filter(|w| {
            let k = key(w);
            !k.is_empty() && !FUNCTION.contains(&k.as_str())
        })
        .count();
    if content < 3 {
        return Err(Malformed::TooShort);
    }
    let last = key(words.last().unwrap_or(&""));
    let lt = fold(&t);
    if DANGLING.contains(&last.as_str())
        || lt.ends_with("such as")
        || lt.ends_with("tales como")
        || t.ends_with(',')
    {
        return Err(Malformed::Dangling);
    }
    Ok(())
}

/// Replace the opening of `text` (connectors, then a bare pronoun or nothing before a verb)
/// with the subject of `antecedent`, when that is unambiguous. Returns the repaired text and the
/// person it names.
fn repair_with(
    text: &str,
    antecedent: &str,
    genders: &HashMap<String, char>,
) -> Option<(String, String)> {
    let t = tidy(text);
    let mut words: Vec<&str> = t.split_whitespace().collect();
    while let Some(w) = words.first() {
        let k = key(w);
        if RELATIVES.contains(&k.as_str()) {
            return None;
        }
        if CONNECTORS.contains(&k.as_str()) {
            words.remove(0);
        } else {
            break;
        }
    }
    let first = words.first()?;
    let pron = core(first).to_lowercase();
    let pron = pron.split(['\'', '’']).next().unwrap_or("").to_owned();
    let (gender, rest): (Option<char>, Vec<&str>) = match pron.as_str() {
        "she" | "ella" => (Some('f'), words[1..].to_vec()),
        "he" | "él" => (Some('m'), words[1..].to_vec()),
        "they" | "it" | "ellos" | "ellas" => return None,
        _ if is_finite_verb(first) => (None, words.clone()),
        _ => return None,
    };
    // "She's a nurse" → "Nora is a nurse".
    let mut rest: Vec<String> = rest.iter().map(|w| (*w).to_owned()).collect();
    if gender.is_some() && core(first).to_lowercase().ends_with("'s") {
        rest.insert(0, "is".into());
    }
    let next = rest.first()?;
    if CLITICS.contains(&key(next).as_str()) || !is_finite_verb(next) {
        return None;
    }
    let ps = persons(antecedent);
    let [person] = ps.as_slice() else {
        return None;
    };
    let subj = subject(antecedent)?;
    if !subj.split_whitespace().any(|w| key(w) == *person) && !fold(&subj).contains(person.as_str())
    {
        return None;
    }
    if let Some(g) = gender {
        if let Some(known) = genders.get(person) {
            if *known != g {
                return None;
            }
        }
    }
    let shown = subj
        .split_whitespace()
        .find(|w| key(w) == person.split(' ').next().unwrap_or(""))
        .map(|w| core(w).trim_end_matches("'s").to_owned())
        .unwrap_or_else(|| person.clone());
    Some((format!("{subj} {}", rest.join(" ")), shown))
}

/// The prose as paragraphs of sentences.
pub struct Doc {
    paras: Vec<Vec<String>>,
    /// Folded word → the sentences (paragraph, sentence) holding it, each once, in document
    /// order (for [`Doc::locate`]: one lookup per word of the fact, not one per sentence).
    by_word: HashMap<String, Vec<(usize, usize)>>,
    genders: HashMap<String, char>,
}

/// How a fact got through the gate.
#[derive(Clone, Debug, PartialEq)]
pub enum Admitted {
    /// As extracted.
    AsIs(String),
    /// The whole parent sentence, unsplit.
    Unsplit(String),
    /// Subject repaired (the person named).
    Repaired(String, String),
    /// Joined verbatim to the preceding sentence.
    Joined(String),
}

impl Admitted {
    /// The text that becomes a candidate.
    pub fn text(&self) -> &str {
        match self {
            Admitted::AsIs(t) | Admitted::Unsplit(t) | Admitted::Joined(t) => t,
            Admitted::Repaired(t, _) => t,
        }
    }
}

impl Doc {
    /// Split prose into paragraphs (blank lines) and sentences.
    pub fn new(prose: &str) -> Self {
        let paras: Vec<Vec<String>> = prose
            .split("\n\n")
            .map(super::extract2::prose_sentences)
            .filter(|p| !p.is_empty())
            .collect();
        let all: Vec<String> = paras.iter().flatten().cloned().collect();
        let genders = genders(&all);
        let mut by_word: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        for (p, para) in paras.iter().enumerate() {
            for (i, s) in para.iter().enumerate() {
                for w in s.split_whitespace().map(key) {
                    let at = by_word.entry(w).or_default();
                    if at.last() != Some(&(p, i)) {
                        at.push((p, i));
                    }
                }
            }
        }
        Self {
            paras,
            by_word,
            genders,
        }
    }

    /// Confidence of a fact that passed as extracted (SPEC-08 §6): the whole sentence 0.8, a
    /// verbatim span of it 0.7, a span with its sentence's subject carried over 0.6, anything
    /// else that is only grounded 0.5.
    pub fn as_is_confidence(&self, fact: &str) -> f32 {
        let n = super::normalize(fact);
        let Some((p, i)) = self.locate(fact) else {
            return 0.5;
        };
        let parent = &self.paras[p][i];
        let pn = super::normalize(parent);
        if n == pn {
            return 0.8;
        }
        if pn.contains(&n) {
            return 0.7;
        }
        if let Some(subj) = subject(parent) {
            let s = super::normalize(&subj);
            if let Some(rest) = n.strip_prefix(&format!("{s} ")) {
                if pn.contains(rest) {
                    return 0.6;
                }
            }
        }
        0.5
    }

    /// Paragraphs of sentences.
    pub fn paragraphs(&self) -> &[Vec<String>] {
        &self.paras
    }

    /// The sentence `fact` most likely comes from: the most of its content words, earliest on
    /// a tie.
    fn locate(&self, fact: &str) -> Option<(usize, usize)> {
        let words: Vec<String> = fact
            .split_whitespace()
            .map(key)
            .filter(|w| w.chars().count() >= 3 && !FUNCTION.contains(&w.as_str()))
            .collect();
        if words.is_empty() {
            return None;
        }
        // Hits per sentence; the most hits wins, the earliest sentence on a tie.
        let mut hits: HashMap<(usize, usize), usize> = HashMap::new();
        for w in &words {
            for at in self.by_word.get(w).into_iter().flatten() {
                *hits.entry(*at).or_default() += 1;
            }
        }
        hits.into_iter()
            .max_by(|(a, x), (b, y)| x.cmp(y).then(b.cmp(a)))
            .filter(|(_, h)| h * 10 >= words.len() * 7)
            .map(|(at, _)| at)
    }

    /// Let `fact` through the gate: as is, repaired, unsplit, joined; or the drop cause.
    pub fn admit(&self, fact: &str) -> Result<Admitted, Malformed> {
        let loc = self.locate(fact);
        let e = match check(fact) {
            Ok(()) => {
                return match loc {
                    Some((p, i)) if check(&self.paras[p][i]) == Err(Malformed::Meta) => {
                        Err(Malformed::Meta)
                    }
                    _ => Ok(Admitted::AsIs(tidy(fact))),
                }
            }
            Err(e) => e,
        };
        let Some((p, i)) = loc else {
            return Err(e);
        };
        let parent = &self.paras[p][i];
        let whole = super::normalize(&tidy(fact)) == super::normalize(&tidy(parent));
        if e == Malformed::Meta || check(parent) == Err(Malformed::Meta) {
            // A clause of a meta or narrative sentence goes with it.
            return Err(Malformed::Meta);
        }
        if !whole {
            // A clause: its own sentence's subject, when the pronoun is not the sentence's
            // first word (then it refers back past this sentence).
            if e.opening() && !opens_with_pronoun_or_verb(parent) {
                if let Some((r, who)) = repair_with(fact, parent, &self.genders) {
                    if check(&r).is_ok() {
                        return Ok(Admitted::Repaired(r, who));
                    }
                }
            }
            return self.sentence(p, i).map(|a| match a {
                Admitted::AsIs(t) => Admitted::Unsplit(t),
                other => other,
            });
        }
        self.sentence(p, i)
    }

    /// The whole sentence `i` of paragraph `p` through the gate.
    fn sentence(&self, p: usize, i: usize) -> Result<Admitted, Malformed> {
        let s = &self.paras[p][i];
        let e = match check(s) {
            Ok(()) => return Ok(Admitted::AsIs(tidy(s))),
            Err(e) => e,
        };
        if !e.opening() {
            return Err(e);
        }
        let Some(prev) = i.checked_sub(1).map(|j| &self.paras[p][j]) else {
            return Err(Malformed::Pronoun);
        };
        if let Some((r, who)) = repair_with(s, prev, &self.genders) {
            if check(&r).is_ok() {
                return Ok(Admitted::Repaired(r, who));
            }
        }
        let joined = format!("{} {}", prev.trim(), s.trim());
        if joined.chars().count() <= MAX_JOINED && check(&joined).is_ok() {
            return Ok(Admitted::Joined(tidy(&joined)));
        }
        Err(Malformed::Pronoun)
    }
}

/// Does the sentence itself open without a subject (pronoun, connector, verb)?
fn opens_with_pronoun_or_verb(s: &str) -> bool {
    matches!(
        check(s),
        Err(Malformed::Pronoun | Malformed::NoSubject | Malformed::Connector)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbs_en_and_es() {
        for w in [
            "is",
            "redesigned",
            "joined",
            "calculates",
            "planned",
            "carries",
            "Nació",
            "vive",
            "can't",
        ] {
            assert!(is_finite_verb(w), "{w}");
        }
        for w in ["Notion", "checklists", "Bilbao", "the", "beautiful"] {
            assert!(!is_finite_verb(w), "{w}");
        }
    }

    #[test]
    fn persons_skip_places_orgs_and_tickers() {
        assert_eq!(
            persons("Nora Etxe is a designer at Hiru Labs, a small company in Bilbao."),
            ["nora etxe"]
        );
        assert_eq!(
            persons("Her daughter Ane is 7 while her son Unai is 4."),
            ["ane", "unai"]
        );
        assert_eq!(
            persons("Nora holds positions in AAPL and MSFT on Fridays in March."),
            ["nora"]
        );
        assert!(persons("Alex prefers Rust for backend services and uses Python.").len() == 1);
        assert_eq!(
            persons("Mikel is Nora's brother and works at Hospital Donostia."),
            ["mikel", "nora"]
        );
    }

    #[test]
    fn gate_rules() {
        let bad = |t: &str, m: Malformed| assert_eq!(check(t), Err(m), "{t}");
        bad(
            "and she leads the design of the mobile app",
            Malformed::Connector,
        );
        bad(
            "which builds booking software for gyms",
            Malformed::Relative,
        );
        bad("as the case may depend on them", Malformed::Connector);
        bad("y su dirección es Calle Mayor 12", Malformed::Connector);
        bad("She is allergic to shellfish", Malformed::Pronoun);
        bad("Nació el 3 de marzo de 1989", Malformed::NoSubject);
        bad("at Hiru Labs", Malformed::NoSubject);
        bad("Notion for planning and checklists", Malformed::NoVerb);
        bad("Nora is", Malformed::TooShort);
        bad("Nora lives in Getxo and", Malformed::Dangling);
        bad("Nora uses tools such as", Malformed::Dangling);
        bad(
            "In recent conversations, Nora asked for help with release notes",
            Malformed::Meta,
        );
        bad(
            "Recientemente Nora está cansada por la apertura",
            Malformed::Meta,
        );
        bad(
            "Nora's preferred tools for the studio include:",
            Malformed::Meta,
        );
        bad("Mikel sometimes uses this account too", Malformed::Meta);
        for ok in [
            "Nora goes to the gym three times a week",
            "Alex is vegetarian",
            "I prefer dark mode in every editor",
            "I'm a nurse at Hospital Cruces",
            "Su hijo Unai tiene 4 años",
            "My parents live in Algorta",
        ] {
            assert_eq!(check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn clause_repair_needs_one_person() {
        let p = "Nora runs operations on Mondays, and she prefers async updates over meetings.";
        assert_eq!(
            well_formed("and she prefers async updates over meetings", Some(p)),
            Ok("Nora prefers async updates over meetings".into())
        );
        let two = "Mikel is Nora's brother, and he is training for a triathlon.";
        assert_eq!(
            well_formed("and he is training for a triathlon", Some(two)),
            Err(Malformed::Connector)
        );
        assert_eq!(
            well_formed("which builds booking software", Some(p)),
            Err(Malformed::Relative)
        );
    }

    #[test]
    fn pronoun_sentences_are_repaired_joined_or_dropped() {
        let doc = Doc::new(
            "Nora takes magnesium every evening. She is allergic to shellfish.\n\n\
             Iñaki works in Bilbao, while Nora drives the children to school. He also coaches the children's football team.\n\n\
             Nora's lawyer, Maite Goikoetxea, is handling a contract dispute with the former landlord of the agency office, and the case is at the juzgado de Bilbao. She expects a hearing date before the summer and has kept every email from the landlord since the agency moved out of the office in 2022, as the case may depend on them.\n\n\
             She opened the studio in March.",
        );
        assert_eq!(
            doc.admit("She is allergic to shellfish"),
            Ok(Admitted::Repaired(
                "Nora is allergic to shellfish".into(),
                "Nora".into()
            ))
        );
        assert_eq!(
            doc.admit("He also coaches the children's football team"),
            Ok(Admitted::Joined(
                "Iñaki works in Bilbao, while Nora drives the children to school. He also coaches the children's football team".into()
            ))
        );
        assert_eq!(
            doc.admit("She expects a hearing date before the summer and has kept every email from the landlord since the agency moved out of the office in 2022, as the case may depend on them"),
            Err(Malformed::Pronoun)
        );
        assert_eq!(
            doc.admit("She opened the studio in March"),
            Err(Malformed::Pronoun),
            "never across paragraphs"
        );
    }

    /// SPEC-08 §6: confidence says how much of the source the fact is.
    #[test]
    fn confidence_of_a_fact_as_extracted() {
        let doc = Doc::new("Nora uses Figma for design and writes prototypes in TypeScript.");
        assert!(
            (doc.as_is_confidence(
                "Nora uses Figma for design and writes prototypes in TypeScript"
            ) - 0.8)
                .abs()
                < 1e-6
        );
        assert!((doc.as_is_confidence("Nora uses Figma for design") - 0.7).abs() < 1e-6);
        assert!((doc.as_is_confidence("Nora writes prototypes in TypeScript") - 0.6).abs() < 1e-6);
        assert!((doc.as_is_confidence("Nora designs in Figma and TypeScript") - 0.5).abs() < 1e-6);
    }

    #[test]
    fn gender_disagreement_blocks_a_repair() {
        let doc =
            Doc::new("Mikel is Nora's brother. Mikel trains every morning. She lives in Pamplona.");
        assert!(matches!(
            doc.admit("She lives in Pamplona"),
            Ok(Admitted::Joined(_))
        ));
    }
}
