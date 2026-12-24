//! Delivery-style and tone speech tuning, ported from `agent.py:610-667` and
//! `utils/tts.py:14-55`. The `alluring` row keeps the numbers the user set
//! for the clone rather than the source's, and bracketed narration is
//! whispered the way the `whisper` tone whispers; `docs/PARITY.md` records
//! both divergences.

use crate::catalog::normalize_voice_depth;

const DELIVERY_RATES: [(&str, f64, f64); 4] = [
    ("normal", 1.0, 72.0),
    ("spooky", 0.85, 40.0),
    ("shakespearean", 0.90, 72.0),
    ("roleplay", 1.0, 72.0),
];

/// The `whisper` tone's delivery: a little slower, a little lower, and softer
/// than the dialogue around it.
///
/// It is a named row because bracketed narration is read the way this tone
/// reads ([`narration_delivery`]): the app has one definition of a whispered
/// voice, so retuning the tone retunes the narration.
///
/// The volume is the user's ear, not the source's table: the source reads 0.5
/// (`agent.py:634`), which the Edge service answers with about -6 dB and the
/// user heard as too loud for the narration, and the quarter that followed it
/// (asked as `-75%`, about -12 dB) as a little too quiet. 0.4 is asked as
/// `-60%`, about -9 dB, between the two. `docs/PARITY.md` records the
/// divergence.
const WHISPER_TONE: (&str, f64, f64, f64) = ("whisper", 0.85, -6.0, 0.4);

const TONES: [(&str, f64, f64, f64); 7] = [
    ("alluring", 0.95, -47.0, 0.8),
    WHISPER_TONE,
    ("cheerful", 1.08, 6.0, 1.0),
    ("somber", 0.85, -8.0, 0.9),
    ("excited", 1.15, 8.0, 1.0),
    ("stern", 0.9, -8.0, 1.0),
    ("soothing", 0.9, -8.0, 0.8),
];

/// The one-line description each tone advertises to the model, the source's own
/// wording (`TONE_TTS_SETTINGS`, `agent.py:621-667`). The numbers above are the
/// clone's where the user retuned them; the words are what the tone means, and
/// they are what the prompt lists.
const TONE_DESCRIPTIONS: [(&str, &str); 7] = [
    ("alluring", "lower, slower, softer - warm and intimate"),
    (
        "whisper",
        "very soft and slow, barely audible - secretive or conspiratorial",
    ),
    (
        "cheerful",
        "brighter, quicker, higher - upbeat and friendly",
    ),
    ("somber", "deeper, slower, heavier - grave, sad, or weighty"),
    (
        "excited",
        "faster, higher, more energetic - thrilled or eager",
    ),
    ("stern", "firm, deliberate, lower - commanding or reproving"),
    ("soothing", "slow, gentle, soft - calm and reassuring"),
];

/// `TONE_TTS_SETTINGS` as the tone prompt reads it: one entry per tone, keyed by
/// name so `shed_prompts::tone::build_tone_system_prompt` lists them sorted and
/// with their description.
///
/// Only `description` is read by the prompt builder, which is why this map
/// carries nothing else: the rate, pitch and volume each tone applies stay in
/// [`tts_settings`], where the speech route reads them.
#[must_use]
pub fn tone_settings() -> std::collections::BTreeMap<String, serde_json::Value> {
    TONE_DESCRIPTIONS
        .iter()
        .map(|(name, description)| {
            (
                (*name).to_owned(),
                serde_json::json!({"description": description}),
            )
        })
        .collect()
}

/// The tone scene-setting prose is read in: the `whisper` row of [`TONES`].
///
/// Bracketed narration is whispered — [`WHISPER_TONE`]'s rate and volume laid
/// on the request's own, its pitch drop added to the request's — in the
/// narrator voice rather than the selected one.
pub const NARRATION_TONE: &str = WHISPER_TONE.0;

