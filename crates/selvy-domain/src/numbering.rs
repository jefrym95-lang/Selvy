use chrono::{Datelike, NaiveDate};

/// Generates KKM-compatible document number:
/// `{PREFIX}-{SEQ:03}/{CUSTOMER_CODE}/{YYYY}/{MM:03}/{DD:02}`
/// Example: `KKM-001/ID003/2026/001/17`
pub fn format_document_number(
    prefix: &str,
    daily_seq: i32,
    customer_code: &str,
    date: NaiveDate,
) -> String {
    format!(
        "{}-{:03}/{}/{:04}/{:03}/{:02}",
        prefix.trim().to_uppercase(),
        daily_seq,
        customer_code.trim().to_uppercase(),
        date.year(),
        date.month(),
        date.day()
    )
}

/// Derives Invoice or Delivery Order number from an existing Quotation number
/// by swapping the prefix before the first `-`.
/// Example: `KKM-001/ID003/2026/001/17` -> `INV-001/ID003/2026/001/17`
pub fn swap_document_prefix(quotation_no: &str, new_prefix: &str) -> String {
    if let Some((_, rest)) = quotation_no.split_once('-') {
        format!("{}-{}", new_prefix.trim().to_uppercase(), rest)
    } else {
        format!("{}-{}", new_prefix.trim().to_uppercase(), quotation_no)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_kkm_numbering_matches_sheet() {
        let d = NaiveDate::from_ymd_opt(2026, 1, 17).unwrap();
        let q = format_document_number("KKM", 1, "ID003", d);
        assert_eq!(q, "KKM-001/ID003/2026/001/17");
        assert_eq!(swap_document_prefix(&q, "INV"), "INV-001/ID003/2026/001/17");
        assert_eq!(swap_document_prefix(&q, "DO"), "DO-001/ID003/2026/001/17");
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
}
