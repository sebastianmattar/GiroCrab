//! Amounts, days, IBANs and script strings as the print report writes them.

use icu_normalizer::DecomposingNormalizerBorrowed;
use jiff::civil::Date;

use super::PrintReportFormat;

/// Symbol and fraction digits of a currency; unknown codes print as the code.
fn currency(code: &str) -> (&str, u32) {
    match code {
        "EUR" => ("€", 2),
        "USD" => ("$", 2),
        "GBP" => ("£", 2),
        "JPY" => ("¥", 0),
        _ => (code, 2),
    }
}

/// "−1.234,56 €" / "−€1,234.56": like the platforms' currency formatter, with a real
/// minus sign (U+2212). An empty code means EUR.
pub(crate) fn money(cents: i64, code: &str, f: &PrintReportFormat) -> String {
    let code = if code.is_empty() {
        "EUR".to_string()
    } else {
        code.to_uppercase()
    };
    let (symbol, digits) = currency(&code);
    let abs = cents.unsigned_abs();
    let (units, fraction) = if digits == 0 {
        // Half to even, like the platforms' formatters.
        let (q, r) = (abs / 100, abs % 100);
        (
            if r > 50 || (r == 50 && !q.is_multiple_of(2)) {
                q + 1
            } else {
                q
            },
            None,
        )
    } else {
        (abs / 100, Some(abs % 100))
    };
    let mut number = group(units, &f.grouping_separator);
    if let Some(fraction) = fraction {
        number.push_str(&f.decimal_separator);
        number.push_str(&format!("{fraction:02}"));
    }
    let separator = if f.symbol_separator.is_empty() && symbol.chars().any(char::is_alphabetic) {
        "\u{a0}"
    } else {
        f.symbol_separator.as_str()
    };
    let sign = if cents < 0 { "\u{2212}" } else { "" };
    if f.symbol_before {
        format!("{sign}{symbol}{separator}{number}")
    } else {
        format!("{sign}{number}{separator}{symbol}")
    }
}

/// Digits in groups of three.
fn group(n: u64, separator: &str) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 * separator.len());
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(separator);
        }
        out.push(c);
    }
    out
}

/// An ISO day by the pattern of `f`; anything that is no day stays as it is.
pub(crate) fn day(iso: &str, f: &PrintReportFormat) -> String {
    let Some(d) = parse_day(iso) else {
        return iso.to_string();
    };
    let pattern = f.date_pattern.as_str();
    let mut out = String::with_capacity(pattern.len() + 2);
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if let Some(r) = rest.strip_prefix("yyyy") {
            out.push_str(&format!("{:04}", d.year()));
            rest = r;
        } else if let Some(r) = rest.strip_prefix("MM") {
            out.push_str(&format!("{:02}", d.month()));
            rest = r;
        } else if let Some(r) = rest.strip_prefix("dd") {
            out.push_str(&format!("{:02}", d.day()));
            rest = r;
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

pub(crate) fn parse_day(iso: &str) -> Option<Date> {
    Date::strptime("%Y-%m-%d", iso).ok()
}

/// "DE02 1203 0000 0000 2020 51".
pub(crate) fn iban_groups(iban: &str) -> String {
    let mut out = String::with_capacity(iban.len() + iban.len() / 4);
    for (i, c) in iban.chars().enumerate() {
        if i > 0 && i.is_multiple_of(4) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// A JSON string literal that is safe inside a `<script>` element: `/` and `<` are
/// escaped, so neither `</script>` nor `<!--<script>` can close it or switch the HTML
/// tokenizer into the script's escaped states.
pub(crate) fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' => out.push_str("\\/"),
            '<' => out.push_str("\\u003c"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// First non-empty line, trimmed.
pub(crate) fn first_line(s: &str) -> &str {
    s.split(is_newline)
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{b}' | '\u{c}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// Equal when case and diacritics are ignored ("Übertrag" = "ubertrag").
pub(crate) fn same_text(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

fn fold(s: &str) -> String {
    let lower: String = s
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| {
            if c == 'ß' {
                "ss".to_string()
            } else {
                c.to_string()
            }
        })
        .collect();
    DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&lower)
        .chars()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}

fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}
