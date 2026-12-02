use super::sensitive_format::{is_cn_mobile, is_date, is_email};

use super::scan::ColumnHint;

/// Column-name markers that keep a column out of L3 even when a project lists
/// it in the whitelist. Matching ignores case, punctuation and separators, so
/// `phone_number`, `PhoneNumber` and `PHONE-NUMBER` all match.
const SENSITIVE_MARKERS: &[&str] = &[
    "phone",
    "mobile",
    "telephone",
    "手机",
    "电话",
    "identity",
    "idcard",
    "idnumber",
    "passport",
    "身份证",
    "证件",
    "护照",
    "email",
    "mail",
    "邮箱",
    "card",
    "iban",
    "account",
    "卡号",
    "账号",
    "账户",
    "address",
    "住址",
    "地址",
    "password",
    "passwd",
    "secret",
    "token",
    "apikey",
    "密码",
    "密钥",
    "birth",
    "dob",
    "生日",
    "出生",
];

/// Normalises a column name for whitelist and sensitivity matching: lower
/// case, letters and digits only (`order_id` and `Order ID` are equal).
pub(super) fn normalized(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(super) fn is_sensitive(header: &str) -> bool {
    let name = normalized(header);
    SENSITIVE_MARKERS.iter().any(|marker| name.contains(marker))
}

pub(super) fn infer_kind(samples: &[String]) -> &'static str {
    if samples.is_empty() {
        return "unknown";
    }
    if samples.iter().all(|value| value.parse::<f64>().is_ok()) {
        return "number";
    }
    if samples
        .iter()
        .all(|value| matches!(value.to_ascii_lowercase().as_str(), "true" | "false"))
    {
        return "bool";
    }
    if samples.iter().all(|value| value.starts_with('{')) {
        return "object";
    }
    if samples.iter().all(|value| value.starts_with('[')) {
        return "array";
    }
    "text"
}

/// Whether the sampled values look like data that must not leave the device,
/// whatever the column is called. Errs towards false positives: a wrongly
/// withheld column only loses a sample.
///
/// One hit is enough. A majority vote would let a sparse secret through — a
/// single API key among otherwise ordinary values is still a secret.
pub(super) fn content_sensitive(samples: &[String]) -> bool {
    samples.iter().any(|value| {
        is_email(value)
            || is_cn_mobile(value)
            || is_intl_phone(value)
            || is_us_ssn(value)
            || is_id_card(value)
            || is_bank_card(value)
            || is_address(value)
            || is_en_address(value)
            || is_secret(value)
    })
}

/// Infers the dominant value family from up to five samples.
pub(super) fn infer_hint(samples: &[String]) -> ColumnHint {
    if samples.is_empty() {
        return ColumnHint::Other;
    }
    let threshold = if samples.len() >= 3 { 3 } else { samples.len() };
    let email = samples.iter().filter(|value| is_email(value)).count();
    if email >= threshold {
        return ColumnHint::Email;
    }
    let phone = samples.iter().filter(|value| is_cn_mobile(value)).count();
    if phone >= threshold {
        return ColumnHint::Phone;
    }
    let date = samples.iter().filter(|value| is_date(value)).count();
    if date >= threshold {
        return ColumnHint::Date;
    }
    ColumnHint::Other
}

fn is_id_card(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    bytes.len() == 18
        && bytes[..17].iter().all(u8::is_ascii_digit)
        && (bytes[17].is_ascii_digit() || bytes[17] == b'x' || bytes[17] == b'X')
}

fn is_bank_card(value: &str) -> bool {
    let value = value.trim();
    if value.chars().any(|character| !character.is_ascii_digit()) {
        return false;
    }
    if !(13..=19).contains(&value.len()) {
        return false;
    }
    let mut sum = 0u32;
    for (index, byte) in value.bytes().rev().enumerate() {
        let mut digit = u32::from(byte - b'0');
        if index % 2 == 1 {
            digit *= 2;
            if digit > 9 {
                digit -= 9;
            }
        }
        sum += digit;
    }
    sum.is_multiple_of(10)
}

