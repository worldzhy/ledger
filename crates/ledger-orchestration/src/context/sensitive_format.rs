//! Sensitive format detection: email, Chinese mobile numbers and dates.
//!
//! These predicates decide whether a sample column should be redacted from
//! the context sent to the model. They live with the context assembler
//! because the policy of "what counts as sensitive" is a context concern,
//! not a table-profiling concern (ADR-024 decision nine).

pub fn is_email(value: &str) -> bool {
    let value = value.trim();
    if value.len() > 254 || value.chars().any(char::is_whitespace) {
        return false;
    }
    match value.split_once('@') {
        Some((local, domain)) => {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        }
        None => false,
    }
}

pub fn is_cn_mobile(value: &str) -> bool {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    let local = digits.strip_prefix("86").unwrap_or(&digits);
    local.len() == 11 && local.starts_with('1') && matches!(local.as_bytes()[1], b'3'..=b'9')
}

pub fn is_date(value: &str) -> bool {
    let value = value.trim();
    let mut parts = value.split(['-', '/']);
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if year.len() != 4 || month.len() > 2 || day.len() > 2 {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (
        year.parse::<u32>(),
        month.parse::<u32>(),
        day.parse::<u32>(),
    ) else {
        return false;
    };
    (1900..=2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validators_reject_near_misses() {
        assert!(is_email("a@example.com"));
        assert!(!is_email("a@localhost"));
        assert!(is_cn_mobile("13800000000"));
        assert!(is_cn_mobile("+86 138 0000 0000"));
        assert!(!is_cn_mobile("12800000000"));
        assert!(is_date("2024-01-31"));
        assert!(is_date("2024/1/5"));
        assert!(!is_date("2024-13-01"));
    }
}
