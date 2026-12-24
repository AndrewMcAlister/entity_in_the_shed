//! The pause lengths in an Edge speech clip, written by cutting the audio.
//!
//! Ported from `utils/speech_pauses.py`; `docs/ARCHITECTURE.md` assigns that
//! module here. Edge TTS renders punctuation as silence and gives no SSML or
//! break control to ask it for a different length, but it does report where
//! each word sits in the audio it has just synthesized. Every pause is silent
//! audio, so a cut lands in silence on both sides and removing whole frames
//! from it cannot take a word with it. A clip whose frames cannot all be read
//! is returned untouched, because a file this cannot measure is not evidence
//! that it is safe to cut.

/// One word as the speech service placed it in the audio.
#[derive(Clone, Debug, PartialEq)]
pub struct WordTiming {
    /// Where the word starts, in seconds.
    pub start: f64,
    /// Where the word ends, in seconds.
    pub end: f64,
    /// The word as the service reported it.
    pub text: String,
}

/// Which punctuation wrote a gap between two words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseKind {
    /// A comma: its pause is halved.
    Comma,
    /// A full stop, question mark or exclamation mark: its pause is brought to
    /// half the former length of the seam between two clips.
    FullStop,
}

/// A stretch of the audio, in seconds.
///
/// The same shape is used for the gap a piece of punctuation writes and for
/// the cut that shortens it. [`kind`](Self::kind) names the punctuation when
/// the window is a gap between two words; it is `None` for the lead and tail
/// of a clip and for the cuts themselves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PauseWindow {
    /// Where the stretch starts, in seconds.
    pub start: f64,
    /// Where the stretch ends, in seconds.
    pub end: f64,
    /// The punctuation that wrote the gap, when the window is a gap.
    pub kind: Option<PauseKind>,
}

impl PauseWindow {
    /// The middle of the window to remove so that `keep` seconds remain, or
    /// `None` when the window already holds no more than that.
    ///
    /// Half the silence that stays is left either side of the cut, so the cut
    /// lands in the heart of the pause rather than against a word.
    #[must_use]
    pub fn cut_down_to(&self, keep: f64) -> Option<Self> {
        let span = self.end - self.start;
        if keep >= span {
            return None;
        }
        let half = keep / 2.0;
        Some(Self {
            start: self.start + half,
            end: self.end - half,
            kind: None,
        })
    }
}

/// One MPEG audio frame: where it sits and how long it sounds for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mp3Frame {
    /// The byte the frame starts at.
    pub offset: usize,
    /// How many bytes the frame is.
    pub length: usize,
    /// Where the frame starts in the clip's audio, in seconds.
    pub start: f64,
    /// How long the frame sounds for, in seconds.
    pub duration: f64,
}

/// The silence a clip may hold before its first word.
///
/// Clips are one chunk each and are played back to back, so the tail of one
/// and the lead of the next are heard as the full stop between them. Both
/// parts are half their former lengths: the requested full-stop pause is 0.12 s
/// rather than 0.24 s.
pub const CLIP_LEAD_SILENCE_SECONDS: f64 = 0.03;
/// The silence a clip may hold after its last word; with
/// [`CLIP_LEAD_SILENCE_SECONDS`] it makes the seam between two clips.
pub const CLIP_TAIL_SILENCE_SECONDS: f64 = 0.09;
/// What a full stop sounds like when it falls inside a clip.
///
/// Two short sentences can share one synthesis request, and the engine renders
/// their full stop at around 0.39 s. Derived from the seam above so the two
/// lengths cannot drift: a full stop should sound the same whichever way the
/// text was chunked, at half the former pause length.
pub const FULL_STOP_PAUSE_SECONDS: f64 = CLIP_LEAD_SILENCE_SECONDS + CLIP_TAIL_SILENCE_SECONDS;
/// How much of a comma's pause is kept; [`COMMA_PAUSE_MINIMUM_SECONDS`] is the
/// least that is ever kept.
pub const COMMA_PAUSE_FACTOR: f64 = 0.5;
/// The least of a comma's pause that is kept, however short the gap.
pub const COMMA_PAUSE_MINIMUM_SECONDS: f64 = 0.04;
/// A gap shorter than this is the space between two words, not punctuation.
pub const INTERNAL_PAUSE_MINIMUM_SECONDS: f64 = 0.10;
/// A lead shorter than this is left alone: too little to be worth a cut.
pub const LEAD_TRIM_MINIMUM_SECONDS: f64 = 0.10;
/// A tail shorter than this is left alone.
pub const TAIL_TRIM_MINIMUM_SECONDS: f64 = 0.30;

