//! The emphasis wrappers a reply carries, unwrapped to the words they hold.
//!
//! Mirrors the two emphasis branches of `SPEECH_EMPHASIS_PATTERN` in
//! `static/app-helpers.js` — `*word*` / `**word**` and the word-guarded
//! `_word_` — because those are the wrappers the prompts teach the model. The
//! browser path unwraps them, and so does the client's `serverSpeechText`
//! before it posts a sentence to `/api/speak`, but only outside a wrapper
//! bracket: `[ ]` and `( )` travel whole so the server can read them, and
//! emphasis the model wrote *inside* one arrives here with its markers on.
//! Since the server is the one that takes the wrapper off, the markup inside
//! it is the server's to take off too: left on, Edge reads the asterisks out
//! loud, which is how the narrator came to say "asterisk asterisk".
//!
//! The browser path's beat (`SPEECH_EMPHASIS_BEAT`, an em dash after the
//! emphasised words) is not added: that is a tuning of the browser's own clip,
//! and the narration is already read at the whisper tone's delivery.

/// `text` with every emphasis wrapper unwrapped to the words it holds.
///
/// Unwrapped left to right, the way the pattern's own replacement walks the
/// text, so a wrapper reads the same here as it does in the client.
#[must_use]
pub fn unwrap_emphasis_markup(text: &str) -> String {
    let source: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < source.len() {
        let wrapper = match source[index] {
            '*' => asterisk_wrapper(&source, index),
            '_' => underscore_wrapper(&source, index),
            _ => None,
        };
        if let Some((words, end)) = wrapper {
            out.push_str(&words);
            index = end;
            continue;
        }
        out.push(source[index]);
        index += 1;
    }
    out
}

/// The `*word*` or `**word**` that starts at `start`: its words, and the index
/// just past its closer.
///
/// Mirrors `\*{1,2}[^*]+\*{1,2}`: the opener takes two asterisks where there
/// are two and one where there is one, the body holds no asterisk at all, and
/// the closer takes two where they follow it. A run of three opens nothing
/// where the scan stands, so the next asterisk opens the wrapper instead —
/// the leftmost match the pattern finds.
fn asterisk_wrapper(source: &[char], start: usize) -> Option<(String, usize)> {
    let widest = if source.get(start + 1) == Some(&'*') {
        2
    } else {
        1
    };
    (1..=widest)
        .rev()
        .find_map(|opening| asterisk_span(source, start, opening))
}

/// One opening length's try at the wrapper: the body runs to the next
/// asterisk, and the closer takes both of a pair when they follow.
fn asterisk_span(source: &[char], start: usize, opening: usize) -> Option<(String, usize)> {
    let body_start = start + opening;
    if source.get(body_start).is_some_and(|ch| *ch == '*') {
        return None;
    }
    let body_end = source[body_start..].iter().position(|ch| *ch == '*')? + body_start;
    let closer = if source.get(body_end + 1) == Some(&'*') {
        2
    } else {
        1
    };
    Some((
        source[body_start..body_end].iter().collect(),
        body_end + closer,
    ))
}

/// The `_word_` that starts at `start`: its words, and the index just past its
/// closer.
///
/// Mirrors `(?<![A-Za-z0-9_])_[^_]+_(?![A-Za-z0-9_])`: the opener follows no
/// word character, the body holds no underscore, and the closer is followed by
/// no word character — which is what leaves the underscores in an identifier
/// like `total_return_pct` where they are.
fn underscore_wrapper(source: &[char], start: usize) -> Option<(String, usize)> {
    if start > 0 && is_word_char(source[start - 1]) {
        return None;
    }
    let body_start = start + 1;
    let body_end = source[body_start..].iter().position(|ch| *ch == '_')? + body_start;
    if body_end == body_start || source.get(body_end + 1).is_some_and(|ch| is_word_char(*ch)) {
        return None;
    }
    Some((source[body_start..body_end].iter().collect(), body_end + 1))
}

/// A character the underscore guard counts as part of a word: the
/// `[A-Za-z0-9_]` of the client's pattern.
fn is_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapped_word_keeps_only_its_words() {
        assert_eq!(unwrap_emphasis_markup("**very** tried"), "very tried");
        assert_eq!(unwrap_emphasis_markup("a *slow* drop"), "a slow drop");
        assert_eq!(unwrap_emphasis_markup("_quiet_ now"), "quiet now");
    }

    #[test]
    fn an_emphasis_run_inside_a_bracket_run_is_unwrapped() {
        // The reported reply: the bracket travels to the server whole, so the
        // emphasis written inside it arrives with its markers on.
        assert_eq!(
            unwrap_emphasis_markup("**grabs his hips and drops — all the way down**"),
            "grabs his hips and drops — all the way down"
        );
        assert_eq!(
            unwrap_emphasis_markup("[**grabs his hips** and drops]"),
            "[grabs his hips and drops]"
        );
    }

    #[test]
    fn a_marker_without_a_closer_is_left_as_written() {
        assert_eq!(unwrap_emphasis_markup("**oops"), "**oops");
        assert_eq!(unwrap_emphasis_markup("a * b"), "a * b");
        assert_eq!(unwrap_emphasis_markup("_one"), "_one");
        assert_eq!(unwrap_emphasis_markup("__"), "__");
    }

    #[test]
    fn underscores_inside_a_word_are_not_emphasis() {
        assert_eq!(
            unwrap_emphasis_markup("total_return_pct"),
            "total_return_pct"
        );
        assert_eq!(unwrap_emphasis_markup("my_quiet_script"), "my_quiet_script");
        assert_eq!(unwrap_emphasis_markup("_quiet_ing"), "_quiet_ing");
    }

    #[test]
    fn text_with_no_markup_comes_back_as_it_went() {
        assert_eq!(
            unwrap_emphasis_markup("He was born in London."),
            "He was born in London."
        );
        assert_eq!(unwrap_emphasis_markup(""), "");
    }
}
