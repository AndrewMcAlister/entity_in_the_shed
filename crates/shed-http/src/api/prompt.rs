//! The chat turn's system message: mode template, character card, language,
//! tone list and the runtime context, joined the way the source joins them.
//!
//! `build_combined_system_prompt` (`agent.py:7236`) sends one system message
//! instead of five, to save tokens. Every part of it is ported, in the order the
//! source keeps: the base prompt (`prompts/system_prompt.md`, `agent.py:600`),
//! the runtime context (`build_runtime_context_prompt`, `:7190`), the character
//! card (`build_character_system_prompt`, `:3031`), the language block
//! (`build_language_system_prompt`), the voice-mode nudge (`:7222`), the user
//! model and mind-state blocks (`:7229-7231`), the mode template
//! (`build_mode_prompt`, `:2190`) and the tone list (`build_tone_system_prompt`,
//! `:2200`).
//!
//! Three blocks the source fills are empty here: the user model and the mind
//! state are their own stages, so their prompt text arrives with them and is the
//! empty string until then — which is what the source's own "empty in the common
//! case" comment says of both — and the voice-mode nudge is empty because the
//! turn is not yet told whether it came from a mic.
//!
//! What is left out on purpose is the source's fixed registry of local tools
//! beside the MCP ones: the clone offers only the MCP tools the turn discovered,
//! so its `Available tools:` section lists those and says `(none this turn)` when
//! the listing is empty.

use chrono::{DateTime, Timelike, Utc};
use shed_prompts::language::build_language_system_prompt;
use shed_prompts::tone::build_tone_system_prompt;

/// The delivery styles the page offers (`deliveryStyleOptions`,
/// `templates/index.html:477`), in the page's own order.
pub const DELIVERY_STYLES: [&str; 5] = ["normal", "spooky", "shakespearean", "in-love", "roleplay"];

/// `normalizeDeliveryStyle` (`templates/index.html:768`): the style a request
/// asked for, or `normal` for anything else.
///
/// The page only ever sends one of the five. This is what keeps a hand-written
/// request from choosing a mode the prompt loader would silently read as spooky
/// (`load_prompt_template`'s fallback, `agent.py:2116`) while the sampler read
/// it as normal — one answer, taken here, for the prompt, the sampler and the
/// delivery style the reply reports.
#[must_use]
pub fn normalize_delivery_style(style: &str) -> &'static str {
    let normalized = style.trim().to_lowercase();
    // The page displays this mode as "Role Play"; accept that label as well as
    // the wire value used by the chat request.
    let normalized = if normalized == "role play" || normalized == "role-play" {
        "roleplay".to_owned()
    } else {
        normalized
    };
    DELIVERY_STYLES
        .iter()
        .find(|candidate| **candidate == normalized)
        .copied()
        .unwrap_or("normal")
}

/// The clock and the tool list: the part of the prompt that dates it
/// (`build_runtime_context_prompt`, `agent.py:7190`).
///
/// The clock is deliberately coarse — the date, the hour and the day's name,
/// never the second — because the engine reuses a parked prompt only while the
/// new request extends it exactly, and a per-request timestamp in the middle of
/// the system message makes every turn a full re-read of the prompt.
#[must_use]
pub fn build_runtime_context_prompt(
    tool_descriptions: &[(String, String)],
    now: DateTime<Utc>,
) -> String {
    let today = format!(
        "{{\"date\": \"{}\", \"hour\": {}, \"day_name\": \"{}\", \"timezone\": \"UTC\"}}",
        now.format("%Y-%m-%d"),
        now.hour(),
        now.format("%A"),
    );
    let tool_lines = if tool_descriptions.is_empty() {
        "(none this turn)".to_owned()
    } else {
        tool_descriptions
            .iter()
            .map(|(name, description)| format!("- {name}: {description}"))
            .collect::<Vec<String>>()
            .join("\n")
    };
    format!(
        "Trusted runtime context:\n- current_datetime: {today}\n\nAvailable tools:\n{tool_lines}"
    )
}