/// A Layer III frame header read off the stream: its length and its sounding.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FrameHeader {
    length: usize,
    duration: f64,
}

/// The sample rates by header index, for MPEG-1, MPEG-2 and MPEG-2.5.
fn sample_rates(version: f64) -> [usize; 3] {
    if version == 1.0 {
        [44_100, 48_000, 32_000]
    } else if version == 2.0 {
        [22_050, 24_000, 16_000]
    } else {
        [11_025, 12_000, 8_000]
    }
}

/// Layer III bitrates in kbps by header index; 0 and 15 are excluded because
/// neither is a bitrate.
fn layer_three_bitrates(version: f64) -> [usize; 15] {
    if version == 1.0 {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ]
    } else {
        [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]
    }
}

/// The version float a header's two version bits name, from the source's
/// `{3: 1.0, 2: 2.0, 0: 2.5}` table; `1` is reserved and names no version.
fn version_name(bits: u8) -> Option<f64> {
    match bits {
        3 => Some(1.0),
        2 => Some(2.0),
        0 => Some(2.5),
        _ => None,
    }
}

/// The Layer III frame header starting at `offset`, or `None` when there is
/// not one: the source's `_read_frame`.
fn read_frame_header(data: &[u8], offset: usize) -> Option<FrameHeader> {
    if offset + 4 > data.len() {
        return None;
    }
    if data[offset] != 0xFF || (data[offset + 1] & 0xE0) != 0xE0 {
        return None;
    }
    let (first, second) = (data[offset + 1], data[offset + 2]);
    let version = version_name((first >> 3) & 0x03)?;
    let layer = (first >> 1) & 0x03;
    let bitrate_index = usize::from((second >> 4) & 0x0F);
    let sample_rate_index = usize::from((second >> 2) & 0x03);
    let padding = usize::from((second >> 1) & 0x01);
    if layer != 0x01 || bitrate_index == 0x00 || bitrate_index == 15 || sample_rate_index == 3 {
        return None;
    }
    let sample_rate = sample_rates(version)[sample_rate_index];
    let bitrate = layer_three_bitrates(version)[bitrate_index] * 1000;
    // Layer III: 1152 samples a frame at MPEG-1, 576 at MPEG-2 and 2.5.
    let (length, samples) = if version == 1.0 {
        (144 * bitrate / sample_rate + padding, 1152)
    } else {
        (72 * bitrate / sample_rate + padding, 576)
    };
    Some(FrameHeader {
        length,
        duration: samples as f64 / sample_rate as f64,
    })
}

/// Every frame in `data` in order, with the offset of the first one.
///
/// The walk stops at the first byte that is not a frame header, and only a
/// walk that reaches the end of the file counts: a stream this cannot account
/// for must not be cut, because the part it could not read may hold a word.
#[must_use]
pub fn read_mp3_frames(data: &[u8]) -> (Vec<Mp3Frame>, usize) {
    let Some(audio_start) = first_frame_start(data) else {
        return (Vec::new(), 0);
    };
    let mut frames = Vec::new();
    let mut offset = audio_start;
    let mut elapsed = 0.0;
    while offset < data.len() {
        let Some(header) = read_frame_header(data, offset) else {
            return (Vec::new(), 0);
        };
        if offset + header.length > data.len() {
            return (Vec::new(), 0);
        }
        frames.push(Mp3Frame {
            offset,
            length: header.length,
            start: elapsed,
            duration: header.duration,
        });
        elapsed += header.duration;
        offset += header.length;
    }
    (frames, audio_start)
}

