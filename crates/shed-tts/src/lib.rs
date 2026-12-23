//! The voice catalog: which voices the app believes it can speak with, how
//! good each one is, and which one a request gets.
//!
//! Ported from the voice half of `agent.py` (plan §3.2 assigns `agent.py:3086`
//! to here). Only the helper a stage actually calls is carried (`How_To_Code`
//! principle 16), so this crate grows one function at a time, in the stage
//! that first needs it:
//!
//! | `agent.py` | Where it goes |
//! |---|---|
//! | `voice_matches_language`, `voice_tier`, `accent_preference`, `voice_preference_score`, `list_available_voices`, `choose_tts_voice`, `clamp`, `normalize_voice_depth` | here, in `catalog.rs`, because Stage 3 serves `/api/voices` and filters the character rosters through the same catalog |
//! | `list_edge_voices`, `list_windows_voices` | Stage 6, which replaces the static snapshot with the live Edge fetch and the Windows SAPI lookup (plan §8 Stage 3 divergence row in `docs/PARITY.md`) |
//! | the rest of the TTS file | the stage that first calls it |

mod catalog;
mod edge;
mod settings;
mod speech_pauses;

pub use catalog::{
    choose_tts_voice, coerce_f64, coerce_voice_depth, list_available_voices, normalize_voice_depth,
    voice_matches_language, voice_preference_score, voice_tier, VOICE_TIER_LEGACY,
    VOICE_TIER_MULTILINGUAL, VOICE_TIER_NEURAL, VOICE_TIER_WEIGHT,
};
pub use edge::{synthesize_edge, synthesize_edge_spoken, token, EdgeSynthesisError};
pub use settings::{
    edge_pitch_string, edge_rate_string, edge_volume_string, narrator_voice, spoken_segments,
    tone_settings, tts_settings, SpokenSegment, NARRATION_RATE_MULTIPLIER,
    NARRATION_VOLUME_MULTIPLIER, NARRATOR_VOICE, NARRATOR_VOICE_FEMALE, NARRATOR_VOICE_MALE,
};
pub use speech_pauses::{
    cut_mp3_frames, punctuation_pause_windows, read_mp3_frames, speech_pause_cuts,
    trim_edge_pauses, Mp3Frame, PauseKind, PauseWindow, WordTiming, CLIP_LEAD_SILENCE_SECONDS,
    CLIP_TAIL_SILENCE_SECONDS, COMMA_PAUSE_FACTOR, COMMA_PAUSE_MINIMUM_SECONDS,
    FULL_STOP_PAUSE_SECONDS, INTERNAL_PAUSE_MINIMUM_SECONDS, LEAD_TRIM_MINIMUM_SECONDS,
    TAIL_TRIM_MINIMUM_SECONDS,
};
