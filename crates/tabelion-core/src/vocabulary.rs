//! The canonical label vocabulary (SPEC-07.2 §2, ADR-0019): the label *names* agents may ask
//! for, published in the door's tool descriptions. It says nothing about which labels an owner
//! uses. The protected tier follows docs/PROTECTED-LABELS.md.

/// Every canonical label, general first, then the protected tier.
pub const CANONICAL: &[&str] = &[
    "work",
    "projects",
    "preferences",
    "food",
    "travel",
    "contact",
    "health",
    "mental",
    "legal",
    "finance",
    "family",
    "minor",
    "pii",
    "credentials",
];

/// The protected tier: identifiers inside these stay redacted unless `pii` is granted, and
/// the owner can't exempt them from redaction (ADR-0020).
pub const PROTECTED: &[&str] = &[
    "health",
    "mental",
    "legal",
    "finance",
    "family",
    "minor",
    "pii",
    "credentials",
];

/// Is `label` in the canonical vocabulary?
pub fn is_canonical(label: &str) -> bool {
    CANONICAL.contains(&label)
}

/// Is `label` in the protected tier?
pub fn is_protected(label: &str) -> bool {
    PROTECTED.contains(&label)
}

/// The canonical label an unknown one most likely meant (a plural, or one or two edits away),
/// for a "did you mean" hint.
pub fn suggest(label: &str) -> Option<&'static str> {
    let l = label.trim().to_lowercase();
    if let Some(c) = CANONICAL.iter().find(|c| l.strip_suffix('s') == Some(c)) {
        return Some(c);
    }
    CANONICAL
        .iter()
        .map(|c| (edit_distance(&l, c), *c))
        .filter(|(d, c)| *d <= 2 && *d < c.len() / 2 + 1)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
}

/// Words that name a label in a question (SPEC-09 §10, ADR-0025): the label's own name and
/// common synonyms, English and Spanish, accent-folded and lower-case. A search also returns
/// memories carrying a label its query names ("where do I work?" → `work`).
const LABEL_WORDS: &[(&str, &[&str])] = &[
    (
        "work",
        &[
            "work",
            "works",
            "working",
            "worked",
            "job",
            "jobs",
            "employer",
            "employers",
            "company",
            "companies",
            "career",
            "office",
            "boss",
            "colleague",
            "colleagues",
            "workplace",
            "profession",
            "occupation",
            "employed",
            "trabajo",
            "trabajos",
            "trabajar",
            "trabajas",
            "trabaja",
            "empresa",
            "empresas",
            "empleo",
            "empleador",
            "jefe",
            "jefa",
            "oficina",
            "profesion",
            "carrera",
            "curro",
        ],
    ),
    (
        "projects",
        &[
            "project",
            "projects",
            "startup",
            "proyecto",
            "proyectos",
            "emprendimiento",
        ],
    ),
    (
        "preferences",
        &[
            "preference",
            "preferences",
            "prefer",
            "prefers",
            "favourite",
            "favorite",
            "favourites",
            "favorites",
            "preferencia",
            "preferencias",
            "prefiero",
            "prefiere",
            "favorito",
            "favorita",
            "favoritos",
            "favoritas",
        ],
    ),
    (
        "food",
        &[
            "food",
            "foods",
            "eat",
            "eats",
            "eating",
            "diet",
            "cook",
            "cooking",
            "meal",
            "meals",
            "drink",
            "drinks",
            "restaurant",
            "restaurants",
            "comida",
            "comidas",
            "comer",
            "dieta",
            "cocinar",
            "cocina",
            "bebida",
            "bebidas",
            "beber",
            "restaurante",
            "restaurantes",
        ],
    ),
    (
        "travel",
        &[
            "travel",
            "travels",
            "travelling",
            "traveling",
            "trip",
            "trips",
            "holiday",
            "holidays",
            "vacation",
            "vacations",
            "flight",
            "flights",
            "viaje",
            "viajes",
            "viajar",
            "vacaciones",
            "vuelo",
            "vuelos",
        ],
    ),
    (
        "contact",
        &[
            "contact",
            "contacts",
            "phone",
            "email",
            "address",
            "live",
            "lives",
            "living",
            "contacto",
            "contactos",
            "telefono",
            "movil",
            "correo",
            "direccion",
            "vivo",
            "vive",
            "vives",
        ],
    ),
    (
        "health",
        &[
            "health",
            "healthy",
            "doctor",
            "doctors",
            "medical",
            "medication",
            "medications",
            "medicine",
            "illness",
            "allergy",
            "allergies",
            "allergic",
            "salud",
            "medico",
            "medica",
            "medicina",
            "medicacion",
            "alergia",
            "alergias",
            "alergico",
            "enfermedad",
        ],
    ),
    (
        "mental",
        &[
            "mental",
            "therapy",
            "therapist",
            "psychologist",
            "psychiatrist",
            "anxiety",
            "stress",
            "depression",
            "terapia",
            "terapeuta",
            "psicologo",
            "psicologa",
            "psiquiatra",
            "ansiedad",
            "estres",
            "depresion",
        ],
    ),
    (
        "legal",
        &[
            "legal", "lawyer", "lawyers", "court", "lawsuit", "abogado", "abogada", "juicio",
            "demanda", "tribunal",
        ],
    ),
    (
        "finance",
        &[
            "finance",
            "finances",
            "financial",
            "money",
            "salary",
            "savings",
            "bank",
            "banks",
            "invest",
            "investing",
            "investment",
            "investments",
            "stocks",
            "shares",
            "debt",
            "mortgage",
            "dinero",
            "sueldo",
            "salario",
            "ahorros",
            "banco",
            "bancos",
            "inversion",
            "inversiones",
            "acciones",
            "deuda",
            "hipoteca",
            "finanzas",
        ],
    ),
    (
        "family",
        &[
            "family",
            "wife",
            "husband",
            "son",
            "sons",
            "daughter",
            "daughters",
            "parents",
            "mother",
            "father",
            "mom",
            "mum",
            "dad",
            "brother",
            "brothers",
            "sister",
            "sisters",
            "kids",
            "children",
            "child",
            "partner",
            "familia",
            "mujer",
            "esposa",
            "marido",
            "esposo",
            "hijo",
            "hijos",
            "hija",
            "hijas",
            "padres",
            "madre",
            "padre",
            "hermano",
            "hermanos",
            "hermana",
            "hermanas",
            "pareja",
        ],
    ),
    (
        "minor",
        &[
            "minor", "minors", "school", "schools", "colegio", "escuela", "ikastola", "menor",
            "menores",
        ],
    ),
    (
        "pii",
        &[
            "pii",
            "passport",
            "birthday",
            "birthdate",
            "dni",
            "nif",
            "ssn",
            "pasaporte",
            "nacimiento",
            "cumpleanos",
        ],
    ),
    (
        "credentials",
        &[
            "password",
            "passwords",
            "credentials",
            "login",
            "pin",
            "contrasena",
            "contrasenas",
            "clave",
            "claves",
            "credenciales",
        ],
    ),
];