/// The first byte of `data` that starts a frame header: each `0xFF` in turn
/// until one parses, or `None` when the data runs out.
fn first_frame_start(data: &[u8]) -> Option<usize> {
    let mut start = data.iter().position(|byte| *byte == 0xFF)?;
    while read_frame_header(data, start).is_none() {
        let rest = data.get(start + 1..)?;
        start += 1 + rest.iter().position(|byte| *byte == 0xFF)?;
    }
    Some(start)
}

/// `cursor` moved forward past whitespace: the source's
/// `_next_spoken_character`.
fn next_spoken_character(source: &[char], mut cursor: usize) -> usize {
    while source
        .get(cursor)
        .is_some_and(|character| character.is_whitespace())
    {
        cursor += 1;
    }
    cursor
}

/// The punctuation at `position` that writes a pause, if it writes one.
fn pause_kind(source: &[char], position: usize) -> Option<PauseKind> {
    let character = *source.get(position)?;
    match character {
        ',' => Some(PauseKind::Comma),
        '.' | '!' | '?' => {
            // A run of dots is an ellipsis: a pause the writer asked for, not
            // the end of a sentence, so it is left as the engine said it.
            if character == '.' && source.get(position + 1) == Some(&'.') {
                return None;
            }
            Some(PauseKind::FullStop)
        }
        _ => None,
    }
}

/// Where `needle` first sits in `haystack` at or after `from`, the way
/// Python's `str.find(value, start)` reads.
fn find_chars(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() || needle.len() > haystack.len() - from {
        return None;
    }
    (from..=haystack.len() - needle.len())
        .find(|start| &haystack[*start..*start + needle.len()] == needle)
}

/// Where the pauses after written punctuation fall in the audio.
///
/// The service reports each word but not its punctuation, so the written text
/// is walked alongside: a word followed by a comma or a full stop owns the gap
/// that follows it in the audio. A word the service normalized -- a number
/// read out in full -- is simply not matched, and its gap is left alone.
#[must_use]
pub fn punctuation_pause_windows(text: &str, boundaries: &[WordTiming]) -> Vec<PauseWindow> {
    let source: Vec<char> = text.chars().collect();
    let lowered: Vec<char> = text.to_lowercase().chars().collect();
    let mut windows = Vec::new();
    let mut cursor = 0;
    for index in 0..boundaries.len().saturating_sub(1) {
        let word = boundaries[index].text.as_str();
        if word.is_empty() {
            continue;
        }
        let needle: Vec<char> = word.to_lowercase().chars().collect();
        let Some(position) = find_chars(&lowered, &needle, cursor) else {
            continue;
        };
        cursor = position + word.chars().count();
        let following = next_spoken_character(&source, cursor);
        if following >= source.len() {
            continue;
        }
        let Some(kind) = pause_kind(&source, following) else {
            continue;
        };
        windows.push(PauseWindow {
            start: boundaries[index].end,
            end: boundaries[index + 1].start,
            kind: Some(kind),
        });
    }
    windows
}

/// The cut that shortens one punctuation gap, or `None` when the gap is the
/// space between two words or is already short enough.
fn internal_pause_cut(window: &PauseWindow) -> Option<PauseWindow> {
    let span = window.end - window.start;
    if span < INTERNAL_PAUSE_MINIMUM_SECONDS {
        // The space between two words, not punctuation.
        return None;
    }
    let keep = match window.kind {
        // A full stop inside a clip gets the same shortened length as the seam
        // between two clips; anything already shorter is left alone.
        Some(PauseKind::FullStop) => FULL_STOP_PAUSE_SECONDS,
        _ => (span * COMMA_PAUSE_FACTOR).max(COMMA_PAUSE_MINIMUM_SECONDS),
    };
    window.cut_down_to(keep)
}

