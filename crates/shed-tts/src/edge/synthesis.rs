//! Microsoft Edge read-aloud synthesis over the same WebSocket protocol as
//! `edge-tts` 7.3.x.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{sink::SinkExt, stream::StreamExt};
use std::fmt;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tracing::warn;
use uuid::Uuid;

use super::token::{generate_sec_ms_gec_v2, TRUSTED_CLIENT_TOKEN};
use crate::speech_pauses::{trim_edge_pauses, WordTiming};

const BASE_URL: &str = "speech.platform.bing.com/consumer/speech/synthesize/readaloud";
const CHROMIUM_VERSION: &str = "143.0.3650.75";
const MAX_CHUNK_BYTES: usize = 4096;
/// The unit the service reports word positions in: 100-nanosecond ticks, as
/// `edge_tts`'s `TICKS_PER_SECOND`.
const TICKS_PER_SECOND: u64 = 10_000_000;
/// The bitrate of the output format the requests ask for
/// (`audio-24khz-48kbitrate-mono-mp3`), as `edge_tts`'s `MP3_BITRATE_BPS`.
const MP3_BITRATE_BPS: u64 = 48_000;
/// The `speech.config` payload: word boundaries reported, sentence boundaries
/// not, in the format `edge_tts` asks for (`communicate.py:435`).
const SPEECH_CONFIG_PAYLOAD: &str = concat!(
    "{\"context\":{\"synthesis\":{\"audio\":{\"metadataoptions\":{",
    "\"sentenceBoundaryEnabled\":\"false\",\"wordBoundaryEnabled\":\"true\"},",
    "\"outputFormat\":\"audio-24khz-48kbitrate-mono-mp3\"}}}}"
);

#[derive(Debug)]
pub enum EdgeSynthesisError {
    Request(String),
    NoAudio,
    Timeout,
}

impl fmt::Display for EdgeSynthesisError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(message) => write!(f, "Edge speech request failed: {message}"),
            Self::NoAudio => write!(f, "Edge speech service returned no audio"),
            Self::Timeout => write!(f, "Edge speech service timed out"),
        }
    }
}

impl std::error::Error for EdgeSynthesisError {}

pub async fn synthesize_edge(
    text: &str,
    voice: &str,
    rate: &str,
    pitch: &str,
    volume: &str,
    timeout_seconds: u64,
) -> Result<Vec<u8>, EdgeSynthesisError> {
    Ok(
        synthesize_edge_clip(text, voice, rate, pitch, volume, timeout_seconds)
            .await?
            .audio,
    )
}

/// One word the service placed in a clip, in the ticks it reported.
#[derive(Debug)]
struct WordBoundary {
    offset: u64,
    duration: u64,
    text: String,
}

/// A synthesized reply: the audio, and where the service placed each word in
/// it.
struct EdgeClip {
    audio: Vec<u8>,
    boundaries: Vec<WordTiming>,
}

/// Synthesize `text` as [`synthesize_edge`] does, keeping the word timings so
/// the pauses the engine wrote can be measured and shortened.
///
/// A text too long for one request is several requests played back to back,
/// and the service places each request's words from the start of that
/// request's own audio. Every later request's timings are moved on by the
/// length of the audio already joined ahead of it, read off the bytes at the
/// format's 48 kbps the way `edge_tts` does (`communicate.py:405`), so the
/// timings describe the joined clip.
async fn synthesize_edge_clip(
    text: &str,
    voice: &str,
    rate: &str,
    pitch: &str,
    volume: &str,
    timeout_seconds: u64,
) -> Result<EdgeClip, EdgeSynthesisError> {
    let cleaned = remove_incompatible_characters(text);
    let escaped = escape_xml(&cleaned);
    let chunks = split_text(&escaped, MAX_CHUNK_BYTES);
    let mut audio = Vec::new();
    let mut boundaries = Vec::new();
    for chunk in chunks {
        let (part, words) =
            synthesize_chunk(&chunk, voice, rate, pitch, volume, timeout_seconds).await?;
        let shift = offset_compensation(audio.len());
        boundaries.extend(words.into_iter().map(|word| timed_word(word, shift)));
        audio.extend_from_slice(&part);
    }
    if audio.is_empty() {
        return Err(EdgeSynthesisError::NoAudio);
    }
    Ok(EdgeClip { audio, boundaries })
}

