//! Terminal output: colour only on a TTY, safe display of untrusted text, times, tables, id
//! prefixes.

use std::io::IsTerminal;

use anyhow::Result;

use crate::args::usage;

fn colour_ok(tty: bool) -> bool {
    tty && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").map_or(true, |t| t != "dumb")
}

fn paint(code: &str, s: &str, tty: bool) -> String {
    if colour_ok(tty) {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_owned()
    }
}

/// Green on a stdout TTY.
pub fn green(s: &str) -> String {
    paint("32", s, std::io::stdout().is_terminal())
}

/// Yellow on a stdout TTY.
pub fn yellow(s: &str) -> String {
    paint("33", s, std::io::stdout().is_terminal())
}

/// Red on a stdout TTY.
pub fn red(s: &str) -> String {
    paint("31", s, std::io::stdout().is_terminal())
}

/// Dim on a stdout TTY.
pub fn dim(s: &str) -> String {
    paint("2", s, std::io::stdout().is_terminal())
}

/// Red on a stderr TTY.
pub fn red_err(s: &str) -> String {
    paint("31", s, std::io::stderr().is_terminal())
}

/// Text from agents or memories made safe for a terminal: control characters (including
/// escape sequences an agent could use to rewrite the screen) become `�`; line breaks become
/// spaces.
pub fn clean(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => ' ',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// First `n` characters of `s` (cleaned), with `…` if cut.
pub fn excerpt(s: &str, n: usize) -> String {
    let c = clean(s);
    if c.chars().count() <= n {
        c
    } else {
        let mut out: String = c.chars().take(n.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Short id shown in tables (first 8 hex digits).
pub fn short(id: &impl ToString) -> String {
    id.to_string().chars().take(8).collect()
}

/// Find the one item whose id starts with `prefix` (at least 4 characters, case-insensitive).
pub fn by_prefix<'a, T>(
    items: impl IntoIterator<Item = &'a T>,
    id: impl Fn(&T) -> String,
    prefix: &str,
    what: &str,
) -> Result<&'a T> {
    let p = prefix.trim().to_ascii_lowercase();
    if p.len() < 4 {
        return Err(usage(format!(
            "give at least 4 characters of the {what} id"
        )));
    }
    let hits: Vec<&T> = items
        .into_iter()
        .filter(|t| id(t).to_ascii_lowercase().starts_with(&p))
        .collect();
    match hits.len() {
        1 => Ok(hits[0]),
        0 => anyhow::bail!("no {what} with id {prefix}"),
        n => anyhow::bail!("{n} {what}s start with {prefix}; give more characters"),
    }
}

/// Unix ms → `YYYY-MM-DD HH:MM` UTC.
pub fn utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// A duration in seconds as `2d 3h`, `5h 10m`, `4m`, `<1m`.
pub fn span(secs: i64) -> String {
    let (d, h, m) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60);
    match (d, h, m) {
        (0, 0, 0) => "<1m".into(),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

/// Now, unix ms.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// Print rows as left-aligned columns (last column unpadded).
pub fn table(header: &[&str], rows: &[Vec<String>]) {
    let n = header.len();
    let mut w: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate().take(n) {
            w[i] = w[i].max(c.chars().count());
        }
    }
    let line = |cells: Vec<String>| {
        let mut s = String::new();
        for (i, c) in cells.iter().enumerate() {
            if i + 1 < cells.len() {
                let pad = w[i].saturating_sub(c.chars().count());
                s.push_str(c);
                s.push_str(&" ".repeat(pad + 2));
            } else {
                s.push_str(c);
            }
        }
        s.trim_end().to_owned()
    };
    println!(
        "{}",
        dim(&line(header.iter().map(|h| (*h).to_owned()).collect()))
    );
    for r in rows {
        println!("{}", line(r.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formats_known_instants() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(1_793_577_600_000), "2026-11-02 00:00");
        assert_eq!(utc(951_825_600_000), "2000-02-29 12:00");
        assert_eq!(utc(-1000), "1969-12-31 23:59");
    }

    #[test]
    fn spans_and_excerpts() {
        assert_eq!(span(30), "<1m");
        assert_eq!(span(600), "10m");
        assert_eq!(span(3_660), "1h 1m");
        assert_eq!(span(90_000), "1d 1h");
        assert_eq!(excerpt("abcdef", 4), "abc…");
        assert_eq!(excerpt("ab\ncd", 10), "ab cd");
    }

    #[test]
    fn clean_neutralises_terminal_escapes() {
        let evil = "ok\x1b]0;pwned\x07\x1b[2Jdone";
        let c = clean(evil);
        assert!(!c.contains('\x1b') && !c.contains('\x07'));
        assert!(c.starts_with("ok") && c.ends_with("done"));
    }

    #[test]
    fn prefixes_must_be_unique_and_long_enough() {
        let ids = vec![
            "abcd1234".to_owned(),
            "abcd5678".to_owned(),
            "ffff0000".into(),
        ];
        let f = |s: &String| s.clone();
        assert_eq!(
            by_prefix(&ids, f, "ABCD1", "memory").expect("one"),
            "abcd1234"
        );
        assert!(by_prefix(&ids, f, "abcd", "memory").is_err(), "ambiguous");
        assert!(by_prefix(&ids, f, "abc", "memory").is_err(), "too short");
        assert!(by_prefix(&ids, f, "0000", "memory").is_err(), "absent");
    }
}