fn fold_word(w: &str) -> String {
    w.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// The labels a query names, in vocabulary order (SPEC-09 §10, ADR-0025).
pub fn labels_named(query: &str) -> Vec<&'static str> {
    let words: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(fold_word)
        .collect();
    LABEL_WORDS
        .iter()
        .filter(|(_, ws)| words.iter().any(|w| ws.contains(&w.as_str())))
        .map(|(l, _)| *l)
        .collect()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_name_labels() {
        assert_eq!(labels_named("where do I work?"), ["work"]);
        assert_eq!(labels_named("¿Dónde trabajo?"), ["work"]);
        assert_eq!(labels_named("what is my wife's name"), ["family"]);
        assert_eq!(labels_named("¿Cómo se llama mi mujer?"), ["family"]);
        assert_eq!(labels_named("how much money do I save"), ["finance"]);
        assert_eq!(labels_named("my salary and my job"), ["work", "finance"]);
        assert!(labels_named("tell me something").is_empty());
        // "Cómo" folds to "como", which must not read as "I eat".
        assert!(labels_named("¿Cómo estás?").is_empty());
        // Every label of the vocabulary has its words, and only those.
        for (l, ws) in LABEL_WORDS {
            assert!(is_canonical(l), "{l}");
            assert!(ws.iter().all(|w| *w == fold_word(w)), "{l}: folded");
        }
        assert_eq!(LABEL_WORDS.len(), CANONICAL.len());
    }

    #[test]
    fn vocabulary_and_suggestions() {
        assert!(PROTECTED.iter().all(|p| is_canonical(p)));
        assert!(is_canonical("contact") && !is_canonical("contacts"));
        assert_eq!(suggest("contacts"), Some("contact"));
        assert_eq!(suggest("helth"), Some("health"));
        assert_eq!(suggest("Finances"), Some("finance"));
        assert_eq!(suggest("banana"), None);
        assert_eq!(suggest("pi"), Some("pii"));
        assert_eq!(suggest("xyzzy"), None);
        assert!(is_protected("family") && !is_protected("contact"));
    }
}