/// `build_combined_system_prompt` (`agent.py:7236`): one system message out of
/// the parts, in the source's order and with the source's separators.
///
/// The empty parts the source still emits — voice mode, the user model and the
/// mind state — are kept as empty strings here too, so the joined text has the
/// same shape the Python wrapper produces for the same inputs.
#[must_use]
pub fn build_combined_system_prompt(
    base_system_prompt: &str,
    tool_descriptions: &[(String, String)],
    character_prompt: &str,
    preferred_language: &str,
    mode_prompt: &str,
    now: DateTime<Utc>,
) -> String {
    let runtime_context = build_runtime_context_prompt(tool_descriptions, now);
    let language_prompt = build_language_system_prompt(preferred_language);
    let tone_prompt = build_tone_system_prompt(&shed_tts::tone_settings());
    let parts = [
        base_system_prompt,
        "",
        "---",
        "",
        runtime_context.as_str(),
        "",
        "---",
        "",
        character_prompt,
        "",
        "---",
        "",
        language_prompt.as_str(),
        "",
        "---",
        "",
        "",
        "",
        "---",
        "",
        "",
        "",
        "---",
        "",
        mode_prompt,
        "",
        "---",
        "",
        tone_prompt.as_str(),
    ];
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_style_reads_as_normal_and_the_five_read_as_themselves() {
        assert_eq!(normalize_delivery_style("normal"), "normal");
        assert_eq!(normalize_delivery_style("spooky"), "spooky");
        assert_eq!(normalize_delivery_style("Shakespearean"), "shakespearean");
        assert_eq!(normalize_delivery_style(" in-love "), "in-love");
        assert_eq!(normalize_delivery_style("roleplay"), "roleplay");
        assert_eq!(normalize_delivery_style(" Role Play "), "roleplay");
        assert_eq!(normalize_delivery_style("role-play"), "roleplay");
        assert_eq!(normalize_delivery_style(""), "normal");
        assert_eq!(normalize_delivery_style("panto"), "normal");
    }

    #[test]
    fn the_runtime_context_names_the_day_the_hour_and_the_tools() {
        let now = DateTime::from_timestamp(1_798_000_000, 0).unwrap_or_default();
        let context =
            build_runtime_context_prompt(&[("get_prices".to_owned(), "Prices".to_owned())], now);
        assert!(context.starts_with("Trusted runtime context:\n- current_datetime: {"));
        assert!(context.contains("\"hour\": "));
        assert!(context.ends_with("Available tools:\n- get_prices: Prices"));
    }

    #[test]
    fn an_empty_tool_list_says_so_rather_than_leaving_a_bare_heading() {
        let now = DateTime::from_timestamp(1_798_000_000, 0).unwrap_or_default();
        let context = build_runtime_context_prompt(&[], now);
        assert!(context.ends_with("Available tools:\n(none this turn)"));
    }

    #[test]
    fn the_combined_prompt_keeps_the_sources_order_of_parts() {
        let now = DateTime::from_timestamp(1_798_000_000, 0).unwrap_or_default();
        let combined = build_combined_system_prompt(
            "BASE PROMPT",
            &[],
            "CHARACTER CARD",
            "en-GB",
            "MODE PROMPT",
            now,
        );
        let base_at = combined.find("BASE PROMPT").unwrap_or(usize::MAX);
        let runtime_at = combined
            .find("Trusted runtime context:")
            .unwrap_or(usize::MAX);
        let character_at = combined.find("CHARACTER CARD").unwrap_or(usize::MAX);
        let mode_at = combined.find("MODE PROMPT").unwrap_or(usize::MAX);
        let tone_at = combined
            .find("Available voice tone tags:")
            .unwrap_or(usize::MAX);
        assert!(base_at < runtime_at, "the base prompt comes first");
        assert!(runtime_at < character_at, "then the runtime context");
        assert!(character_at < mode_at, "then the card, then the mode");
        assert!(mode_at < tone_at, "and the tone list is the last part");
        assert!(
            combined.contains("- alluring: lower, slower, softer - warm and intimate"),
            "the tone list is the source's wording: {combined}"
        );
    }
}