/// How many ticks of audio `audio_bytes` hold at the format's 48 kbps: the
/// `edge_tts` byte-to-tick conversion, exact for a constant-bitrate stream.
fn offset_compensation(audio_bytes: usize) -> u64 {
    let bytes = u64::try_from(audio_bytes).unwrap_or(u64::MAX);
    bytes.saturating_mul(8).saturating_mul(TICKS_PER_SECOND) / MP3_BITRATE_BPS
}

/// A word's reported ticks moved on by `shift` and read out in seconds.
fn timed_word(word: WordBoundary, shift: u64) -> WordTiming {
    let start = word.offset.saturating_add(shift);
    let end = start.saturating_add(word.duration);
    WordTiming {
        start: ticks_to_seconds(start),
        end: ticks_to_seconds(end),
        text: word.text,
    }
}

/// `ticks` read out in seconds.
fn ticks_to_seconds(ticks: u64) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}

/// Speak a bracketed reply: every spoken segment is its own request, in its
/// own voice at its own rate, pitch and volume — bracketed scene prose
/// whispered the way the `whisper` tone whispers, in the narrator voice the
/// caller chose, the dialogue and round-bracket asides in the selected voice —
/// and every clip's pauses are cut to the lengths [`crate::speech_pauses`]
/// sets: commas halved, and full stops and the seams between clips at half
/// their former length.
/// The clips are concatenated the way [`synthesize_edge`] concatenates its
/// chunks. Every request asks for the same output format, so the concatenation
/// is the same bytes the browser already plays for a multi-chunk reply.
///
/// A reply with nothing left to say falls back to the raw text at the
/// request's own delivery, which is the source's `spoken or base_normalized`
/// (`agent.py:3784`).
pub async fn synthesize_edge_spoken(
    text: &str,
    voice: &str,
    narrator: &str,
    rate: f64,
    pitch: f64,
    volume: Option<f64>,
    timeout_seconds: u64,
) -> Result<Vec<u8>, EdgeSynthesisError> {
    let segments = crate::settings::spoken_segments(text, voice, narrator, rate, pitch, volume);
    let segments = if segments.is_empty() {
        vec![crate::settings::SpokenSegment {
            text: text.to_owned(),
            voice: voice.to_owned(),
            rate,
            pitch,
            volume,
        }]
    } else {
        segments
    };

    let mut audio = Vec::new();
    for segment in segments {
        let clip = synthesize_edge_clip(
            &segment.text,
            &segment.voice,
            &crate::settings::edge_rate_string(segment.rate),
            &crate::settings::edge_pitch_string(segment.pitch),
            &segment
                .volume
                .map_or_else(|| "+0%".to_owned(), crate::settings::edge_volume_string),
            timeout_seconds,
        )
        .await?;
        audio.extend_from_slice(&trim_edge_pauses(
            &clip.audio,
            &segment.text,
            &clip.boundaries,
        ));
    }
    Ok(audio)
}

async fn synthesize_chunk(
    text: &str,
    voice: &str,
    rate: &str,
    pitch: &str,
    volume: &str,
    timeout_seconds: u64,
) -> Result<(Vec<u8>, Vec<WordBoundary>), EdgeSynthesisError> {
    match timeout(
        Duration::from_secs(timeout_seconds.max(1)),
        synthesize_chunk_inner(text, voice, rate, pitch, volume),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(EdgeSynthesisError::Timeout),
    }
}

