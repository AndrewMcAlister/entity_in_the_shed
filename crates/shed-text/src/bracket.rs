//! Where each run of dialogue ends and the bracketed runs between them begin.
//!
//! Ported from `utils/text.py:396` (`segment_text_by_brackets`) and
//! `utils/text.py:459` (`merge_main_segments_with_punctuation`), which the
//! speech path reads before it asks a provider for audio: a bracket with no
//! closer wraps nothing. The source drops square-bracket scene text and
//! speaks round-bracket asides at the dialogue's own rate; this clone speaks
//! square-bracket scene-setting prose in the narrator's voice, faster and
//! quieter, and round brackets stay verbal asides in the speaker's own voice
//! (`docs/PARITY.md`). Braces carry scene-setting prose too, for the places a
//! reply wraps it that way; a brace run holding one marker word is a tone tag
//! (`{excited}`, `{/excited}`), which the stream splitter owns, so it stays in
//! the dialogue text for its own stripper to remove.
//!
//! `spoken_text_from_segments` (`utils/text.py:532`) is not carried: it joins
//! every spoken segment into one string because the source speaks them all at
//! the same rate, and this clone reads the narration at its own rate and in
//! its own voice, so the segments are synthesised apart and concatenated as
//! audio.

/// What a bracketed run of text is, which decides who speaks it and at what
/// rate: the source's `"main"`/`"scene"`/`"aside"` strings, with the clone's
/// rule that scene text is spoken in the narrator's voice rather than dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    /// Ordinary dialogue text.
    Main,
    /// The content of `[square brackets]` or `{curly braces}`, scene-setting
    /// prose: whispered in the narrator's voice, slower and quieter than the
    /// dialogue.
    Narration,
    /// The content of `(round brackets)`, a verbal aside: spoken in the
    /// speaker's own voice, as part of the dialogue.
    Aside,
}

/// One run of text and what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// What the run is.
    pub kind: SegmentKind,
    /// The run's text, without its wrapper brackets.
    pub text: String,
}

impl Segment {
    fn new(kind: SegmentKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }

    fn main(text: impl Into<String>) -> Self {
        Self::new(SegmentKind::Main, text)
    }
}

/// The opener a character is, with its closer and what a run it wraps is.
fn opener(ch: char) -> Option<(char, SegmentKind)> {
    match ch {
        '[' => Some((']', SegmentKind::Narration)),
        '{' => Some(('}', SegmentKind::Narration)),
        '(' => Some((')', SegmentKind::Aside)),
        _ => None,
    }
}

/// Where the tone tag that starts at `index` ends, if one does.
///
/// A tone tag is one marker word in braces: `{excited}`, `{/excited}`. That
/// shape is the stream splitter's markup and is stripped before speech, not
/// this reader's scene prose, so it stays whole in the dialogue text. Scene
/// prose carries words of its own, so only a one-word body counts as a tag.
fn tone_tag_end(source: &[char], index: usize) -> Option<usize> {
    if source.get(index) != Some(&'{') {
        return None;
    }
    let end = source[index + 1..].iter().position(|ch| *ch == '}')? + index + 1;
    let body: String = source[index + 1..end].iter().collect();
    let name = body.trim();
    let name = name.strip_prefix('/').unwrap_or(name).trim();
    is_tone_name(name).then_some(end + 1)
}

/// A marker word: a letter followed by letters, digits, `_` or `-`, the
/// `[A-Za-z][A-Za-z0-9_-]*` of the tone-tag pattern in `static/app-helpers.js`
/// and `_MARKUP_TOKEN_PATTERN` in `utils/text.py`.
fn is_tone_name(word: &str) -> bool {
    let mut chars = word.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// Where the dialogue run that starts at `index` ends: at the first bracket
/// that opens or closes a wrapper, with any tone tag stepped over whole so its
/// braces do not end the run.
fn main_run_end(source: &[char], mut index: usize) -> usize {
    while index < source.len() {
        if let Some(end) = tone_tag_end(source, index) {
            index = end;
            continue;
        }
        if is_bracket_char(source[index]) || opener(source[index]).is_some() {
            break;
        }
        index += 1;
    }
    index
}

/// `utils/text.py:393`'s `_BRACKET_CHARACTERS`: every character that may open
/// or close a wrapper. A character of this set that opens nothing is dropped.
fn is_bracket_char(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']')
}

