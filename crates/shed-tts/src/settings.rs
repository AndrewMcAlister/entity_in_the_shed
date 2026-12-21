//! Delivery-style and tone speech tuning, ported from `agent.py:610-667` and
//! `utils/tts.py:14-55`.

use crate::catalog::normalize_voice_depth;

const DELIVERY_RATES: [(&str, f64, f64); 3] = [
    ("normal", 1.0, 72.0),
    ("spooky", 0.85, 40.0),
    ("shakespearean", 0.90, 72.0),
];

const TONES: [(&str, f64, f64, f64); 7] = [
    ("alluring", 0.9, -16.0, 0.85),
    ("whisper", 0.85, -6.0, 0.5),
    ("cheerful", 1.08, 6.0, 1.0),
    ("somber", 0.85, -8.0, 0.9),
    ("excited", 1.15, 8.0, 1.0),
    ("stern", 0.9, -8.0, 1.0),
    ("soothing", 0.9, -8.0, 0.8),
];

#[must_use]
pub fn tts_settings(
    delivery_style: &str,
    tone: &str,
    default_rate: f64,
) -> (f64, f64, Option<f64>) {
    let normalized = delivery_style.trim().to_lowercase();
    let (mut rate, mut pitch) = DELIVERY_RATES
        .iter()
        .find(|(name, _, _)| *name == normalized)
        .map_or((1.0, 72.0), |(_, rate, pitch)| (*rate, *pitch));

    let tone_name = tone.trim().to_lowercase();
    if let Some((_, rate_multiplier, pitch_delta, volume)) =
        TONES.iter().find(|(name, _, _, _)| *name == tone_name)
    {
        rate = clamp(rate * rate_multiplier, 0.6, 1.4, default_rate);
        pitch = normalize_voice_depth(Some(pitch + pitch_delta), 72.0);
        return (rate, pitch, Some(clamp(*volume, 0.2, 1.0, 1.0)));
    }
    (rate, pitch, None)
}

fn clamp(value: f64, min: f64, max: f64, default: f64) -> f64 {
    if !value.is_finite() {
        return default;
    }
    value.clamp(min, max)
}

#[must_use]
pub fn edge_rate_string(rate: f64) -> String {
    format!("{:+}%", ((rate - 1.0) * 100.0).round() as i64)
}

#[must_use]
pub fn edge_pitch_string(depth: f64) -> String {
    format!("{:+}Hz", ((depth - 72.0) * 0.5).round() as i64)
}

#[must_use]
pub fn edge_volume_string(volume: f64) -> String {
    format!("{:+}%", ((volume - 1.0) * 100.0).round() as i64)
}