/// One request: its audio, and the word timings the service reported for it.
///
/// The request asks for word boundaries and not sentence boundaries, as
/// `edge_tts` does for its `WordBoundary` mode (`communicate.py:428`): the
/// pauses between the words are what [`trim_edge_pauses`] measures.
#[allow(clippy::too_many_lines)]
async fn synthesize_chunk_inner(
    text: &str,
    voice: &str,
    rate: &str,
    pitch: &str,
    volume: &str,
) -> Result<(Vec<u8>, Vec<WordBoundary>), EdgeSynthesisError> {
    let service_voice = service_voice_name(voice)?;
    let connection_id = Uuid::new_v4().simple().to_string();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?
        .as_secs();
    let token = generate_sec_ms_gec_v2(timestamp);
    let url = format!(
        "wss://{BASE_URL}/edge/v1?TrustedClientToken={TRUSTED_CLIENT_TOKEN}&ConnectionId={connection_id}&Sec-MS-GEC={token}&Sec-MS-GEC-Version=2-{CHROMIUM_VERSION}"
    );
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;
    let user_agent = format!(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{}.0.0.0 Safari/537.36 Edg/{}.0.0.0",
        CHROMIUM_VERSION.split('.').next().unwrap_or("143"),
        CHROMIUM_VERSION.split('.').next().unwrap_or("143")
    );
    let muid = format!(
        "muid={};",
        Uuid::new_v4().as_u128().to_string().to_uppercase()
    );
    request
        .headers_mut()
        .insert("User-Agent", header_value(&user_agent)?);
    request.headers_mut().insert(
        "Origin",
        header_value("chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold")?,
    );
    request
        .headers_mut()
        .insert("Pragma", header_value("no-cache")?);
    request
        .headers_mut()
        .insert("Cache-Control", header_value("no-cache")?);
    request.headers_mut().insert("Cookie", header_value(&muid)?);

    let (mut websocket, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;

    let date = http_date();
    let config = format!(
        "X-Timestamp:{date}\r\nContent-Type:application/json; charset=utf-8\r\nPath:speech.config\r\n\r\n{SPEECH_CONFIG_PAYLOAD}\r\n"
    );
    websocket
        .send(Message::Text(config.into()))
        .await
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;
    websocket
        .flush()
        .await
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;

    let request_id = Uuid::new_v4().simple().to_string();
    let ssml = format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'><voice name='{service_voice}'><prosody pitch='{pitch}' rate='{rate}' volume='{volume}'>{text}</prosody></voice></speak>"
    );
    let ssml_message = format!(
        "X-RequestId:{request_id}\r\nContent-Type:application/ssml+xml\r\nX-Timestamp:{date}Z\r\nPath:ssml\r\n\r\n{ssml}"
    );
    websocket
        .send(Message::Text(ssml_message.into()))
        .await
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;
    websocket
        .flush()
        .await
        .map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;

    let mut audio = Vec::new();
    let mut boundaries = Vec::new();
    while let Some(message) = websocket.next().await {
        let message = message.map_err(|error| EdgeSynthesisError::Request(error.to_string()))?;
        match message {
            Message::Binary(data) => {
                if data.len() < 2 {
                    return Err(EdgeSynthesisError::Request(
                        "binary frame missing header length".to_owned(),
                    ));
                }
                let header_length = u16::from_be_bytes([data[0], data[1]]) as usize;
                if header_length > data.len() {
                    return Err(EdgeSynthesisError::Request(
                        "binary header length exceeds frame".to_owned(),
                    ));
                }
                let (headers, payload) =
                    split_headers(&data[..header_length], &data[header_length + 2..]);
                if headers.get("Path").map(String::as_str) != Some("audio") {
                    return Err(EdgeSynthesisError::Request(
                        "binary frame is not audio".to_owned(),
                    ));
                }
                let content_type = headers.get("Content-Type").map(String::as_str);
                if content_type == Some("audio/mpeg") {
                    if payload.is_empty() {
                        return Err(EdgeSynthesisError::Request(
                            "audio frame missing data".to_owned(),
                        ));
                    }
                    audio.extend_from_slice(payload);
                } else if content_type.is_none() && !payload.is_empty() {
                    return Err(EdgeSynthesisError::Request(
                        "audio frame without content type has data".to_owned(),
                    ));
                }
            }
            Message::Text(text) => {
                let encoded = text.as_bytes();
                let separator = encoded
                    .windows(4)
                    .position(|window| window == b"\r\n\r\n")
                    .ok_or_else(|| {
                        EdgeSynthesisError::Request(
                            "text frame missing header separator".to_owned(),
                        )
                    })?;
                let headers = parse_text_headers(&encoded[..separator]);
                let payload = &encoded[separator + 4..];
                match headers.get("Path").map(String::as_str) {
                    Some("turn.end") => break,
                    Some("audio.metadata") => boundaries.extend(word_boundaries(payload)),
                    Some("response") | Some("turn.start") => {}
                    _ => {
                        warn!(path = ?payload, "unexpected Edge speech frame");
                        return Err(EdgeSynthesisError::Request(
                            "unexpected Edge speech frame".to_owned(),
                        ));
                    }
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    if audio.is_empty() {
        return Err(EdgeSynthesisError::NoAudio);
    }
    Ok((audio, boundaries))
}

/// The words one `audio.metadata` payload reports, in the ticks it reports.
///
/// The payload is the service's `{"Metadata":[{"Type":"WordBoundary","Data":
/// {"Offset":…, "Duration":…, "text":{"Text":"…"}}}, …]}`, the same shape
/// `edge_tts` reads (`communicate.py:386`). Every other metadata type is
/// skipped, and so is anything unreadable: timings only decide where silence
/// may be cut, and a clip whose timings are missing is left whole.
fn word_boundaries(payload: &[u8]) -> Vec<WordBoundary> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return Vec::new();
    };
    let Some(entries) = value.get("Metadata").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|entry| {
            entry.get("Type").and_then(serde_json::Value::as_str) == Some("WordBoundary")
        })
        .filter_map(|entry| {
            let data = entry.get("Data")?;
            Some(WordBoundary {
                offset: data.get("Offset")?.as_u64()?,
                duration: data.get("Duration")?.as_u64()?,
                text: data.pointer("/text/Text")?.as_str()?.to_owned(),
            })
        })
        .collect()
}

fn split_headers<'a>(
    headers: &[u8],
    payload: &'a [u8],
) -> (std::collections::HashMap<String, String>, &'a [u8]) {
    let text = String::from_utf8_lossy(headers);
    let mut map = std::collections::HashMap::new();
    for line in text.split("\r\n") {
        if let Some((name, value)) = line.split_once(':') {
            map.insert(name.trim().to_owned(), value.trim().to_owned());
        }
    }
    (map, payload)
}