/// Split text into main runs and the bracketed runs between them.
///
/// A bracket is wrapper markup only when the text closes it. An opening bracket
/// with no closer anywhere after it wraps no words, so the bracket itself is
/// dropped and the text around it stands as ordinary dialogue -- a scan that
/// stopped on it would spin on the same character forever, which is what a
/// reply whose aside was cut in half used to do to every request behind it.
/// The same goes for a closer with nothing open.
///
/// Punctuation is kept with the surrounding text to avoid fragmentation;
/// [`merge_main_segments_with_punctuation`] is what puts a stray mark back
/// with the words it belongs to.
///
/// A brace run holding one marker word is a tone tag, not narration: it stays
/// in the dialogue run it sits in, whole.
#[must_use]
pub fn segment_text_by_brackets(text: &str) -> Vec<Segment> {
    let source: Vec<char> = text.chars().collect();
    let mut segments = Vec::new();
    let mut index = 0;
    while index < source.len() {
        match opener(source[index]) {
            Some((closer, kind)) if tone_tag_end(&source, index).is_none() => {
                let end = source[index + 1..]
                    .iter()
                    .position(|ch| *ch == closer)
                    .map_or(usize::MAX, |offset| index + 1 + offset);
                if end == usize::MAX {
                    // Nothing closes it: step over the bracket alone and carry on.
                    index += 1;
                    continue;
                }
                segments.push(Segment::new(kind, chars_to_string(&source[index + 1..end])));
                index = end + 1;
            }
            _ => {
                let start = index;
                index = main_run_end(&source, index);
                if start < index {
                    segments.push(Segment::main(chars_to_string(&source[start..index])));
                } else {
                    // A bracket that is not a wrapper: drop it and carry on.
                    index += 1;
                }
            }
        }
    }
    segments
}

/// Merge main runs while handling punctuation that gets separated by brackets.
///
/// For example: "He was born (in London)." becomes:
///   raw segments: [main "He was born ", aside "in London", main "."]
///   merged: [main "He was born ", aside "in London."]
///
/// and "He was born [in London]." keeps the narration, its punctuation with
/// it:
///   raw segments: [main "He was born ", narration "in London", main "."]
///   merged: [main "He was born ", narration "in London."]
///
/// The goal is to attach punctuation that follows brackets back to the
/// segment that speaks it: a wrapper that is spoken keeps its own mark,
/// because a request of a bare mark would only be silence.
#[must_use]
pub fn merge_main_segments_with_punctuation(segments: &[Segment]) -> Vec<Segment> {
    let mut merged: Vec<Segment> = Vec::new();
    let mut index = 0;
    while index < segments.len() {
        if segments[index].kind != SegmentKind::Main {
            merged.push(segments[index].clone());
            index += 1;
            continue;
        }

        // Collect all consecutive main runs first.
        let mut main_texts = vec![segments[index].text.clone()];
        let mut next = index + 1;
        while next < segments.len() && segments[next].kind == SegmentKind::Main {
            main_texts.push(segments[next].text.clone());
            next += 1;
        }

        // A wrapper immediately after the main block, then a punctuation-only
        // main run: the mark is the wrapper's, or the words before it are.
        if next < segments.len()
            && segments[next].kind != SegmentKind::Main
            && next + 1 < segments.len()
            && segments[next + 1].kind == SegmentKind::Main
        {
            let punctuation = segments[next + 1].text.trim();
            if starts_with_punctuation(punctuation) {
                // The wrapper is spoken, so its punctuation is spoken with it:
                // after the main block that comes before it.
                merged.push(Segment::main(main_texts.concat()));
                merged.push(Segment::new(
                    segments[next].kind,
                    format!("{}{}", segments[next].text.trim_end(), punctuation),
                ));
                index = next + 2;
                continue;
            }
        }

        merged.push(Segment::main(main_texts.concat()));
        index = next;
    }
    merged
}

/// `utils/text.py:498`'s `punctuation.strip()[0] in ".!?,:;"` — a trimmed run
/// that is not empty and opens with one of the five marks.
fn starts_with_punctuation(text: &str) -> bool {
    matches!(
        text.chars().next(),
        Some('.') | Some('!') | Some('?') | Some(',') | Some(':')
    )
}

