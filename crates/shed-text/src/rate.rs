//! Per-character speaking-rate coercion.
//!
//! A character's `rate` is a multiplier on the delivery rate: `1.0` is neutral,
//! `0.7` is 30% slower, and `1.3` is 30% faster. The bounds keep an authored
//! value inside the range the browser and Edge speech paths can use safely.
//! Like voice-depth coercion, this lives in `shed-text` so the character
//! catalogue and speech layers share one interpretation.

use serde_json::Value;

use super::voice_depth::coerce_f64;

const MIN_RATE: f64 = 0.5;
const MAX_RATE: f64 = 1.5;

fn clamp(value: Option<f64>, fallback: f64) -> f64 {
    let numeric = value.unwrap_or(fallback);
    if !numeric.is_finite() {
        return fallback;
    }
    MIN_RATE.max(MAX_RATE.min(numeric))
}

/// Normalize a rate multiplier, falling back when it is not numeric.
#[must_use]
pub fn normalize_rate(value: Option<f64>, fallback: f64) -> f64 {
    clamp(value, fallback)
}

/// Read an authored JSON rate, defaulting to neutral when it is absent or bad.
#[must_use]
pub fn coerce_rate(value: Option<&Value>, fallback: f64) -> f64 {
    match value.map(coerce_f64) {
        Some(Some(numeric)) => normalize_rate(Some(numeric), fallback),
        _ => normalize_rate(Some(fallback), 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rate_defaults_and_clamps_like_the_speech_paths() {
        assert_eq!(normalize_rate(None, 1.0), 1.0);
        assert_eq!(normalize_rate(Some(0.7), 1.0), 0.7);
        assert_eq!(normalize_rate(Some(0.0), 1.0), MIN_RATE);
        assert_eq!(normalize_rate(Some(2.0), 1.0), MAX_RATE);
        assert_eq!(normalize_rate(Some(f64::NAN), 1.0), 1.0);
        assert_eq!(normalize_rate(Some(f64::INFINITY), 1.0), 1.0);
    }

    #[test]
    fn authored_rate_accepts_numbers_and_numeric_strings() {
        assert_eq!(coerce_rate(None, 1.0), 1.0);
        assert_eq!(coerce_rate(Some(&json!(0.7)), 1.0), 0.7);
        assert_eq!(coerce_rate(Some(&json!(" 0.7 ")), 1.0), 0.7);
        assert_eq!(coerce_rate(Some(&json!(" ")), 1.0), 1.0);
        assert_eq!(coerce_rate(Some(&json!("bogus")), 0.8), 0.8);
        assert_eq!(coerce_rate(Some(&json!(null)), 1.0), 1.0);
    }
}
