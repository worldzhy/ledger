//! Canonical display text for scalar values shared by readers, profiles and
//! data views.

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, SecondsFormat, Utc};

use super::logical::ScalarValue;

/// Renders one cell as text; `None` is the empty string.
pub fn cell_text(value: &Option<ScalarValue>) -> String {
    match value {
        None => String::new(),
        Some(ScalarValue::Boolean(value)) => value.to_string(),
        Some(ScalarValue::Int64(value)) => value.to_string(),
        Some(ScalarValue::Double(value)) => value.to_string(),
        Some(ScalarValue::Decimal { unscaled, scale }) => decimal_text(*unscaled, *scale),
        Some(ScalarValue::String(value)) => value.clone(),
        Some(ScalarValue::Binary(value)) => format!("<{} bytes>", value.len()),
        Some(ScalarValue::Date(days)) => date_text(*days),
        Some(ScalarValue::TimestampWithTimezone(micros)) => timestamp_text(*micros, true),
        Some(ScalarValue::TimestampWithoutTimezone(micros)) => timestamp_text(*micros, false),
    }
}

fn decimal_text(unscaled: i128, scale: i32) -> String {
    if scale <= 0 {
        return 10i128
            .checked_pow((-scale) as u32)
            .and_then(|factor| unscaled.checked_mul(factor))
            .map(|value| value.to_string())
            .unwrap_or_else(|| unscaled.to_string());
    }
    let scale = scale as usize;
    let digits = unscaled.unsigned_abs().to_string();
    let (integer, fraction) = if digits.len() > scale {
        (
            digits[..digits.len() - scale].to_string(),
            digits[digits.len() - scale..].to_string(),
        )
    } else {
        (
            String::from("0"),
            format!("{digits:0>width$}", width = scale),
        )
    };
    let sign = if unscaled < 0 { "-" } else { "" };
    format!("{sign}{integer}.{fraction}")
}

fn date_text(days: i32) -> String {
    NaiveDate::from_ymd_opt(1970, 1, 1)
        .and_then(|epoch| epoch.checked_add_signed(ChronoDuration::days(days.into())))
        .map(|date| date.to_string())
        .unwrap_or_default()
}

fn timestamp_text(micros: i64, with_timezone: bool) -> String {
    match DateTime::<Utc>::from_timestamp_micros(micros) {
        Some(value) if with_timezone => value.to_rfc3339_opts(SecondsFormat::Micros, true),
        Some(value) => value.naive_utc().to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_render_without_losing_scale() {
        assert_eq!(decimal_text(1234, 2), "12.34");
        assert_eq!(decimal_text(-1234, 2), "-12.34");
        assert_eq!(decimal_text(5, 2), "0.05");
        assert_eq!(decimal_text(12_000, 2), "120.00");
        assert_eq!(decimal_text(3, -2), "300");
    }
}