/// The stretches of a clip to remove: the punctuation pauses, the lead, the
/// tail.
#[must_use]
pub fn speech_pause_cuts(
    boundaries: &[WordTiming],
    duration: f64,
    punctuation_windows: &[PauseWindow],
) -> Vec<PauseWindow> {
    let (Some(first), Some(last)) = (boundaries.first(), boundaries.last()) else {
        return Vec::new();
    };
    if duration <= 0.0 {
        return Vec::new();
    }
    let mut cuts = Vec::new();
    let lead = first.start;
    if lead >= LEAD_TRIM_MINIMUM_SECONDS {
        cuts.push(PauseWindow {
            start: 0.0,
            end: lead - CLIP_LEAD_SILENCE_SECONDS,
            kind: None,
        });
    }
    let tail_start = last.end + CLIP_TAIL_SILENCE_SECONDS;
    if duration - last.end >= TAIL_TRIM_MINIMUM_SECONDS && tail_start < duration {
        cuts.push(PauseWindow {
            start: tail_start,
            end: duration,
            kind: None,
        });
    }
    cuts.extend(punctuation_windows.iter().filter_map(internal_pause_cut));
    cuts
}

/// `data` with the frames whose middle falls inside a cut left out.
#[must_use]
pub fn cut_mp3_frames(
    data: &[u8],
    frames: &[Mp3Frame],
    audio_start: usize,
    cuts: &[PauseWindow],
) -> Vec<u8> {
    if cuts.is_empty() {
        return data.to_vec();
    }
    let mut kept = data.get(..audio_start).unwrap_or(data).to_vec();
    for frame in frames {
        let middle = frame.start + frame.duration / 2.0;
        if cuts
            .iter()
            .any(|cut| cut.start <= middle && middle < cut.end)
        {
            continue;
        }
        let Some(bytes) = data.get(frame.offset..frame.offset + frame.length) else {
            continue;
        };
        kept.extend_from_slice(bytes);
    }
    kept
}

