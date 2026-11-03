//! Timestamps in exports: Unix seconds as floats (ChatGPT), RFC 3339 strings (Claude).

/// Unix seconds (float) → ms. Non-finite, negative or absurd → `None`.
pub fn secs_to_ms(s: f64) -> Option<i64> {
    if !s.is_finite() || !(0.0..=1.0e11).contains(&s) {
        return None;
    }
    Some((s * 1000.0) as i64)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn num(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// RFC 3339 (`2024-05-01T10:20:30.123456Z`, `…+02:00`) → unix ms. Anything else → `None`.
pub fn rfc3339_to_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 20 || !s.is_ascii() {
        return None;
    }
    let (date, rest) = s.split_at(10);
    let mut d = date.split('-');
    let (y, mo, da) = (num(d.next()?)?, num(d.next()?)?, num(d.next()?)?);
    if d.next().is_some() || !(1..=12).contains(&mo) || !(1..=31).contains(&da) {
        return None;
    }
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let (hh, mm, ss) = (
        num(rest.get(0..2)?)?,
        num(rest.get(3..5)?)?,
        num(rest.get(6..8)?)?,
    );
    if rest.get(2..3)? != ":" || rest.get(5..6)? != ":" || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut tail = rest.get(8..)?;
    let mut ms = 0;
    if let Some(frac) = tail.strip_prefix('.') {
        let digits = frac.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let f = &frac[..digits];
        ms = num(&format!("{:0<3}", &f[..f.len().min(3)]))?;
        tail = &frac[digits..];
    }
    let offset_min = match tail {
        "Z" | "z" => 0,
        t if t.len() == 6 && (t.starts_with('+') || t.starts_with('-')) && &t[3..4] == ":" => {
            let v = num(&t[1..3])? * 60 + num(&t[4..6])?;
            if t.starts_with('-') {
                -v
            } else {
                v
            }
        }
        _ => return None,
    };
    let secs = days_from_civil(y, mo, da) * 86_400 + hh * 3600 + mm * 60 + ss - offset_min * 60;
    Some(secs * 1000 + ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_instants() {
        assert_eq!(rfc3339_to_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            rfc3339_to_ms("2026-11-02T00:00:00.000000Z"),
            Some(1_793_577_600_000)
        );
        assert_eq!(
            rfc3339_to_ms("2026-11-02T02:00:00.5+02:00"),
            Some(1_793_577_600_500)
        );
        assert_eq!(rfc3339_to_ms("2000-02-29T12:00:00Z"), Some(951_825_600_000));
        for bad in [
            "",
            "yesterday",
            "2026-13-01T00:00:00Z",
            "2026-11-02T25:00:00Z",
            "2026-11-02T00:00:00",
            "２０２６-11-02T00:00:00Z",
        ] {
            assert_eq!(rfc3339_to_ms(bad), None, "{bad}");
        }
        assert_eq!(secs_to_ms(1.5), Some(1500));
        assert_eq!(secs_to_ms(f64::NAN), None);
        assert_eq!(secs_to_ms(-1.0), None);
    }
}
