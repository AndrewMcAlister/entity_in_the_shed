//! Delivery-style and tone speech tuning, ported from `agent.py:610-667` and
//! `utils/tts.py:14-55`. The `alluring` row keeps the numbers the user set
//! for the clone rather than the source's; `docs/PARITY.md` records the
//! divergence.

use crate::catalog::normalize_voice_depth;

const DELIVERY_RATES: [(&str, f64, f64); 3] = [
    ("normal", 1.0, 72.0),
    ("spooky", 0.85, 40.0),
    ("shakespearean", 0.90, 72.0),
];

const TONES: [(&str, f64, f64, f64); 7] = [
    ("alluring", 0.95, -47.0, 0.8),
    ("whisper", 0.85, -6.0, 0.5),
    ("cheerful", 1.08, 6.0, 1.0),
    ("somber", 0.85, -8.0, 0.9),
    ("excited", 1.15, 8.0, 1.0),
    ("stern", 0.9, -8.0, 1.0),
    ("soothing", 0.9, -8.0, 0.8),
];

/// The rate square-bracket narration is read at, relative to the dialogue
/// around it: scene-setting prose in `[brackets]` is read a quarter faster
/// than normal speech.
pub const NARRATION_RATE_MULTIPLIER: f64 = 1.25;

/// The volume square-bracket narration is read at, relative to the dialogue
/// around it: scene-setting prose in `[brackets]` is at least 30% quieter
/// than normal speech.
pub const NARRATION_VOLUME_MULTIPLIER: f64 = 0.7;

/// The voice scene-setting prose is read in: a different female voice from
/// the character's, a plain English one without a strong accent. The user
/// chose it; the dialogue around the aside keeps the selected voice.
pub const NARRATOR_VOICE: &str = "en-GB-LibbyNeural";

/// One synthesis request's worth of text, and the delivery it is read at.
#[derive(Clone, Debug, PartialEq)]
pub struct SpokenSegment {
    /// The text to speak, without its wrapper brackets.
    pub text: String,
    /// The voice this segment is read in: the selected one for dialogue,
    /// [`NARRATOR_VOICE`] for scene-setting prose.
    pub voice: String,
    /// The rate multiplier this segment is read at.
    pub rate: f64,
    /// The voice depth, in Hz where 72 is neutral.
    pub pitch: f64,
    /// The volume multiplier, where `None` is the provider's own.
    pub volume: Option<f64>,
}