/// E.164-style numbers: a leading `+` and 7..=15 digits, optionally spaced.
fn is_intl_phone(value: &str) -> bool {
    let value = value.trim();
    if !value.starts_with('+') {
        return false;
    }
    let digits = value.chars().filter(|c| c.is_ascii_digit()).count();
    (7..=15).contains(&digits)
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'))
}

/// US social security number, `123-45-6789`.
fn is_us_ssn(value: &str) -> bool {
    let bytes = value.trim().as_bytes();
    bytes.len() == 11
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            3 | 6 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// English street addresses: a house number plus a street/designator word.
fn is_en_address(value: &str) -> bool {
    let lower = value.trim().to_lowercase();
    if lower.chars().count() < 8 || !lower.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    const MARKERS: &[&str] = &[
        "st",
        "street",
        "ave",
        "avenue",
        "rd",
        "road",
        "blvd",
        "boulevard",
        "ln",
        "lane",
        "dr",
        "drive",
        "hwy",
        "highway",
        "apt",
        "suite",
        "ste",
        "flat",
        "court",
        "ct",
        "place",
        "pl",
        "parkway",
        "pkwy",
        "terrace",
        "ter",
    ];
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| MARKERS.contains(&word))
}

/// Prefixes of well-known token formats; the body charset is not restricted
/// because real keys use punctuation the generic heuristic would reject.
const SECRET_PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "eyJ",
];

fn is_secret(value: &str) -> bool {
    let value = value.trim();
    if value.len() >= 8
        && !value.chars().any(char::is_whitespace)
        && SECRET_PREFIXES
            .iter()
            .any(|prefix| value.starts_with(prefix))
    {
        return true;
    }
    value.len() >= 16
        && !value.chars().any(char::is_whitespace)
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.+/=".contains(character))
        && value.chars().any(|character| character.is_ascii_digit())
        && value
            .chars()
            .any(|character| character.is_ascii_alphabetic())
}

fn is_address(value: &str) -> bool {
    let value = value.trim();
    if value.chars().count() < 6 {
        return false;
    }
    const MARKERS: &[&str] = &[
        "省", "市", "区", "县", "镇", "街道", "路", "街", "号", "栋", "村", "室", "弄", "巷",
    ];
    MARKERS
        .iter()
        .filter(|marker| value.contains(*marker))
        .count()
        >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| String::from(*item)).collect()
    }

    #[test]
    fn one_sensitive_value_is_enough_to_withhold_the_column() {
        assert!(content_sensitive(&values(&[
            "hello",
            "world",
            "alice@example.com"
        ])));
        assert!(content_sensitive(&values(&[
            "note",
            "sk-live-abcdef123456",
            "plain"
        ])));
        assert!(!content_sensitive(&values(&["hello", "world", "plain"])));
        assert!(!content_sensitive(&[]));
    }

    #[test]
    fn short_and_punctuated_secrets_are_detected() {
        // 16 characters, mixed letters and digits: below the old 24 floor.
        assert!(is_secret("abcd1234efgh5678"));
        assert!(is_secret("ghp_abcDEF123!@#"));
        assert!(is_secret("AKIAIOSFODNN7EXAMPLE"));
        assert!(!is_secret("ORD-2026-0001"));
        assert!(!is_secret("not a secret at all"));
        assert!(!is_secret("abcdefghijklmnop"));
    }

    #[test]
    fn international_phones_and_ssns_are_detected() {
        assert!(is_intl_phone("+1 415-555-0132"));
        assert!(is_intl_phone("+8613800138000"));
        assert!(!is_intl_phone("2026-12-02"));
        assert!(!is_intl_phone("+12345"));
        assert!(is_us_ssn("123-45-6789"));
        assert!(!is_us_ssn("123-456-789"));
        assert!(!is_us_ssn("12345-6789"));
    }

    #[test]
    fn english_addresses_are_detected_by_street_words() {
        assert!(is_en_address("1600 Amphitheatre Parkway, Mountain View"));
        assert!(is_en_address("221B Baker Street, London"));
        assert!(is_en_address("12 Main St, Springfield"));
        assert!(!is_en_address("Adaptive 100"));
        assert!(!is_en_address("street"));
        assert!(!is_en_address("order 42 shipped"));
    }
}