/// The voice scene-setting prose is read in when no more particular one
/// applies: a plain English female voice. A character whose sex the profile
/// leaves open, and any reply that is not English, keep it.
pub const NARRATOR_VOICE: &str = "en-GB-LibbyNeural";

/// The narrator voice for an English reply from a female character: a UK
/// female voice.
pub const NARRATOR_VOICE_FEMALE: &str = "en-GB-SoniaNeural";

/// The narrator voice for an English reply from a male character: a UK male
/// voice.
pub const NARRATOR_VOICE_MALE: &str = "en-GB-ThomasNeural";

/// The voice scene-setting prose is read in.
///
/// An English reply is narrated by the UK voice of the character's own sex —
/// [`NARRATOR_VOICE_FEMALE`] for a female character, [`NARRATOR_VOICE_MALE`]
/// for a male one. Any other language, and a character whose sex the profile
/// does not state, keeps [`NARRATOR_VOICE`]. `sex` is the profile's `sex`
/// field as text — `"male"`, `"female"`, `"unknown"` or empty — passed as a
/// word rather than a type because the layer map keeps this crate clear of the
/// character crate.
#[must_use]
pub fn narrator_voice(preferred_language: &str, sex: &str) -> &'static str {
    let language = shed_text::normalize_locale(preferred_language);
    let english = language == "en" || language.starts_with("en-");
    match (english, sex.trim().to_lowercase().as_str()) {
        (true, "female") => NARRATOR_VOICE_FEMALE,
        (true, "male") => NARRATOR_VOICE_MALE,
        _ => NARRATOR_VOICE,
    }
}

