use chrono::{Datelike, NaiveDate};

/// Sanitizes a configurable document prefix so it stays short, clean, and always fits on 1 line.
pub fn sanitize_prefix(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if cleaned.is_empty() {
        fallback.to_uppercase()
    } else {
        cleaned
    }
}

/// Generates compact, guaranteed 1-line document number with configurable sequence digit width (3..=8):
/// `{PREFIX}-{YYYY}-{SEQ:0digits}`
/// Default 5 digits: `SDJ-2026-00001`, `INV-2026-00001`, `DO-2026-00001`, `PO-2026-00001`.
pub fn format_compact_number_digits(
    prefix: &str,
    date: NaiveDate,
    seq: i32,
    digits: i32,
) -> String {
    let pfx = sanitize_prefix(prefix, "DOC");
    let width = digits.clamp(3, 8) as usize;
    format!("{pfx}-{}-{seq:0width$}", date.year())
}

/// Generates compact, guaranteed 1-line document number using the default 5-digit sequence width:
/// `{PREFIX}-{YYYY}-{SEQ:05}`
pub fn format_compact_number(prefix: &str, date: NaiveDate, seq: i32) -> String {
    format_compact_number_digits(prefix, date, seq, 5)
}

/// Generates compact 1-line document number for orders (replaces legacy long KKM format).
pub fn format_document_number(
    prefix: &str,
    monthly_seq: i32,
    _customer_code: &str,
    date: NaiveDate,
) -> String {
    format_compact_number(prefix, date, monthly_seq)
}

/// Returns true if a document number already uses the compact 1-line format (no `/` or `,`).
pub fn is_compact_doc_number(doc_no: &str) -> bool {
    let s = doc_no.trim();
    !s.is_empty() && !s.contains('/') && !s.contains(',') && s.len() <= 20
}

/// Derives Invoice or Delivery Order number from an existing Quotation number
/// by swapping the prefix before the first `-`.
/// Example: `SDJ-2612-001` -> `INV-2612-001`
pub fn swap_document_prefix(quotation_no: &str, new_prefix: &str) -> String {
    let pfx = sanitize_prefix(new_prefix, "DOC");
    if let Some((_, rest)) = quotation_no.split_once('-') {
        format!("{pfx}-{rest}")
    } else {
        format!("{pfx}-{quotation_no}")
    }
}

/// Aging buckets matching the exact labels in DASHBOARD - KKM.
pub fn aging_bucket(days: i64) -> &'static str {
    if days < 7 {
        "<7 HARI"
    } else if days < 14 {
        "7-14 HARI"
    } else if days <= 30 {
        "14-30 HARI"
    } else if days < 60 {
        "1-2 BULAN"
    } else {
        "> 2 BULAN"
    }
}

/// Indonesian month name for printed documents (e.g., "Samarinda, 25 Desember 2026").
pub fn format_date_id(date: NaiveDate) -> String {
    let month = match date.month() {
        1 => "Januari",
        2 => "Februari",
        3 => "Maret",
        4 => "April",
        5 => "Mei",
        6 => "Juni",
        7 => "Juli",
        8 => "Agustus",
        9 => "September",
        10 => "Oktober",
        11 => "November",
        12 => "Desember",
        _ => "",
    };
    format!("{:02} {} {}", date.day(), month, date.year())
}

/// Formats ISO date (`YYYY-MM-DD`) or ISO timestamp (`YYYY-MM-DDTHH:MM...`) into Indonesian `DD-MM-YYYY` (or `DD-MM-YYYY HH:MM`).
pub fn format_ddmmyyyy(raw: &str) -> String {
    let s = raw.trim();
    if s.len() < 10 {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    if bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        let yyyy = &s[0..4];
        let mm = &s[5..7];
        let dd = &s[8..10];
        if s.len() >= 16 && (bytes[10] == b'T' || bytes[10] == b' ') && bytes[13] == b':' {
            let hhmm = &s[11..16];
            return format!("{dd}-{mm}-{yyyy} {hhmm}");
        }
        if s.len() == 10 {
            return format!("{dd}-{mm}-{yyyy}");
        }
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compact_1line_numbering() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 17).unwrap();
        let q = format_document_number("SDJ", 1, "ID003", d);
        assert_eq!(q, "SDJ-2026-00001");
        assert!(is_compact_doc_number(&q));
        assert_eq!(swap_document_prefix(&q, "INV"), "INV-2026-00001");
        assert_eq!(swap_document_prefix(&q, "SJ"), "SJ-2026-00001");
        assert_eq!(
            format_compact_number_digits("SDJ", d, 7, 4),
            "SDJ-2026-0007"
        );
        assert_eq!(
            format_compact_number_digits("SDJ", d, 7, 6),
            "SDJ-2026-000007"
        );
        assert!(!is_compact_doc_number("KKM-001/ID003/2026/001/17"));
        assert_eq!(sanitize_prefix("  sdj/2026! ", "SDJ"), "SDJ2026");
        assert_eq!(sanitize_prefix("   ", "PB"), "PB");
    }

    #[test]
    fn test_aging_buckets() {
        assert_eq!(aging_bucket(0), "<7 HARI");
        assert_eq!(aging_bucket(6), "<7 HARI");
        assert_eq!(aging_bucket(7), "7-14 HARI");
        assert_eq!(aging_bucket(30), "14-30 HARI");
        assert_eq!(aging_bucket(45), "1-2 BULAN");
        assert_eq!(aging_bucket(90), "> 2 BULAN");
    }

    #[test]
    fn test_format_ddmmyyyy() {
        assert_eq!(format_ddmmyyyy("2026-12-29"), "29-12-2026");
        assert_eq!(
            format_ddmmyyyy("2026-12-29T08:15:30+08:00"),
            "29-12-2026 08:15"
        );
        assert_eq!(format_ddmmyyyy("-"), "-");
        assert_eq!(format_ddmmyyyy("SDJ-2612-001"), "SDJ-2612-001");
    }
}
