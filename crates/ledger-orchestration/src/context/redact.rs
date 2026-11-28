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
pub(super) fn content_sensitive(samples: &[String]) -> bool {
    if samples.is_empty() {
        return false;
    }
    let hits = samples
        .iter()
        .filter(|value| {
            is_email(value)
                || is_cn_mobile(value)
                || is_id_card(value)
                || is_bank_card(value)
                || is_address(value)
                || is_secret(value)
        })
        .count();
    hits >= 3 || hits == samples.len()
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

fn is_secret(value: &str) -> bool {
    let value = value.trim();
    value.len() >= 24
        && !value.chars().any(char::is_whitespace)
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.+/=".contains(character))
        && value.chars().any(|character| character.is_ascii_digit())
        && value
            .chars()
            .any(|character| character.is_ascii_alphabetic())
}