fn chars_to_string(chars: &[char]) -> String {
    chars.iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(segments: &[Segment]) -> Vec<(SegmentKind, &str)> {
        segments
            .iter()
            .map(|segment| (segment.kind, segment.text.as_str()))
            .collect()
    }

    #[test]
    fn balanced_wrappers_are_classified() {
        assert_eq!(
            kinds(&segment_text_by_brackets("He was born (in London).")),
            [
                (SegmentKind::Main, "He was born "),
                (SegmentKind::Aside, "in London"),
                (SegmentKind::Main, "."),
            ]
        );
        assert_eq!(
            kinds(&segment_text_by_brackets("He was born [in London].")),
            [
                (SegmentKind::Main, "He was born "),
                (SegmentKind::Narration, "in London"),
                (SegmentKind::Main, "."),
            ]
        );
    }

    #[test]
    fn nothing_is_no_segments() {
        assert!(segment_text_by_brackets("").is_empty());
    }

    #[test]
    fn an_opener_with_no_closer_wraps_nothing() {
        // The regression. The scan used to sit on the "(" for ever, so every
        // request behind it waited on a segment that never came. The bracket
        // wraps nothing, so it is dropped and the words stand as they are.
        assert_eq!(
            kinds(&segment_text_by_brackets(
                "(Mmm, and you know, a berry that is too ripe..."
            )),
            [(
                SegmentKind::Main,
                "Mmm, and you know, a berry that is too ripe..."
            )]
        );
    }

    #[test]
    fn text_around_an_unclosed_opener_is_still_reached() {
        // The bracket is gone; the words either side of it are two main runs,
        // which the callers join back into the one utterance it was.
        assert_eq!(
            kinds(&segment_text_by_brackets(
                "He said (and then stopped. Nothing more."
            )),
            [
                (SegmentKind::Main, "He said "),
                (SegmentKind::Main, "and then stopped. Nothing more."),
            ]
        );
    }

    #[test]
    fn a_closer_with_nothing_open_is_dropped() {
        assert_eq!(
            kinds(&segment_text_by_brackets("text) more")),
            [(SegmentKind::Main, "text"), (SegmentKind::Main, " more"),]
        );
    }

    #[test]
    fn tone_tags_are_not_brackets_here() {
        // Braces are the stream splitter's markup, not this reader's. The tag
        // text stays put and the caller strips it.
        assert_eq!(
            kinds(&segment_text_by_brackets("{excited}Hi{/excited}")),
            [(SegmentKind::Main, "{excited}Hi{/excited}")]
        );
        // A tag beside words and beside scene prose holds neither of them.
        assert_eq!(
            kinds(&segment_text_by_brackets(
                "{excited}Hi there{/excited}{the room was cold}"
            )),
            [
                (SegmentKind::Main, "{excited}Hi there{/excited}"),
                (SegmentKind::Narration, "the room was cold"),
            ]
        );
        // The spaced tag a model writes is the same tag.
        assert_eq!(
            kinds(&segment_text_by_brackets("{ excited }Hi")),
            [(SegmentKind::Main, "{ excited }Hi")]
        );
    }

    #[test]
    fn brace_scene_prose_is_narration_like_square_brackets() {
        assert_eq!(
            kinds(&segment_text_by_brackets(
                "He said {the room was cold} and left."
            )),
            [
                (SegmentKind::Main, "He said "),
                (SegmentKind::Narration, "the room was cold"),
                (SegmentKind::Main, " and left."),
            ]
        );
    }

    #[test]
    fn an_unclosed_brace_wraps_nothing_and_a_stray_one_is_text() {
        // A brace no closer follows wraps no words, so the words stand as
        // dialogue -- the same rule the other openers follow. A stray closer
        // stays in the text: braces are also tone markup, and the stripper,
        // not this reader, removes the tag it belonged to.
        assert_eq!(
            kinds(&segment_text_by_brackets("He said {and then stopped.")),
            [
                (SegmentKind::Main, "He said "),
                (SegmentKind::Main, "and then stopped."),
            ]
        );
        assert_eq!(
            kinds(&segment_text_by_brackets("text} more")),
            [(SegmentKind::Main, "text} more")]
        );
    }

    #[test]
    fn punctuation_after_an_aside_stays_with_the_aside() {
        // "He was born (in London)." -- the full stop is the aside's, and a
        // request of its own it would only be silence.
        assert_eq!(
            kinds(&merge_main_segments_with_punctuation(&[
                Segment::main("He was born "),
                Segment::new(SegmentKind::Aside, "in London"),
                Segment::main("."),
            ])),
            [
                (SegmentKind::Main, "He was born "),
                (SegmentKind::Aside, "in London."),
            ]
        );
    }

    #[test]
    fn punctuation_after_a_narration_run_stays_with_the_narration() {
        // The narration is spoken, in the narrator's voice, so its full stop
        // is spoken with it.
        assert_eq!(
            kinds(&merge_main_segments_with_punctuation(&[
                Segment::main("He was born "),
                Segment::new(SegmentKind::Narration, "in London"),
                Segment::main("."),
            ])),
            [
                (SegmentKind::Main, "He was born "),
                (SegmentKind::Narration, "in London."),
            ]
        );
    }

    #[test]
    fn anything_but_punctuation_after_a_wrapper_is_left_alone() {
        // A main run with words in it is the next sentence, not a stray mark.
        assert_eq!(
            kinds(&merge_main_segments_with_punctuation(&[
                Segment::main("a "),
                Segment::new(SegmentKind::Aside, "b"),
                Segment::main(" x"),
            ])),
            [
                (SegmentKind::Main, "a "),
                (SegmentKind::Aside, "b"),
                (SegmentKind::Main, " x"),
            ]
        );
    }

    #[test]
    fn consecutive_main_runs_become_one() {
        assert_eq!(
            kinds(&merge_main_segments_with_punctuation(&[
                Segment::main("a"),
                Segment::main("b"),
            ])),
            [(SegmentKind::Main, "ab")]
        );
    }

    #[test]
    fn nothing_in_nothing_out() {
        assert!(merge_main_segments_with_punctuation(&[]).is_empty());
    }
}
