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
    /// Opens with a bare or possessive pronoun ("She …", "His wife …", "Su hija …").
    Pronoun,
    /// Opens with a lowercase letter (a fragment cut out of a sentence).
    Lowercase,
    /// No subject: opens with a verb, a preposition or a clitic ("Nació el …", "at Acme").
    NoSubject,
    /// No finite verb.
    NoVerb,
    /// Fewer than three content words.
    TooShort,
    /// Ends mid-statement (", and", ":", "such as").
    Dangling,
    /// A heading, list intro or meta line ("The user…", "…this account…").
    Meta,
    /// A malformed verb group ("was which reached", "continued later having"): the sign of
    /// words stitched together (SPEC-08 review P).
    VerbGroup,
    /// Narrative about conversations ("Several one-off conversations covered…"): kept,
    /// marked, at the lowest confidence (SPEC-08 review F); dropped from conversations.
    Narrative,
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
            Malformed::Meta => "meta",
            Malformed::Narrative => "narrative",
            Malformed::Lowercase => "lowercase opening",
            Malformed::VerbGroup => "malformed verb group",
        }
    }

    /// Fails only on its opening (so a subject repair may fix it).
    fn opening(self) -> bool {
        matches!(
            self,
            Malformed::Connector | Malformed::Pronoun | Malformed::NoSubject | Malformed::Lowercase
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
/// Possessive pronouns: a fact never opens with one (SPEC-08 review B).
const POSSESSIVES: &[&str] = &["his", "her", "their", "its", "su", "sus"];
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
/// Meta lines, always dropped: about the account or the assistant's framing.
const META_HARD: &[&str] = &["the user ", "user asked", "this account", "esta cuenta"];
/// Meta lines, dropped unless they are narrative about conversations.
const META: &[&str] = &[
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
    " include:",
    " includes:",
    " incluyen:",
    " incluye:",
];
/// Narrative about conversations opens with one of these…
const NARRATIVE_OPENERS: &[&str] = &[
    "in recent conversations",
    "in a recent conversation",
    "in previous conversations",
    "in our conversation",
    "in this conversation",
    "in earlier conversations",
    "en conversaciones recientes",
    "en esta conversacion",
    "en conversaciones anteriores",
];
/// …or names conversations, sessions or tasks together with a narrative verb.
const NARRATIVE_NOUNS: &[&str] = &[
    "conversation",
    "conversations",
    "session",
    "sessions",
    "chats",
    "tasks",
    "requests",
    "conversacion",
    "conversaciones",
    "sesiones",
    "tareas",
];
const NARRATIVE_VERBS: &[&str] = &[
    "covered",
    "discussed",
    "focused",
    "involved",
    "touched",
    "explored",
    "revolved",
    "appeared",
    "came up",
    "centred",
    "centered",
    "trataron",
    "abordaron",
    "aparecieron",
    "giraron",
];

/// Is `low` (folded, space-padded) narrative about conversations?
fn narrative(low: &str) -> bool {
    let t = low.trim_start();
    NARRATIVE_OPENERS.iter().any(|o| t.starts_with(o))
        || (NARRATIVE_NOUNS
            .iter()
            .any(|n| low.contains(&format!(" {n} ")))
            && NARRATIVE_VERBS
                .iter()
                .any(|v| low.contains(&format!(" {v} "))))
}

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
    "span",
    "resume",
    "promote",
    "shift",
    "break",
    "load",
    "oversee",
    "migrate",
    "deploy",
    "ship",
    "resign",
    "retire",
    "relocate",
    "switch",
    "pause",
    "restart",
    "recover",
    "injure",
    "graduate",
    "enroll",
    "enrol",
    "separate",
    "adopt",
    "struggle",
    "page",
    "lecture",
    "found",
    "co-found",
    "cofound",
    "scale",
    "negotiate",
    "sign",
    "renew",
    "schedule",
    "fund",
    "sponsor",
    "supervise",
    "consult",
    "specialise",
    "specialize",
    "transition",
    "pivot",
    "relapse",
    "heal",
    "diagnose",
    "prescribe",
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
    "broke",
    "founded",
    "oversaw",
    "quit",
    "shipped",
    "hired",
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
                // A hyphenated word with a lowercase part ("Career-strategy", "Work-related")
                // is a common compound, never a name ("Jean-Luc" capitalises both parts and
                // fails the check above) (SPEC-08 review O).
                && rest.iter().all(|c| c.is_alphabetic())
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

/// The content words of `text` as [`Doc`] matches them (folded, three letters or more, no
/// function words).
pub fn content_keys(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(key)
        .filter(|w| w.chars().count() >= 3 && !FUNCTION.contains(&w.as_str()))
        .collect()
}

/// Does `text` pass the gate except perhaps on its opening (which [`Doc::admit`] repairs with
/// the document's context)? Used to accept the pieces of a long sentence (SPEC-08 review I).
pub fn stands(text: &str) -> bool {
    match check(text) {
        Ok(()) => true,
        Err(e) => e.opening(),
    }
}

/// "was which reached", "continued later having": a finite verb directly followed by a relative
/// pronoun, or by a time adverb and then an -ing form.
fn verb_group_broken(words: &[&str]) -> bool {
    let k: Vec<String> = words.iter().map(|w| key(w)).collect();
    (0..k.len()).any(|i| {
        let verb = is_finite_verb(words[i]) && !words[i].ends_with(',');
        verb && match k.get(i + 1).map(String::as_str) {
            Some("which" | "who" | "whom" | "whose") => true,
            Some("later" | "then" | "afterwards" | "earlier" | "again") => k
                .get(i + 2)
                .is_some_and(|w| w.len() > 4 && w.ends_with("ing")),
            _ => false,
        }
    })
}

/// The checks, without repair.
fn check(text: &str) -> Result<(), Malformed> {
    let t = tidy(text);
    let words: Vec<&str> = t.split_whitespace().collect();
    let first = words.first().ok_or(Malformed::TooShort)?;
    let low = format!(" {} ", fold(&t));
    if t.ends_with(':') || META_HARD.iter().any(|m| low.contains(m)) {
        return Err(Malformed::Meta);
    }
    if narrative(&low) {
        return Err(Malformed::Narrative);
    }
    if META.iter().any(|m| low.contains(m)) {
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
    if PRONOUNS.contains(&raw_first.as_str()) || POSSESSIVES.contains(&raw_first.as_str()) {
        return Err(Malformed::Pronoun);
    }
    if PREPOSITIONS.contains(&f.as_str())
        || CLITICS.contains(&f.as_str())
        || (is_finite_verb(first) && !matches!(raw_first.as_str(), "i" | "yo"))
    {
        return Err(Malformed::NoSubject);
    }
    if t.chars().next().is_some_and(char::is_lowercase) {
        return Err(Malformed::Lowercase);
    }
    if !words.iter().any(|w| is_finite_verb(w)) {
        return Err(Malformed::NoVerb);
    }
    if verb_group_broken(&words) {
        return Err(Malformed::VerbGroup);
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
    let possessive = matches!(pron.as_str(), "his" | "her" | "su" | "sus");
    let (gender, rest): (Option<char>, Vec<&str>) = match pron.as_str() {
        "she" | "ella" | "her" => (Some('f'), words[1..].to_vec()),
        "he" | "él" | "his" => (Some('m'), words[1..].to_vec()),
        "su" | "sus" => (None, words[1..].to_vec()),
        "they" | "it" | "ellos" | "ellas" | "their" | "its" => return None,
        _ if is_finite_verb(first) => (None, words.clone()),
        _ => return None,
    };
    // "She's a nurse" → "Nora is a nurse".
    let mut rest: Vec<String> = rest.iter().map(|w| (*w).to_owned()).collect();
    if gender.is_some() && core(first).to_lowercase().ends_with("'s") {
        rest.insert(0, "is".into());
    }
    let next = rest.first()?;
    if !possessive && (CLITICS.contains(&key(next).as_str()) || !is_finite_verb(next)) {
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
    if matches!(pron.as_str(), "su" | "sus") {
        let r = spanish_possessive(pron == "sus", &rest, &shown)?;
        return Some((r, shown));
    }
    if possessive {
        return Some((format!("{shown}'s {}", rest.join(" ")), shown));
    }
    Some((format!("{subj} {}", rest.join(" ")), shown))
}

/// "Su hermana pequeña vive…" → "La hermana pequeña de Nora vive…"; a name closing the noun
/// phrase is set off: "Su hijo Unai tiene…" → "El hijo de Nora, Unai, tiene…".
fn spanish_possessive(plural: bool, rest: &[String], name: &str) -> Option<String> {
    let k = rest.iter().position(|w| is_finite_verb(w))?;
    if k == 0 {
        return None;
    }
    let np = &rest[..k];
    let named = np
        .iter()
        .position(|w| w.chars().next().is_some_and(char::is_uppercase))
        .filter(|&i| i > 0);
    let noun = fold(core(&np[0]));
    let fem = noun.trim_end_matches('s').ends_with('a');
    let art = match (plural, fem) {
        (false, true) => "La",
        (false, false) => "El",
        (true, true) => "Las",
        (true, false) => "Los",
    };
    let tail = rest[k..].join(" ");
    Some(match named {
        Some(i) => format!(
            "{art} {} de {name}, {}, {tail}",
            np[..i].join(" "),
            np[i..].join(" ")
        ),
        None => format!("{art} {} de {name} {tail}", np.join(" ")),
    })
}

/// The document subject (SPEC-08 review A): the person the file's first sentence is about.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Subject {
    /// As written in that sentence ("Nora Etxe").
    full: String,
    /// The given name as written ("Nora"): what a repair puts in.
    given: String,
    /// [`persons`] key ("nora etxe") and its first word ("nora").
    key: String,
    first_key: String,
}

fn document_subject(paras: &[Vec<String>]) -> Option<Subject> {
    let first = paras.first()?.first()?;
    let subj = subject(first)?;
    let ps = persons(&subj);
    let [p] = ps.as_slice() else {
        return None;
    };
    let pk: Vec<&str> = p.split(' ').collect();
    let words: Vec<&str> = subj.split_whitespace().collect();
    // The subject is the name itself: not "Nora's brother", nothing after the name.
    let start = words.iter().position(|w| key(w) == pk[0])?;
    let run = words.get(start..)?;
    if run.len() != pk.len()
        || run.iter().any(|w| w.contains(['\'', '’']))
        || run.iter().zip(&pk).any(|(w, k)| key(w) != *k)
    {
        return None;
    }
    Some(Subject {
        full: run.iter().map(|w| core(w)).collect::<Vec<_>>().join(" "),
        given: core(run[0]).to_owned(),
        key: p.clone(),
        first_key: pk[0].to_owned(),
    })
}

/// Kinship and role words before a name that make it a person ("her partner Iñaki",
/// "Nora's lawyer, Maite").
const PERSON_CUES: &[&str] = &[
    "partner",
    "friend",
    "colleague",
    "coworker",
    "boss",
    "manager",
    "cousin",
    "lawyer",
    "doctor",
    "dentist",
    "therapist",
    "psychologist",
    "coach",
    "teacher",
    "dr",
    "pareja",
    "amigo",
    "amiga",
    "jefe",
    "jefa",
    "abogado",
    "abogada",
    "companero",
    "companera",
    "primo",
    "prima",
];
/// Words after which a capitalised name is a place, a company or a product, never a person
/// for the document-subject rule (SPEC-08 review J).
const NOT_PERSON_BEFORE: &[&str] = &[
    "at", "for", "with", "of", "in", "en", "de", "con", "para", "from", "to", "on", "by",
];

/// Does `sentence` name a person other than `s` (SPEC-08 review J)? Only a capitalised name
/// that is a sentence or clause subject (a verb follows it) or follows a kinship or role word;
/// never one after at/for/with/of/in, inside parentheses, or a known company, product or tool.
fn names_someone_else(sentence: &str, s: &Subject) -> bool {
    let toks: Vec<&str> = sentence.split_whitespace().collect();
    // Tokens inside parentheses.
    let mut depth = 0i32;
    let inside: Vec<bool> = toks
        .iter()
        .map(|t| {
            let opened = t.starts_with('(');
            if opened {
                depth += 1;
            }
            let r = depth > 0;
            depth -= t.matches(')').count() as i32;
            depth = depth.max(0);
            r
        })
        .collect();
    persons(sentence).iter().any(|p| {
        let first = p.split(' ').next().unwrap_or("");
        if *p == s.key || first == s.first_key {
            return false;
        }
        let n = p.split(' ').count();
        let Some(at) = toks.iter().position(|w| key(w) == first) else {
            return false;
        };
        if inside[at] {
            return false;
        }
        let before = at.checked_sub(1).map(|j| key(toks[j])).unwrap_or_default();
        if NOT_PERSON_BEFORE.contains(&before.as_str()) {
            return false;
        }
        let verb_after = toks.get(at + n).is_some_and(|w| is_finite_verb(w));
        let cue_before = PERSON_CUES.contains(&before.as_str())
            || F_KIN.contains(&before.as_str())
            || M_KIN.contains(&before.as_str());
        verb_after || cue_before
    })
}

/// Does `para` refer with an opening pronoun of the other gender to someone it names (a name
/// that [`names_someone_else`] alone would not count)? Then that someone is another person.
fn other_gender_named(para: &[String], s: &Subject, subject_gender: Option<char>) -> bool {
    let Some(g) = subject_gender.filter(|g| *g != 'x') else {
        return false;
    };
    let other = para.iter().any(|x| {
        let w = x
            .split_whitespace()
            .next()
            .map(|w| core(w).to_lowercase())
            .unwrap_or_default();
        let pg = match w.split(['\'', '’']).next().unwrap_or("") {
            "he" | "his" | "him" | "él" => 'm',
            "she" | "her" | "ella" => 'f',
            _ => return false,
        };
        pg != g
    });
    other
        && para.iter().any(|x| {
            persons(x)
                .iter()
                .any(|p| p != &s.key && p.split(' ').next() != Some(s.first_key.as_str()))
        })
}

/// Adverbs allowed between a pronoun and its verb ("He also coaches…").
const ADVERBS: &[&str] = &[
    "also",
    "still",
    "often",
    "now",
    "usually",
    "never",
    "always",
    "already",
    "just",
    "sometimes",
    "mostly",
    "currently",
    "tambien",
    "todavia",
    "siempre",
    "nunca",
    "ya",
    "ahora",
];

/// A base English verb in the third person singular ("They work" → "works").
fn third_person(v: &str) -> String {
    let low = v.to_lowercase();
    let fixed = match low.as_str() {
        "are" => Some("is"),
        "were" => Some("was"),
        "have" => Some("has"),
        "do" => Some("does"),
        "don't" | "don’t" => Some("doesn't"),
        "aren't" | "aren’t" => Some("isn't"),
        "weren't" | "weren’t" => Some("wasn't"),
        "haven't" | "haven’t" => Some("hasn't"),
        _ => None,
    };
    if let Some(f) = fixed {
        return f.to_owned();
    }
    if !en_base(&low) {
        return v.to_owned();
    }
    let consonant_y = low.ends_with('y')
        && !low
            .chars()
            .rev()
            .nth(1)
            .is_some_and(|c| "aeiou".contains(c));
    if consonant_y {
        format!("{}ies", &v[..v.len() - 1])
    } else if ["s", "sh", "ch", "x", "z", "o"]
        .iter()
        .any(|e| low.ends_with(e))
    {
        format!("{v}es")
    } else {
        format!("{v}s")
    }
}

/// Resolve a fact's opening pronoun to `name` (SPEC-08 review A): "He leads…" → "Nora leads…",
/// "They work…" → "Nora works…", "His wife…" → "Nora's wife…", "Su hermana pequeña vive…" →
/// "La hermana pequeña de Nora vive…". None when the opening is no such pronoun, the pronoun
/// disagrees with the gender the text gives `name`, or no verb follows a personal pronoun.
fn resolve_to(text: &str, name: &str, gender: Option<char>) -> Option<String> {
    let t = tidy(text);
    let mut words: Vec<&str> = t.split_whitespace().collect();
    while words
        .first()
        .is_some_and(|w| CONNECTORS.contains(&key(w).as_str()))
    {
        words.remove(0);
    }
    let first = *words.first()?;
    let raw = core(first).to_lowercase().replace('’', "'");
    let (base, suffix) = raw.split_once('\'').unwrap_or((raw.as_str(), ""));
    let rest: Vec<String> = words[1..].iter().map(|w| (*w).to_owned()).collect();
    let agrees = |g: char| gender.is_none_or(|k| k == 'x' || k == g);
    match base {
        "he" | "she" | "they" | "él" | "ella" => {
            let g = match base {
                "he" | "él" => Some('m'),
                "she" | "ella" => Some('f'),
                _ => None,
            };
            if g.is_some_and(|g| !agrees(g)) {
                return None;
            }
            let mut rest = rest;
            match suffix {
                "" => {}
                "s" if rest
                    .first()
                    .is_some_and(|w| matches!(key(w).as_str(), "been" | "got")) =>
                {
                    rest.insert(0, "has".into())
                }
                "s" | "re" => rest.insert(0, "is".into()),
                "ve" => rest.insert(0, "has".into()),
                _ => return None,
            }
            let j = rest
                .iter()
                .position(|w| !ADVERBS.contains(&key(w).as_str()) && !key(w).ends_with("ly"))?;
            if j > 2 || !is_finite_verb(&rest[j]) || CLITICS.contains(&key(&rest[j]).as_str()) {
                return None;
            }
            if base == "they" && suffix.is_empty() {
                rest[j] = third_person(&rest[j]);
            }
            Some(format!("{name} {}", rest.join(" ")))
        }
        "his" | "her" | "their" => {
            let g = match base {
                "his" => Some('m'),
                "her" => Some('f'),
                _ => None,
            };
            if g.is_some_and(|g| !agrees(g)) || rest.is_empty() {
                return None;
            }
            Some(format!("{name}'s {}", rest.join(" ")))
        }
        "su" | "sus" => spanish_possessive(base == "sus", &rest, name),
        _ => None,
    }
}

/// The prose as paragraphs of sentences.
pub struct Doc {
    paras: Vec<Vec<String>>,
    /// Folded word → the sentences (paragraph, sentence) holding it, each once, in document
    /// order (for [`Doc::locate`]: one lookup per word of the fact, not one per sentence).
    by_word: HashMap<String, Vec<(usize, usize)>>,
    genders: HashMap<String, char>,
    /// The document subject, and per paragraph whether it names someone else.
    subject: Option<Subject>,
    others: Vec<bool>,
    /// Each sentence as it stands after its own repair (None: it can't stand alone), so the
    /// next sentence repairs from, or joins, a sentence that passes the gate.
    resolved: Vec<Vec<Option<String>>>,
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
    /// Narrative about conversations (the whole sentence), kept and marked.
    Narrative(String),
}

impl Admitted {
    /// The text that becomes a candidate.
    pub fn text(&self) -> &str {
        match self {
            Admitted::AsIs(t)
            | Admitted::Unsplit(t)
            | Admitted::Joined(t)
            | Admitted::Narrative(t) => t,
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
        let subject = document_subject(&paras);
        let mut others: Vec<bool> = paras
            .iter()
            .map(|p| {
                subject
                    .as_ref()
                    .is_none_or(|s| p.iter().any(|x| names_someone_else(x, s)))
            })
            .collect();
        // The subject's gender from the pronouns that open sentences about it, by majority,
        // unless the text already says ("Nora is Mikel's sister").
        let mut genders = genders;
        if let Some(s) = &subject {
            let (mut m, mut f) = (0, 0);
            for (_, para) in paras.iter().enumerate().filter(|(p, _)| !others[*p]) {
                for x in para {
                    let w = x
                        .split_whitespace()
                        .next()
                        .map(|w| core(w).to_lowercase())
                        .unwrap_or_default();
                    match w.split(['\'', '’']).next().unwrap_or("") {
                        "he" | "his" | "él" => m += 1,
                        "she" | "her" | "ella" => f += 1,
                        _ => {}
                    }
                }
            }
            let known = genders.contains_key(&s.key) || genders.contains_key(&s.first_key);
            if !known && m != f {
                genders.insert(s.key.clone(), if m > f { 'm' } else { 'f' });
            }
        }
        // A paragraph that refers to someone it names with the other gender's pronoun names
        // another person (SPEC-08 review J).
        if let Some(s) = &subject {
            let g = genders
                .get(&s.key)
                .or_else(|| genders.get(&s.first_key))
                .copied();
            for (p, para) in paras.iter().enumerate() {
                if !others[p] && other_gender_named(para, s, g) {
                    others[p] = true;
                }
            }
        }
        let mut doc = Self {
            paras,
            by_word,
            genders,
            subject,
            others,
            resolved: Vec::new(),
        };
        doc.resolved = (0..doc.paras.len())
            .map(|p| {
                let mut out: Vec<Option<String>> = Vec::new();
                for (j, s) in doc.paras[p].iter().enumerate() {
                    let r = match check(s) {
                        Ok(()) => Some(tidy(s)),
                        Err(e) if e.opening() => doc.resolve(p, s).map(|x| x.0).or_else(|| {
                            let prev = j.checked_sub(1)?;
                            let ante = out[prev]
                                .clone()
                                .unwrap_or_else(|| doc.paras[p][prev].clone());
                            repair_with(s, &ante, &doc.genders)
                                .map(|x| x.0)
                                .filter(|r| check(r).is_ok())
                        }),
                        Err(_) => None,
                    };
                    out.push(r);
                }
                out
            })
            .collect();
        doc
    }

    /// The document subject as written in the first sentence ("Nora Etxe"), if that sentence
    /// is about one named person (SPEC-08 review A, D).
    pub fn document_subject(&self) -> Option<&str> {
        self.subject.as_ref().map(|s| s.full.as_str())
    }

    /// `text` with its opening pronoun resolved to the document subject, when paragraph `p`
    /// names no one else and the result passes the gate.
    fn resolve(&self, p: usize, text: &str) -> Option<(String, String)> {
        let s = self.subject.as_ref().filter(|_| !self.others[p])?;
        let g = self
            .genders
            .get(&s.key)
            .or_else(|| self.genders.get(&s.first_key))
            .copied();
        let r = resolve_to(text, &s.given, g)?;
        check(&r).is_ok().then(|| (r, s.given.clone()))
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

    /// The position, in reading order over all paragraphs, of the sentence `text` most likely
    /// comes from (≥ 70 % of its content words), for the accounting of SPEC-08 review I.
    pub fn sentence_index(&self, text: &str) -> Option<usize> {
        let (p, i) = self.locate(text)?;
        Some(self.paras[..p].iter().map(Vec::len).sum::<usize>() + i)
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
        let parent_check = loc.map(|(p, i)| check(&self.paras[p][i]));
        let e = match check(fact) {
            Ok(()) => {
                return match (loc, parent_check) {
                    (_, Some(Err(Malformed::Meta))) => Err(Malformed::Meta),
                    (Some((p, i)), Some(Err(Malformed::Narrative))) => {
                        Ok(Admitted::Narrative(tidy(&self.paras[p][i])))
                    }
                    _ => Ok(Admitted::AsIs(tidy(fact))),
                }
            }
            Err(e) => e,
        };
        // A narrative sentence, or a clause of one, is kept whole and marked.
        if e == Malformed::Narrative || parent_check == Some(Err(Malformed::Narrative)) {
            return Ok(Admitted::Narrative(tidy(
                loc.map_or(fact, |(p, i)| self.paras[p][i].as_str()),
            )));
        }
        let Some((p, i)) = loc else {
            return Err(e);
        };
        let parent = &self.paras[p][i];
        let whole = super::normalize(&tidy(fact)) == super::normalize(&tidy(parent));
        if e == Malformed::Meta || parent_check == Some(Err(Malformed::Meta)) {
            // A clause of a meta sentence goes with it.
            return Err(Malformed::Meta);
        }
        if !whole {
            // A pronoun about the document subject (SPEC-08 review A).
            if e.opening() {
                if let Some((r, who)) = self.resolve(p, fact) {
                    return Ok(Admitted::Repaired(r, who));
                }
            }
            // A clause: its own sentence's subject, when the pronoun is not the sentence's
            // first word (then it refers back past this sentence, unless that sentence's own
            // opening resolves to the document subject).
            let antecedent = if opens_with_pronoun_or_verb(parent) {
                self.resolve(p, parent).map(|(r, _)| r)
            } else {
                Some(parent.clone())
            };
            if let Some(a) = antecedent.filter(|_| e.opening()) {
                if let Some((r, who)) = repair_with(fact, &a, &self.genders) {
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
        if let Some((r, who)) = self.resolve(p, s) {
            return Ok(Admitted::Repaired(r, who));
        }
        // The preceding sentence as it stands after its own repair.
        let Some(prev) = i.checked_sub(1).map(|j| {
            self.resolved[p][j]
                .clone()
                .unwrap_or_else(|| self.paras[p][j].clone())
        }) else {
            return Err(if e == Malformed::Lowercase {
                e
            } else {
                Malformed::Pronoun
            });
        };
        let prev = &prev;
        if let Some((r, who)) = repair_with(s, prev, &self.genders) {
            if check(&r).is_ok() {
                return Ok(Admitted::Repaired(r, who));
            }
        }
        if e == Malformed::Lowercase {
            // Only a pronoun opening is joined to its sentence (owner's rule 3).
            return Err(e);
        }
        let stop = if prev.trim_end().ends_with(['.', '!', '?']) {
            ""
        } else {
            "."
        };
        let joined = format!("{}{stop} {}", prev.trim(), s.trim());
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
        Err(Malformed::Pronoun
            | Malformed::NoSubject
            | Malformed::Connector
            | Malformed::Lowercase)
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
            Malformed::Narrative,
        );
        bad(
            "Several one-off conversations covered tax questions and a trip to Japan",
            Malformed::Narrative,
        );
        bad(
            "Separate sessions covered the studio's pricing and the opening date",
            Malformed::Narrative,
        );
        bad(
            "Design review tasks appeared regularly",
            Malformed::Narrative,
        );
        bad("Nora asked about the opening date", Malformed::Meta);
        // SPEC-08 review B: no possessive or lowercase opening.
        bad(
            "His wife is exploring opening a pilates studio",
            Malformed::Pronoun,
        );
        bad("Su hijo Unai tiene 4 años", Malformed::Pronoun);
        bad("Its booking system uses an API key", Malformed::Pronoun);
        bad(
            "a related campaign later shifted to AAPL/MSFT calls using live broker data",
            Malformed::Lowercase,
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
            "Nora has a therapy session every Thursday",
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
            Ok(Admitted::Repaired(
                "Nora opened the studio in March".into(),
                "Nora".into()
            )),
            "across paragraphs to the document subject (SPEC-08 review A)"
        );
    }

    /// SPEC-08 review A, B: the document subject, across paragraphs and headings, only where
    /// a paragraph names no one else; possessives; ES `su`; lowercase fragments.
    #[test]
    fn the_document_subject_resolves_pronouns_where_no_one_else_is_named() {
        let doc = Doc::new(
            "**Work**\n\nAitor Zubia is a data engineer at Txalaparta Analytics in Donostia.\n\n\
             **Personal**\n\nHe lives in Hondarribia. His wife is exploring opening a yoga studio. \
             They also run a small vegetable garden.\n\n\
             Su hermana pequeña vive en Irun.\n\n\
             Mikel is Aitor's cousin and works as a nurse. He cycles to the hospital every day.\n\n\
             Aitor trades options on AAPL, and a related campaign later shifted to AAPL/MSFT calls.",
        );
        assert_eq!(doc.document_subject(), Some("Aitor Zubia"));
        let rep = |t: &str| match doc.admit(t) {
            Ok(Admitted::Repaired(r, who)) => (r, who),
            other => panic!("{t}: {other:?}"),
        };
        assert_eq!(
            rep("He lives in Hondarribia").0,
            "Aitor lives in Hondarribia"
        );
        assert_eq!(
            rep("His wife is exploring opening a yoga studio").0,
            "Aitor's wife is exploring opening a yoga studio"
        );
        assert_eq!(
            rep("They also run a small vegetable garden").0,
            "Aitor also runs a small vegetable garden"
        );
        assert_eq!(
            rep("Su hermana pequeña vive en Irun").0,
            "La hermana pequeña de Aitor vive en Irun"
        );
        // A paragraph that names someone else keeps the old rules: never Aitor; its previous
        // sentence names two people, so it is joined verbatim.
        assert_eq!(
            doc.admit("He cycles to the hospital every day"),
            Ok(Admitted::Joined(
                "Mikel is Aitor's cousin and works as a nurse. He cycles to the hospital every day"
                    .into()
            ))
        );
        // A lowercase fragment: the unsplit sentence.
        assert_eq!(
            doc.admit("a related campaign later shifted to AAPL/MSFT calls"),
            Ok(Admitted::Unsplit(
                "Aitor trades options on AAPL, and a related campaign later shifted to AAPL/MSFT calls".into()
            ))
        );
        // A woman's pronoun never resolves to a subject the text calls "he".
        let doc = Doc::new(
            "Aitor Zubia is a data engineer. He lives in Hondarribia. He works from home.\n\nShe teaches piano on Saturdays.",
        );
        assert!(doc.admit("She teaches piano on Saturdays").is_err());
        assert_eq!(third_person("study"), "studies");
        assert_eq!(third_person("watch"), "watches");
        assert_eq!(third_person("play"), "plays");
        assert_eq!(third_person("ran"), "ran");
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