/// The text a reply actually says, as the requests that say it.
///
/// Square-bracket narration is read at [`NARRATION_RATE_MULTIPLIER`] the rate
/// and [`NARRATION_VOLUME_MULTIPLIER`] the volume of the dialogue around it,
/// in [`NARRATOR_VOICE`] rather than the selected voice; round-bracket verbal
/// asides and plain dialogue are spoken in the selected voice at the
/// request's own delivery. Whitespace-only runs are skipped: a provider asked
/// for nothing returns nothing.
#[must_use]
pub fn spoken_segments(
    text: &str,
    voice: &str,
    rate: f64,
    pitch: f64,
    volume: Option<f64>,
) -> Vec<SpokenSegment> {
    let merged =
        shed_text::merge_main_segments_with_punctuation(&shed_text::segment_text_by_brackets(text));
    merged
        .iter()
        .filter_map(|segment| {
            let text = segment.text.trim();
            if text.is_empty() {
                return None;
            }
            let narrated = segment.kind == shed_text::SegmentKind::Narration;
            let rate = if narrated {
                clamp(rate * NARRATION_RATE_MULTIPLIER, 0.6, 1.4, rate)
            } else {
                rate
            };
            let volume = if narrated {
                let base = volume.unwrap_or(1.0);
                Some(clamp(base * NARRATION_VOLUME_MULTIPLIER, 0.2, 1.0, base))
            } else {
                volume
            };
            let segment_voice = if narrated { NARRATOR_VOICE } else { voice };
            Some(SpokenSegment {
                text: text.to_owned(),
                voice: segment_voice.to_owned(),
                rate,
                pitch,
                volume,
            })
        })
        .collect()
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_alluring_tone_reads_the_numbers_the_user_set() {
        // 0.95 rate, -47 Hz pitch, 0.8 volume: a little slower, a deeper drop,
        // softer. The drop is the user's 15%-from-normal, taken to the depth
        // floor of 25. The source's table keeps 0.9 / -16 / 0.85 (docs/PARITY.md).
        let (rate, pitch, volume) = tts_settings("normal", "alluring", 1.0);
        assert!((rate - 0.95).abs() < f64::EPSILON);
        assert!((pitch - 25.0).abs() < f64::EPSILON, "72 - 47");
        assert_eq!(volume, Some(0.8));
    }

    const TEST_VOICE: &str = "en-US-AriaNeural";

    #[test]
    fn narration_is_read_a_quarter_faster_and_thirty_percent_quieter() {
        let segments = spoken_segments(
            "Hello [leans back with a knowing smile] there.",
            TEST_VOICE,
            1.0,
            72.0,
            None,
        );
        assert_eq!(
            segments,
            [
                SpokenSegment {
                    text: "Hello".to_owned(),
                    voice: TEST_VOICE.to_owned(),
                    rate: 1.0,
                    pitch: 72.0,
                    volume: None,
                },
                SpokenSegment {
                    text: "leans back with a knowing smile".to_owned(),
                    voice: NARRATOR_VOICE.to_owned(),
                    rate: 1.25,
                    pitch: 72.0,
                    volume: Some(0.7),
                },
                SpokenSegment {
                    text: "there.".to_owned(),
                    voice: TEST_VOICE.to_owned(),
                    rate: 1.0,
                    pitch: 72.0,
                    volume: None,
                },
            ]
        );
    }

    #[test]
    fn the_narration_is_read_in_the_narrator_voice_and_the_rest_in_the_selected_one() {
        // The user's rule: scene-setting prose in [brackets] is a different
        // female voice, a plain English one; a round bracket is a verbal aside
        // and stays in the character's own voice.
        let segments = spoken_segments(
            "Hello [narration] (aside) there.",
            TEST_VOICE,
            1.0,
            72.0,
            None,
        );
        assert_eq!(segments[0].voice, TEST_VOICE);
        assert_eq!(segments[1].voice, NARRATOR_VOICE);
        assert_eq!(segments[2].voice, TEST_VOICE);
        assert_eq!(segments[3].voice, TEST_VOICE);
        assert_eq!(NARRATOR_VOICE, "en-GB-LibbyNeural");
        // The verbal aside keeps the request's own delivery.
        assert_eq!(segments[2].rate, 1.0);
        assert_eq!(segments[2].volume, None);
    }

    #[test]
    fn the_narration_volume_lays_on_top_of_the_requests_own() {
        // A tone that already softened the reply (alluring's 0.8) softens the
        // narration again: 0.8 * 0.7 = 0.56.
        let segments =
            spoken_segments("Hello [narration] there.", TEST_VOICE, 1.0, 72.0, Some(0.8));
        let narration = segments
            .iter()
            .find(|segment| segment.text == "narration")
            .map_or(f64::NAN, |segment| segment.volume.unwrap_or(f64::NAN));
        assert!((narration - 0.56).abs() < 1e-9);
        // The dialogue around it keeps the request's own volume.
        let main = &segments[0];
        assert_eq!(main.volume, Some(0.8));
    }

    #[test]
    fn the_narration_keeps_its_punctuation() {
        let segments = spoken_segments("He was born [in London].", TEST_VOICE, 1.0, 72.0, None);
        assert_eq!(
            segments,
            [
                SpokenSegment {
                    text: "He was born".to_owned(),
                    voice: TEST_VOICE.to_owned(),
                    rate: 1.0,
                    pitch: 72.0,
                    volume: None,
                },
                SpokenSegment {
                    text: "in London.".to_owned(),
                    voice: NARRATOR_VOICE.to_owned(),
                    rate: 1.25,
                    pitch: 72.0,
                    volume: Some(0.7),
                },
            ]
        );
    }

    #[test]
    fn the_narration_rate_stays_inside_the_request_rate_window() {
        // A request already at the window's top cannot push narration past it.
        let segments = spoken_segments("Hello [narration] there.", TEST_VOICE, 1.4, 72.0, None);
        let narration = segments
            .iter()
            .find(|segment| segment.text == "narration")
            .map_or(f64::NAN, |segment| segment.rate);
        assert!((narration - 1.4).abs() < f64::EPSILON);
    }

    #[test]
    fn whitespace_only_runs_are_not_requested() {
        let segments = spoken_segments("() Hello ()", TEST_VOICE, 1.0, 72.0, None);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Hello");
    }
}