fn parse_text_headers(headers: &[u8]) -> std::collections::HashMap<String, String> {
    let text = String::from_utf8_lossy(headers);
    let mut map = std::collections::HashMap::new();
    for line in text.split("\r\n") {
        if let Some((name, value)) = line.split_once(':') {
            map.insert(name.trim().to_owned(), value.trim().to_owned());
        }
    }
    map
}

fn service_voice_name(voice: &str) -> Result<String, EdgeSynthesisError> {
    let mut parts = voice.splitn(3, '-');
    let (Some(lang), Some(region), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(EdgeSynthesisError::Request(format!(
            "invalid Edge voice: {voice}"
        )));
    };
    if !lang.chars().all(|ch| ch.is_ascii_lowercase())
        || !region.chars().all(|ch| ch.is_ascii_uppercase())
        || !name.ends_with("Neural")
    {
        return Err(EdgeSynthesisError::Request(format!(
            "invalid Edge voice: {voice}"
        )));
    }
    Ok(format!(
        "Microsoft Server Speech Text to Speech Voice ({lang}-{region}, {name})"
    ))
}

fn remove_incompatible_characters(text: &str) -> String {
    text.chars()
        .map(|ch| {
            let code = ch as u32;
            if (code <= 8) || ((11..=12).contains(&code)) || ((14..=31).contains(&code)) {
                ' '
            } else {
                ch
            }
        })
        .collect()
}