/// One synthesis request's worth of text, and the delivery it is read at.
#[derive(Clone, Debug, PartialEq)]
pub struct SpokenSegment {
    /// The text to speak: without its wrapper brackets, and without the
    /// emphasis markup a run inside them carried.
    pub text: String,
    /// The voice this segment is read in: the selected one for dialogue, the
    /// narrator voice for scene-setting prose.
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
/// Bracketed narration is whispered the way [`NARRATION_TONE`] whispers — the
/// delivery [`narration_delivery`] lays on the request's own — in `narrator`
/// rather than the selected voice; round-bracket verbal asides and plain
/// dialogue are spoken in the selected voice at the request's own delivery.
/// Whitespace-only runs are skipped: a provider asked for nothing returns
/// nothing.
///
/// A run is spoken as its words: the emphasis markup a run holds inside its
/// wrapper is unwrapped by [`speech_text`], because the client hands a bracket
/// run over whole and the markers inside one are the server's to take off.
///
/// `narrator` is the voice [`narrator_voice`] picked for this reply, passed in
/// because only the speech route knows the character's sex and the browser's
/// language.
#[must_use]
pub fn spoken_segments(
    text: &str,
    voice: &str,
    narrator: &str,
    rate: f64,
    pitch: f64,
    volume: Option<f64>,
) -> Vec<SpokenSegment> {
    let merged =
        shed_text::merge_main_segments_with_punctuation(&shed_text::segment_text_by_brackets(text));
    merged
        .iter()
        .filter_map(|segment| {
            let text = speech_text(&segment.text);
            if text.is_empty() {
                return None;
            }
            let narrated = segment.kind == shed_text::SegmentKind::Narration;
            let (rate, pitch, volume) = if narrated {
                narration_delivery(rate, pitch, volume)
            } else {
                (rate, pitch, volume)
            };
            let segment_voice = if narrated { narrator } else { voice };
            Some(SpokenSegment {
                text,
                voice: segment_voice.to_owned(),
                rate,
                pitch,
                volume,
            })
        })
        .collect()
}

/// The words a run is spoken as: trimmed, and with the emphasis markup it
/// carries unwrapped ([`shed_text::unwrap_emphasis_markup`]).
///
/// The client's `serverSpeechText` keeps `[ ]` and `( )` whole for the server
/// to read, so emphasis the model wrote inside a bracket arrives here with its
/// markers on — and Edge reads an asterisk out loud, which is how the narrator
/// came to say "asterisk asterisk" before the prose.
fn speech_text(run: &str) -> String {
    shed_text::unwrap_emphasis_markup(run.trim())
        .trim()
        .to_owned()
}

/// The delivery bracketed narration is read at: the whisper tone laid on top
/// of the request's own.
///
/// [`WHISPER_TONE`]'s rate and volume multiply the request's rate and volume —
/// the request's volume is the provider's loudest when it set none — and its
/// pitch drop is added to the request's pitch inside the voice-depth window.
///
/// The provider window (`agent.py:3756`) bounds the rate a request asks for,
/// not the delivery the clone chooses for its narration, so the narration's
/// rate is not clamped to it. A value that is not a number would poison every
/// segment, so it is left as asked.
fn narration_delivery(rate: f64, pitch: f64, volume: Option<f64>) -> (f64, f64, Option<f64>) {
    let (_, rate_multiplier, pitch_delta, tone_volume) = WHISPER_TONE;
    let base_volume = volume.unwrap_or(1.0);
    (
        finite_or(rate * rate_multiplier, rate),
        normalize_voice_depth(Some(pitch + pitch_delta), 72.0),
        Some(finite_or(base_volume * tone_volume, base_volume)),
    )
}

/// `value` when it is a number, `fallback` when it is not.
fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

#[must_use]
pub fn tts_settings(
    delivery_style: &str,
    tone: &str,
    default_rate: f64,
) -> (f64, f64, Option<f64>) {
    let normalized = delivery_style.trim().to_lowercase();
    // `/api/speak` can receive the page's display label. Canonicalize only the
    // new Role Play aliases; existing modes keep their current lookup rules.
    let normalized = if normalized == "role play" || normalized == "role-play" {
        "roleplay".to_owned()
    } else {
        normalized
    };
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
    fn role_play_uses_neutral_delivery() {
        for style in ["roleplay", "Role Play", "role-play"] {
            let (rate, pitch, volume) = tts_settings(style, "", 1.0);
            assert_eq!((rate, pitch, volume), (1.0, 72.0, None));
        }
    }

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

    #[test]
    fn the_whisper_tone_reads_the_numbers_the_whisper_holds() {
        // The narration takes its numbers from this row (WHISPER_TONE), so the
        // tone a reply tags itself with whispers the way the narration does.
        let (rate, pitch, volume) = tts_settings("normal", "whisper", 1.0);
        assert!((rate - 0.85).abs() < f64::EPSILON);
        assert!((pitch - 66.0).abs() < f64::EPSILON, "72 - 6");
        assert_eq!(volume, Some(0.4));
    }

    const TEST_VOICE: &str = "en-US-AriaNeural";

    fn find<'a>(segments: &'a [SpokenSegment], text: &str) -> &'a SpokenSegment {
        segments
            .iter()
            .find(|segment| segment.text == text)
            .unwrap_or_else(|| panic!("no segment {text}"))
    }

    #[test]
    fn narration_is_whispered_the_way_the_whisper_tone_whispers() {
        // The user's rule: prose in [brackets] is whispered -- the whisper
        // tone's own delivery (0.85x rate, 6 Hz down, 0.4x volume) laid on the
        // request's -- in the narrator voice.
        let segments = spoken_segments(
            "Hello [leans back with a knowing smile] there.",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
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
                    voice: NARRATOR_VOICE_FEMALE.to_owned(),
                    rate: 0.85,
                    pitch: 66.0,
                    volume: Some(0.4),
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
    fn brace_scene_prose_is_narrated_the_way_square_brackets_are() {
        let segments = spoken_segments(
            "Hello {the room was cold} there.",
            TEST_VOICE,
            NARRATOR_VOICE_MALE,
            1.0,
            72.0,
            None,
        );
        assert_eq!(segments.len(), 3);
        let narration = find(&segments, "the room was cold");
        assert_eq!(narration.voice, NARRATOR_VOICE_MALE);
        assert_eq!(narration.rate, 0.85);
        assert_eq!(narration.pitch, 66.0);
        assert_eq!(narration.volume, Some(0.4));
        assert_eq!(find(&segments, "Hello").voice, TEST_VOICE);
    }

    #[test]
    fn a_tone_tag_in_braces_is_still_left_for_its_stripper() {
        // One marker word in braces is control markup, not scene prose: it is
        // never read as narration.
        let segments = spoken_segments(
            "{excited}Hi{/excited}",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            None,
        );
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].voice, TEST_VOICE);
        assert_eq!(segments[0].rate, 1.0);
        assert_eq!(segments[0].volume, None);
    }

    #[test]
    fn the_narration_is_read_in_the_narrator_voice_and_the_rest_in_the_selected_one() {
        // The user's rule: scene-setting prose in brackets is read in the
        // narrator voice; a round bracket is a verbal aside and stays in the
        // character's own voice.
        let segments = spoken_segments(
            "Hello [narration] (aside) there.",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            None,
        );
        assert_eq!(segments[0].voice, TEST_VOICE);
        assert_eq!(segments[1].voice, NARRATOR_VOICE_FEMALE);
        assert_eq!(segments[2].voice, TEST_VOICE);
        assert_eq!(segments[3].voice, TEST_VOICE);
        // The verbal aside keeps the request's own delivery.
        assert_eq!(segments[2].rate, 1.0);
        assert_eq!(segments[2].volume, None);
    }

    #[test]
    fn the_narration_volume_lays_on_top_of_the_requests_own() {
        // A tone that already softened the reply (alluring's 0.8) is cut to
        // two fifths again for the whisper: 0.8 * 0.4 = 0.32.
        let segments = spoken_segments(
            "Hello [narration] there.",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            Some(0.8),
        );
        let narration = find(&segments, "narration").volume.unwrap_or(f64::NAN);
        assert!((narration - 0.32).abs() < 1e-9);
        // The dialogue around it keeps the request's own volume.
        let main = &segments[0];
        assert_eq!(main.volume, Some(0.8));
    }

    #[test]
    fn the_narration_keeps_its_punctuation() {
        let segments = spoken_segments(
            "He was born [in London].",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            None,
        );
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
                    voice: NARRATOR_VOICE_FEMALE.to_owned(),
                    rate: 0.85,
                    pitch: 66.0,
                    volume: Some(0.4),
                },
            ]
        );
    }

    #[test]
    fn emphasis_markup_inside_a_narration_run_is_not_spoken() {
        // The client keeps a bracket run whole for the server to read, so
        // emphasis the model wrote inside it arrives with its markers on --
        // and the narrator said "asterisk asterisk" before the prose. The run
        // is whispered as its words.
        let segments = spoken_segments(
            "Hello. [**grabs his hips and drops — all the way down**]",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            None,
        );
        let narration = find(&segments, "grabs his hips and drops — all the way down");
        assert_eq!(narration.voice, NARRATOR_VOICE_FEMALE);
        assert_eq!(narration.rate, 0.85);
        assert_eq!(narration.volume, Some(0.4));
        assert!(
            !segments.iter().any(|segment| segment.text.contains('*')),
            "no marker is spoken"
        );
    }

    #[test]
    fn emphasis_markup_inside_a_verbal_aside_is_not_spoken() {
        let segments = spoken_segments(
            "Hello (he *really* means it).",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            None,
        );
        let aside = find(&segments, "he really means it.");
        assert_eq!(aside.voice, TEST_VOICE);
        assert_eq!(aside.volume, None);
    }

    #[test]
    fn the_narration_rate_is_not_held_to_the_request_rate_window() {
        // The provider window bounds the rate a request asks for; the
        // whisper's 0.85x is the clone's own delivery, so a request already at
        // the top or the bottom of the window still narrates at 0.85x its rate
        // -- and the dialogue keeps the rate the request asked for.
        let segments = spoken_segments(
            "Hello [narration] there.",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.4,
            72.0,
            None,
        );
        let narration = find(&segments, "narration");
        assert!((narration.rate - 1.19).abs() < 1e-9);
        assert_eq!(find(&segments, "Hello").rate, 1.4);
        let segments = spoken_segments(
            "Hello [narration] there.",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            0.6,
            72.0,
            None,
        );
        let narration = find(&segments, "narration");
        assert!((narration.rate - 0.51).abs() < 1e-9);
        assert_eq!(find(&segments, "Hello").rate, 0.6);
    }

    #[test]
    fn the_whisper_pitch_drop_stays_inside_the_voice_depth_window() {
        // The whisper drops 6 Hz from the request's own pitch, and the depth
        // window's floor of 25 holds, the way it does for every tone.
        let segments = spoken_segments(
            "Hello [narration] there.",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            28.0,
            None,
        );
        assert_eq!(find(&segments, "narration").pitch, 25.0);
        assert_eq!(find(&segments, "Hello").pitch, 28.0);
    }

    #[test]
    fn whitespace_only_runs_are_not_requested() {
        let segments = spoken_segments(
            "() Hello ()",
            TEST_VOICE,
            NARRATOR_VOICE_FEMALE,
            1.0,
            72.0,
            None,
        );
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Hello");
    }

    #[test]
    fn an_english_reply_is_narrated_by_a_uk_voice_of_the_characters_sex() {
        assert_eq!(narrator_voice("en-GB", "female"), NARRATOR_VOICE_FEMALE);
        assert_eq!(narrator_voice("en-GB", "male"), NARRATOR_VOICE_MALE);
        // Any English locale, however the browser spelled it.
        assert_eq!(narrator_voice("en-US", "female"), NARRATOR_VOICE_FEMALE);
        assert_eq!(narrator_voice("EN_gb", " Male "), NARRATOR_VOICE_MALE);
        assert_eq!(narrator_voice("en", "female"), NARRATOR_VOICE_FEMALE);
        assert_eq!(NARRATOR_VOICE_FEMALE, "en-GB-SoniaNeural");
        assert_eq!(NARRATOR_VOICE_MALE, "en-GB-ThomasNeural");
    }

    #[test]
    fn a_character_whose_sex_is_left_open_keeps_the_plain_narrator() {
        // `Sex::Unstated` reads as an empty string and `Sex::Unknown` as
        // "unknown"; neither picks a sexed voice.
        assert_eq!(narrator_voice("en-GB", ""), NARRATOR_VOICE);
        assert_eq!(narrator_voice("en-GB", "unknown"), NARRATOR_VOICE);
        assert_eq!(narrator_voice("en-GB", "unstated"), NARRATOR_VOICE);
        assert_eq!(NARRATOR_VOICE, "en-GB-LibbyNeural");
    }

    #[test]
    fn a_reply_in_another_language_keeps_the_plain_narrator() {
        // A UK voice reading French prose would read it as English; the plain
        // narrator is the one the user already accepted for those replies.
        assert_eq!(narrator_voice("fr-FR", "female"), NARRATOR_VOICE);
        assert_eq!(narrator_voice("pt-BR", "male"), NARRATOR_VOICE);
        assert_eq!(narrator_voice("", "female"), NARRATOR_VOICE);
    }

    #[test]
    fn every_tone_advertises_a_description_to_the_model() {
        // `build_tone_system_prompt` renders one line per entry of this map, so a
        // tone missing here is a tone the model is never told it may use -- and a
        // tone whose description is blank is a bare name with no meaning.
        let settings = tone_settings();
        assert_eq!(settings.len(), TONES.len());
        for (name, _, _, _) in TONES {
            let entry = settings
                .get(name)
                .unwrap_or_else(|| panic!("no tone settings for {name}"));
            let description = entry
                .get("description")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            assert!(!description.trim().is_empty(), "{name} needs a description");
        }
        assert_eq!(
            settings["alluring"]["description"],
            "lower, slower, softer - warm and intimate"
        );
    }
}