/// A synthesized clip with its punctuation pauses at the chosen lengths.
///
/// Commas are halved, full stops are brought to half the former seam length
/// between two clips, and the lead and tail are trimmed so every seam is that
/// shortened length.
/// Anything this cannot measure with confidence -- a file whose frames do not
/// all parse, a clip with no word timings -- is returned exactly as given.
#[must_use]
pub fn trim_edge_pauses(data: &[u8], text: &str, boundaries: &[WordTiming]) -> Vec<u8> {
    let (frames, audio_start) = read_mp3_frames(data);
    let (Some(last), false) = (frames.last(), boundaries.is_empty()) else {
        return data.to_vec();
    };
    let duration = last.start + last.duration;
    let windows = punctuation_pause_windows(text, boundaries);
    let cuts = speech_pause_cuts(boundaries, duration, &windows);
    cut_mp3_frames(data, &frames, audio_start, &cuts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MPEG-2 Layer III, 48 kbps, 24 kHz, mono, no padding: the header
    /// edge-tts writes, as bytes so the values cannot be lost to an escape
    /// sequence.
    const FRAME_HEADER: [u8; 4] = [0xFF, 0xF3, 0x64, 0xC0];
    const FRAME_BYTES: usize = 144;
    const FRAME_SECONDS: f64 = 576.0 / 24_000.0;

    /// A silent clip of whole frames, which is all this reads.
    fn frame_clip(frame_count: usize) -> Vec<u8> {
        let mut frame = FRAME_HEADER.to_vec();
        frame.resize(FRAME_BYTES, 0);
        frame.repeat(frame_count)
    }

    fn words(timings: &[(f64, f64, &str)]) -> Vec<WordTiming> {
        timings
            .iter()
            .map(|(start, end, text)| WordTiming {
                start: *start,
                end: *end,
                text: (*text).to_owned(),
            })
            .collect()
    }

    fn window(start: f64, end: f64, kind: Option<PauseKind>) -> PauseWindow {
        PauseWindow { start, end, kind }
    }

    /// The source's `assertAlmostEqual(..., places=6)`.
    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "{actual} is not {expected}"
        );
    }

    #[test]
    fn every_frame_is_read_with_its_place_in_the_audio() {
        let data = frame_clip(3);

        let (frames, audio_start) = read_mp3_frames(&data);

        assert_eq!(audio_start, 0);
        assert_eq!(frames.len(), 3);
        let starts: Vec<f64> = frames
            .iter()
            .map(|frame| (frame.start * 1000.0).round() / 1000.0)
            .collect();
        assert_eq!(starts, [0.0, 0.024, 0.048]);
        assert_close(frames[0].duration, 0.024);
        let offsets: Vec<usize> = frames.iter().map(|frame| frame.offset).collect();
        assert_eq!(offsets, [0, FRAME_BYTES, FRAME_BYTES * 2]);
    }

    #[test]
    fn a_tag_ahead_of_the_frames_is_kept_and_walked_around() {
        let tag = b"ID3\x04\x00\x00\x00\x00\x00\x00";
        let mut data = tag.to_vec();
        data.extend_from_slice(&frame_clip(2));

        let (frames, audio_start) = read_mp3_frames(&data);

        assert_eq!(audio_start, tag.len());
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].offset, tag.len());
    }

    #[test]
    fn a_truncated_frame_is_not_a_frames_worth_of_audio() {
        let mut data = frame_clip(2);
        data.extend_from_slice(&FRAME_HEADER);

        let (frames, _) = read_mp3_frames(&data);

        assert!(frames.is_empty());
    }

    #[test]
    fn something_that_is_not_an_mp3_is_not_cut() {
        assert_eq!(read_mp3_frames(b"not an mp3 at all"), (Vec::new(), 0));
        assert_eq!(read_mp3_frames(b""), (Vec::new(), 0));
    }

    #[test]
    fn the_gap_after_written_punctuation_is_the_one_found() {
        let boundaries = words(&[
            (0.0, 0.30, "Mmm"),
            (0.55, 0.70, "and"),
            (0.72, 0.85, "you"),
            (0.87, 1.10, "know"),
            (1.35, 1.40, "Then"),
            (1.42, 1.70, "a"),
            (1.72, 1.90, "berry"),
        ]);

        assert_eq!(
            punctuation_pause_windows("Mmm, and you know. Then a berry.", &boundaries),
            [
                window(0.30, 0.55, Some(PauseKind::Comma)),
                window(1.10, 1.35, Some(PauseKind::FullStop)),
            ]
        );
    }

    #[test]
    fn a_word_with_no_punctuation_after_it_owns_no_pause() {
        let boundaries = words(&[(0.0, 0.3, "Right"), (0.5, 0.8, "then")]);

        assert!(punctuation_pause_windows("Right then", &boundaries).is_empty());
    }

    #[test]
    fn an_ellipsis_is_a_pause_the_writer_asked_for() {
        let boundaries = words(&[(0.0, 0.3, "Well"), (0.9, 1.1, "perhaps")]);

        assert!(punctuation_pause_windows("Well... perhaps", &boundaries).is_empty());
    }

    #[test]
    fn a_word_the_service_reworded_is_left_alone() {
        // The engine reads "3.5" as words of its own; the written text and the
        // spoken words stop lining up, so that gap is not claimed as a comma's.
        let boundaries = words(&[(0.0, 0.2, "three"), (0.3, 0.4, "point"), (0.5, 0.6, "five")]);

        assert!(punctuation_pause_windows("3.5, really", &boundaries).is_empty());
    }

    #[test]
    fn the_lead_and_tail_are_brought_to_their_lengths() {
        let boundaries = words(&[(0.20, 1.00, "hello")]);
        let cuts = speech_pause_cuts(&boundaries, 3.0, &[]);

        assert!(cuts.contains(&window(0.0, 0.20 - CLIP_LEAD_SILENCE_SECONDS, None)));
        assert!(cuts.contains(&window(1.00 + CLIP_TAIL_SILENCE_SECONDS, 3.0, None)));
    }

    #[test]
    fn a_short_lead_or_tail_is_not_worth_a_cut() {
        let boundaries = words(&[(0.05, 2.90, "hello")]);

        assert!(speech_pause_cuts(&boundaries, 3.0, &[]).is_empty());
    }

    #[test]
    fn a_comma_pause_is_halved_by_removing_its_middle() {
        let comma = window(1.0, 1.26, Some(PauseKind::Comma));
        let cuts = speech_pause_cuts(&words(&[(0.0, 1.0, "a")]), 1.26, &[comma]);

        assert_eq!(cuts.len(), 1);
        assert_close(cuts[0].start, 1.065);
        assert_close(cuts[0].end, 1.195);
        assert_close(cuts[0].end - cuts[0].start, 0.26 * COMMA_PAUSE_FACTOR);
    }

    #[test]
    fn a_gap_too_short_to_be_punctuation_is_not_touched() {
        let cuts = speech_pause_cuts(
            &words(&[(0.0, 1.0, "a")]),
            1.2,
            &[window(1.0, 1.05, Some(PauseKind::Comma))],
        );

        assert!(cuts.is_empty());
    }

    #[test]
    fn a_full_stop_inside_a_clip_is_brought_to_half_the_former_seam_length() {
        assert_close(CLIP_LEAD_SILENCE_SECONDS, 0.03);
        assert_close(CLIP_TAIL_SILENCE_SECONDS, 0.09);
        assert_close(FULL_STOP_PAUSE_SECONDS, 0.12);

        let cuts = speech_pause_cuts(
            &words(&[(0.0, 1.0, "a"), (1.38, 1.44, "b")]),
            1.44,
            &[window(1.0, 1.38, Some(PauseKind::FullStop))],
        );

        assert_eq!(cuts.len(), 1);
        assert_close(cuts[0].end - cuts[0].start, 0.38 - FULL_STOP_PAUSE_SECONDS);
    }

    #[test]
    fn a_full_stop_already_short_enough_is_not_lengthened_or_shortened() {
        let cuts = speech_pause_cuts(
            &words(&[(0.0, 1.0, "a"), (1.10, 1.20, "b")]),
            1.2,
            &[window(1.0, 1.10, Some(PauseKind::FullStop))],
        );

        assert!(cuts.is_empty());
    }

    /// 2.4 s of audio: two words, a comma between them, and a long tail.
    fn trim_fixture() -> (Vec<u8>, Vec<WordTiming>) {
        let boundaries = words(&[(0.192, 0.500, "Mmm"), (0.740, 1.000, "and")]);
        (frame_clip(100), boundaries)
    }

    #[test]
    fn the_clip_comes_back_shorter_and_still_readable() {
        let (data, boundaries) = trim_fixture();

        let trimmed = trim_edge_pauses(&data, "Mmm, and then.", &boundaries);
        let (frames, audio_start) = read_mp3_frames(&trimmed);

        assert_eq!(audio_start, 0);
        assert!(frames.len() < 100);
        assert!(!frames.is_empty());
        // The lead is brought to its length, the comma halved, the tail cut.
        let lead = 0.192 - CLIP_LEAD_SILENCE_SECONDS;
        let comma = 0.240 * COMMA_PAUSE_FACTOR;
        let tail = (2.4 - 1.0) - CLIP_TAIL_SILENCE_SECONDS;
        let expected = 2.4 - lead - comma - tail;
        let trimmed_seconds = frames.len() as f64 * FRAME_SECONDS;
        assert!(
            (trimmed_seconds - expected).abs() <= 2.0 * FRAME_SECONDS,
            "{trimmed_seconds} is not {expected} within two frames"
        );
    }

    #[test]
    fn a_clip_that_cannot_be_read_is_returned_exactly_as_it_was() {
        let data = b"some audio this cannot measure";
        let boundaries = words(&[(0.2, 1.0, "hello")]);

        assert_eq!(trim_edge_pauses(data, "hello", &boundaries), data);
    }

    #[test]
    fn a_clip_with_no_word_timings_is_returned_exactly_as_it_was() {
        let data = frame_clip(10);

        assert_eq!(trim_edge_pauses(&data, "hello", &[]), data);
    }
}