fn escape_xml(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn header_value(
    value: &str,
) -> Result<tokio_tungstenite::tungstenite::http::HeaderValue, EdgeSynthesisError> {
    value.parse().map_err(
        |error: tokio_tungstenite::tungstenite::http::header::InvalidHeaderValue| {
            EdgeSynthesisError::Request(error.to_string())
        },
    )
}

fn http_date() -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let days = (seconds / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let calendar_year = if month <= 2 { year + 1 } else { year };
    let hour = seconds % 86_400 / 3_600;
    let minute = seconds % 3_600 / 60;
    let second = seconds % 60;
    format!(
        "{} {} {:02} {:04} {:02}:{:02}:{:02} GMT+0000 (Coordinated Universal Time)",
        WEEKDAYS[days.rem_euclid(7) as usize],
        MONTHS[month as usize - 1],
        day,
        calendar_year,
        hour,
        minute,
        second
    )
}

fn split_text(text: &str, max_bytes: usize) -> Vec<String> {
    if text.len() <= max_bytes {
        return vec![text.to_owned()];
    }
    let mut chunks = Vec::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        if remaining.len() <= max_bytes {
            chunks.push(remaining.to_owned());
            break;
        }
        let mut split = max_bytes;
        while split > 0 && !remaining.is_char_boundary(split) {
            split -= 1;
        }
        if split == 0 {
            chunks.push(remaining.to_owned());
            break;
        }
        let candidate = &remaining[..split];
        let preferred = candidate
            .rfind(['\n', ' '])
            .filter(|index| *index + 1 < split);
        let end = preferred.map_or(split, |index| index + 1);
        chunks.push(remaining[..end].trim().to_owned());
        remaining = remaining[end..].trim_start();
    }
    chunks.retain(|chunk| !chunk.is_empty());
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn edge_synthesises_mp3() {
        let audio = synthesize_edge(
            "Testing the Edge speech path.",
            "en-US-AriaNeural",
            "+0%",
            "+0Hz",
            "+0%",
            60,
        )
        .await;
        let audio = match audio {
            Ok(audio) => audio,
            Err(error) => panic!("Edge synthesis should succeed: {error}"),
        };
        assert!(audio.len() > 100);
        assert_eq!(audio[0], 0xFF);
        assert_eq!(audio[1] & 0xE0, 0xE0);
    }

    #[test]
    fn the_config_asks_for_word_boundaries_and_not_sentence_boundaries() {
        let Ok(config) = serde_json::from_str::<serde_json::Value>(SPEECH_CONFIG_PAYLOAD) else {
            panic!("the speech.config payload should be JSON");
        };
        let options = config.pointer("/context/synthesis/audio/metadataoptions");
        assert_eq!(
            options.and_then(|value| value.get("wordBoundaryEnabled")),
            Some(&serde_json::json!("true"))
        );
        assert_eq!(
            options.and_then(|value| value.get("sentenceBoundaryEnabled")),
            Some(&serde_json::json!("false"))
        );
        assert_eq!(
            config.pointer("/context/synthesis/audio/outputFormat"),
            Some(&serde_json::json!("audio-24khz-48kbitrate-mono-mp3"))
        );
    }

    #[test]
    fn a_metadata_payload_reports_the_words_and_the_ticks_they_sit_at() {
        let payload = br#"{"Metadata":[
            {"Type":"WordBoundary","Data":{"Offset":1000000,"Duration":5000000,
                "text":{"Text":"Mmm","Length":3,"BoundaryType":"WordBoundary"}}},
            {"Type":"SessionEnd","Data":{}},
            {"Type":"WordBoundary","Data":{"Offset":12000000,"Duration":3000000,
                "text":{"Text":"and"}}}
        ]}"#;

        let words = word_boundaries(payload);

        assert_eq!(words.len(), 2);
        assert_eq!(words[0].offset, 1_000_000);
        assert_eq!(words[0].duration, 5_000_000);
        assert_eq!(words[0].text, "Mmm");
        assert_eq!(words[1].offset, 12_000_000);
        assert_eq!(words[1].text, "and");
    }

    #[test]
    fn a_payload_this_cannot_read_reports_no_words() {
        assert!(word_boundaries(b"not json").is_empty());
        assert!(word_boundaries(br#"{"Metadata":[]}"#).is_empty());
        assert!(word_boundaries(br#"{"Metadata":[{"Type":"WordBoundary"}]}"#).is_empty());
    }

    #[test]
    fn a_reported_word_is_moved_on_by_the_audio_already_ahead_of_it() {
        let word = WordBoundary {
            offset: 10_000_000,
            duration: 5_000_000,
            text: "there".to_owned(),
        };

        // 3 600 bytes of 48 kbps audio is 0.6 s, so a word the service placed
        // one second into its own request sits at 1.6 s in the joined clip.
        let timed = timed_word(word, offset_compensation(3_600));

        assert_eq!(timed.text, "there");
        assert!((timed.start - 1.6).abs() < 1e-9);
        assert!((timed.end - 2.1).abs() < 1e-9);
        assert_eq!(offset_compensation(0), 0);
    }
}
