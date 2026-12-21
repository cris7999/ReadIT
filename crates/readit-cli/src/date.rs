//! Dates as PDF writes them: `D:YYYYMMDDHHmmSSOHH'mm'` (ISO 32000-2 §7.9.4).

/// `text` as `YYYY-MM-DD HH:MM:SS` plus its time zone, or `None` if it is
/// not a PDF date. Everything after the year may be missing.
pub fn format_pdf_date(text: &str) -> Option<String> {
    let text = text.strip_prefix("D:").unwrap_or(text);
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if !(4..=14).contains(&digits) || digits % 2 != 0 {
        return None;
    }
    // Each field: its position in the digits, its default and its range.
    let fields = [
        (0, 4, 0, 0..=9999),
        (4, 2, 1, 1..=12),
        (6, 2, 1, 1..=31),
        (8, 2, 0, 0..=23),
        (10, 2, 0, 0..=59),
        (12, 2, 0, 0..=59),
    ];
    let mut values = [0u32; 6];
    for (value, (start, len, default, range)) in values.iter_mut().zip(fields) {
        *value = match text
            .get(start..start + len)
            .filter(|_| start + len <= digits)
        {
            Some(field) => field.parse().ok().filter(|v| range.contains(v))?,
            None => default,
        };
    }
    let [year, month, day, hour, minute, second] = values;
    let zone = time_zone(&text[digits..])?;
    Some(format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}{zone}"
    ))
}

/// The part after the digits: nothing, `Z`, or `+HH`, `+HH'mm` or `+HH'mm'`
/// (or with `-`), shown as ` UTC` or ` +HH:MM`.
fn time_zone(text: &str) -> Option<String> {
    let sign = match text.chars().next() {
        None => return Some(String::new()),
        Some('Z') if text.len() == 1 => return Some(" UTC".to_string()),
        Some(sign @ ('+' | '-')) => sign,
        Some(_) => return None,
    };
    let hours = two_digits(text.get(1..3)?, 23)?;
    let minutes = zone_minutes(&text[3..])?;
    Some(format!(" {sign}{hours:02}:{minutes:02}"))
}

/// What follows the hours of a time zone: nothing, `'`, `'mm` or `'mm'`.
fn zone_minutes(rest: &str) -> Option<u32> {
    if rest.is_empty() || rest == "'" {
        return Some(0);
    }
    let rest = rest.strip_prefix('\'')?;
    two_digits(rest.strip_suffix('\'').unwrap_or(rest), 59)
}

/// `part` if it is exactly two digits making at most `max`.
fn two_digits(part: &str, max: u32) -> Option<u32> {
    let digits = part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
    part.parse().ok().filter(|v| digits && *v <= max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_date_shows_its_offset() {
        assert_eq!(
            format_pdf_date("D:20231215103000+01'00'").as_deref(),
            Some("2023-12-15 10:30:00 +01:00")
        );
        assert_eq!(
            format_pdf_date("D:20231215103000-05'30").as_deref(),
            Some("2023-12-15 10:30:00 -05:30")
        );
        assert_eq!(
            format_pdf_date("D:20231215103000Z").as_deref(),
            Some("2023-12-15 10:30:00 UTC")
        );
    }

    #[test]
    fn missing_parts_take_their_defaults() {
        assert_eq!(
            format_pdf_date("D:2023").as_deref(),
            Some("2023-01-01 00:00:00")
        );
        assert_eq!(
            format_pdf_date("D:202312").as_deref(),
            Some("2023-12-01 00:00:00")
        );
        assert_eq!(
            format_pdf_date("20231215").as_deref(),
            Some("2023-12-15 00:00:00")
        );
        assert_eq!(
            format_pdf_date("D:2023121510+02").as_deref(),
            Some("2023-12-15 10:00:00 +02:00")
        );
    }

    #[test]
    fn text_that_is_not_a_date_is_none() {
        for text in [
            "",
            "D:",
            "yesterday",
            "D:20x3",
            "D:2023121",
            "D:20231215103000+1",
            "D:20231315",
            "D:20231200",
            "D:20231215250000",
            "D:2023121510+02'00'junk",
            "D:20231215103000Zjunk",
            "D:2023121510+24",
            "D:2023121510+01'60'",
            "D:2023121510+01'5'",
        ] {
            assert_eq!(format_pdf_date(text), None, "{text}");
        }
    }
}
