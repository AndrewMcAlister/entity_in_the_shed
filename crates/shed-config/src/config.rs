//! The typed application configuration.
//!
//! Stage 1 carries the slice the smoke-boot server needs: storage root, log
//! level, model names, the MCP config block `/health` reports, and the bind
//! address. Stage 2 adds the LM Studio engine block — its address, the
//! discovery timeout, the retry ladder and the models directory — because
//! that is what model discovery reads. Stage 3 adds the settings the browser
//! routes read: the reply watchdog and context-window sizes (with the engine
//! block), the OpenAI key `/api/models` appends on, the two flags the page is
//! rendered with, and the TTS block `/api/voices` answers from. Later stages
//! extend this struct as they port their config regions (`agent.py:376–955`);
//! the `.env.example` settings gate keeps the two in step.

use std::path::{Path, PathBuf};

use crate::envsrc::EnvSource;
use crate::lm::{LmEngine, LmStudio};
use crate::parse::{
    getenv_float, getenv_int, getenv_str, normalize_model_name, parse_bool, parse_json_list,
    parse_json_map,
};
use crate::ConfigError;

/// Clone default, deliberately distinct from the Python app's
/// `C:\Temp\entity-in-the-shed` so both services can run at once (plan D9).
pub const DEFAULT_STORAGE_ROOT: &str = r"C:\Temp\entity_in_the_shed";

/// The five levels Python's `logging` module exposes to `LOG_LEVEL`,
/// canonicalised: `WARN`/`FATAL` are the source's aliases, and everything
/// above ERROR shares the log crate's top filter level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
    Critical,
}

/// Everything the process knows about its configuration, parsed once.
#[derive(Debug, Clone)]
pub struct AppConfig {
    /// `BASE_DIR` (`agent.py:44`): the executable's folder, the root every
    /// bundled directory hangs off — `CHARACTER_PROFILES_DIR` is
    /// `BASE_DIR / "characters"` (`agent.py:349`).
    pub base_dir: PathBuf,
    /// Resolved and created at startup; never read again from the environment.
    pub storage_root: PathBuf,
    pub log_level: LogLevel,
    pub ai_model: String,
    pub lm_engine_normal_model: String,
    /// The engine Stage 2 discovers models from: address, timeout, retry ladder.
    pub lm: LmEngine,
    /// Where the model files live on disk — the root the disk scan walks.
    pub lm_studio: LmStudio,
    pub mcp: McpConfig,
    pub host: String,
    pub port: u16,
    /// `OPENAI_API_KEY` (`agent.py:458`): non-blank is the only thing
    /// `/api/models` tests for before it appends the two OpenAI entries.
    pub openai_api_key: String,
    /// `MODEL_SELECTION_REQUIRES_PASSWORD` (`agent.py:590`): the page hides
    /// its model picker behind a password when this is true.
    pub model_selection_requires_password: bool,
    /// The TTS block `/api/voices` answers from.
    pub tts: TtsSettings,
    /// The entity block `/api/entity/*` answers from.
    pub entity: EntitySettings,
}

impl AppConfig {
    /// Boot-time load: `.env` next to the executable (the clone of
    /// `load_dotenv(BASE_DIR / ".env", override=True)`, `agent.py:299`),
    /// merged over the process environment, then validated in full
    /// (principle 14).
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(&base_dir()?)
    }

    /// The same load with the home directory named from outside: the
    /// `--base-dir` a dev run passes, so `cargo run` reads the repository's
    /// `.env`, `templates/`, `styles/`, `static/` and `characters/` rather
    /// than the empty `target/debug` the exe sits in. The installed layout
    /// needs no flag because the Stage 8 installer puts those files beside
    /// the executable, which is what [`AppConfig::load`] uses.
    pub fn load_from(base_dir: &Path) -> Result<Self, ConfigError> {
        let source = EnvSource::load(&base_dir.join(".env"))?;
        Self::from_source(&source, base_dir)
    }

    /// Test seam: build from an injected source and base directory.
    pub fn from_source(src: &EnvSource, base_dir: &Path) -> Result<Self, ConfigError> {
        Ok(Self {
            storage_root: resolve_storage_dir(src, base_dir)?,
            base_dir: base_dir.to_path_buf(),
            log_level: LogLevel::from_setting(&getenv_str(src, "LOG_LEVEL", "INFO")),
            ai_model: normalize_model_name(&getenv_str(src, "AI_MODEL", ""), ""),
            lm_engine_normal_model: normalize_model_name(
                &getenv_str(src, "LM_ENGINE_NORMAL_MODEL", ""),
                "",
            ),
            lm: LmEngine::from_source(src),
            lm_studio: LmStudio::from_source(src),
            mcp: McpConfig::from_source(src)?,
            host: getenv_str(src, "APP_HOST", "0.0.0.0").trim().to_owned(),
            port: parse_port(src)?,
            openai_api_key: getenv_str(src, "OPENAI_API_KEY", "").trim().to_owned(),
            model_selection_requires_password: parse_bool(
                src.get("MODEL_SELECTION_REQUIRES_PASSWORD"),
                false,
            ),
            tts: TtsSettings::from_source(src),
            entity: EntitySettings::from_source(src),
        })
    }
}

/// The text-to-speech settings the voice routes read (`agent.py:557-564`).
/// The rest of the `TTS_*` block — the timeout, the cache caps, the default
/// rate and pitch the audition sends — arrives with the stage that synthesises
/// speech.
#[derive(Debug, Clone)]
pub struct TtsSettings {
    /// `TTS_PROVIDER` (`agent.py:557`): which provider's voices the catalog
    /// lists. The source's default is `windows`; `edge` and `auto` widen it,
    /// and any other name lists nothing (`shed_tts::catalog::list_available_voices`).
    pub provider: String,
    /// `TTS_DEFAULT_VOICE` (`agent.py:558`): the voice `choose_tts_voice`
    /// prefers when it is in the catalog; blank defers to the scored order.
    pub default_voice: String,
    /// `TTS_BROWSER_FALLBACK` (`agent.py:564`) as the page sees it: the source
    /// reads an int and `index()` renders `bool(…)`, so any nonzero value —
    /// not just 1 — enables the browser's own speech synthesis.
    pub browser_fallback: bool,
    /// `TTS_DEFAULT_RATE` (`agent.py:561`), the neutral speech rate a delivery
    /// style multiplies before the route clamps it.
    pub default_rate: f64,
    /// `TTS_TIMEOUT` (`agent.py:558`), the whole-synthesis timeout in seconds.
    pub timeout_seconds: u64,
}

impl TtsSettings {
    #[must_use]
    pub fn from_source(src: &EnvSource) -> Self {
        Self {
            provider: getenv_str(src, "TTS_PROVIDER", "windows")
                .trim()
                .to_lowercase(),
            default_voice: getenv_str(src, "TTS_DEFAULT_VOICE", "").trim().to_owned(),
            browser_fallback: getenv_int(src, "TTS_BROWSER_FALLBACK", 1) != 0,
            default_rate: getenv_float(src, "TTS_DEFAULT_RATE", 1.0),
            timeout_seconds: getenv_int(src, "TTS_TIMEOUT", 60).max(1) as u64,
        }
    }
}

/// The entity block the picker's proactive delivery and its routes read.
/// Everything is off by default, as the source's unprompted-speech switches are.
#[derive(Debug, Clone)]
pub struct EntitySettings {
    pub proactive_enabled: bool,
    pub say_enabled: bool,
    pub sse_enabled: bool,
    pub outbox_poll_ms: u64,
    pub sse_max_subscribers: u64,
}

impl EntitySettings {
    #[must_use]
    pub fn from_source(src: &EnvSource) -> Self {
        Self {
            proactive_enabled: parse_bool(src.get("ENTITY_PROACTIVE_ENABLED"), false),
            say_enabled: parse_bool(src.get("ENTITY_SAY_ENABLED"), false),
            sse_enabled: parse_bool(src.get("ENTITY_SSE_ENABLED"), false),
            outbox_poll_ms: getenv_int(src, "ENTITY_OUTBOX_POLL_MS", 2000).max(500) as u64,
            sse_max_subscribers: getenv_int(src, "ENTITY_SSE_MAX_SUBSCRIBERS", 4).max(1) as u64,
        }
    }
}

/// The McTrader MCP block (`agent.py:470–476`, `1764–1802`). Stage 1 parses
/// and validates it for `/health`; the live session arrives at Stage 5.
#[derive(Debug, Clone)]
pub struct McpConfig {
    pub server_name: String,
    transport_setting: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub url: String,
    /// Effective timeout: the raw `max(1, …)` floor raised to 5 seconds by
    /// `build_mctrader_mcp_config` (`agent.py:1780`).
    pub timeout_seconds: i64,
    pub cache_ttl_seconds: i64,
}

impl McpConfig {
    /// Parse the `MCTRADER_MCP_*` block from an environment source. Public so
    /// the HTTP layer's byte-parity tests can build synthetic configs.
    pub fn from_source(src: &EnvSource) -> Result<Self, ConfigError> {
        let server_name = getenv_str(src, "MCTRADER_MCP_SERVER_NAME", "mctrader")
            .trim()
            .to_owned();
        let server_name = if server_name.is_empty() {
            "mctrader".to_owned()
        } else {
            server_name
        };
        let timeout_raw = getenv_int(src, "MCTRADER_MCP_TIMEOUT", 600).max(1);
        Ok(Self {
            server_name,
            transport_setting: getenv_str(src, "MCTRADER_MCP_TRANSPORT", "")
                .trim()
                .to_lowercase(),
            command: getenv_str(src, "MCTRADER_MCP_COMMAND", "")
                .trim()
                .to_owned(),
            args: parse_json_list(
                "MCTRADER_MCP_ARGS",
                &getenv_str(src, "MCTRADER_MCP_ARGS", ""),
            )?,
            env: parse_json_map("MCTRADER_MCP_ENV", &getenv_str(src, "MCTRADER_MCP_ENV", ""))?,
            url: getenv_str(src, "MCTRADER_MCP_URL", "").trim().to_owned(),
            timeout_seconds: timeout_raw.max(5),
            cache_ttl_seconds: getenv_int(src, "MCTRADER_MCP_CACHE_TTL", 30).max(5),
        })
    }

    /// `resolve_mctrader_mcp_transport` (`agent.py:1764–1772`): an explicit
    /// valid transport wins; an invalid explicit value is ignored, then the
    /// command implies stdio and the url implies sse.
    #[must_use]
    pub fn transport(&self) -> &str {
        if matches!(
            self.transport_setting.as_str(),
            "stdio" | "sse" | "streamable-http"
        ) {
            return &self.transport_setting;
        }
        if !self.command.is_empty() {
            return "stdio";
        }
        if !self.url.is_empty() {
            return "sse";
        }
        ""
    }

    /// `validate_mctrader_mcp_config` (`agent.py:1793–1802`). The messages
    /// are contract text: `/health` surfaces them verbatim in `error`.
    pub fn validate(&self) -> Result<(), String> {
        let transport = self.transport();
        if transport.is_empty() {
            return Err("Set MCTRADER_MCP_COMMAND, MCTRADER_MCP_URL, or set MCTRADER_MCP_TRANSPORT explicitly.".to_owned());
        }
        if transport == "stdio" && self.command.trim().is_empty() {
            return Err("MCTRADER_MCP_COMMAND is not configured".to_owned());
        }
        if matches!(transport, "sse" | "streamable-http") && self.url.trim().is_empty() {
            return Err("MCTRADER_MCP_URL is not configured".to_owned());
        }
        Ok(())
    }

    /// The `error` half of the `/health` MCP block. Until the Stage 5 client
    /// exists there is no runtime cache error, so this is the validation
    /// message or empty — the Python cache error is a PARITY row.
    #[must_use]
    pub fn health_error(&self) -> String {
        match self.validate() {
            Ok(()) => String::new(),
            Err(message) => message,
        }
    }
}

/// `resolve_storage_dir` (`utils/env.py:10–15`): blank falls back to the
/// default; relative values resolve against the base directory; the result
/// is created before anything else boots.
fn resolve_storage_dir(src: &EnvSource, base_dir: &Path) -> Result<PathBuf, ConfigError> {
    let setting = getenv_str(src, "STORAGE_ROOT", "").trim().to_owned();
    let candidate = if setting.is_empty() {
        PathBuf::from(DEFAULT_STORAGE_ROOT)
    } else if Path::new(&setting).is_absolute() {
        PathBuf::from(&setting)
    } else {
        base_dir.join(&setting)
    };
    std::fs::create_dir_all(&candidate).map_err(|error| {
        ConfigError(format!(
            "STORAGE_ROOT cannot be created at {}: {error}",
            candidate.display()
        ))
    })?;
    Ok(candidate)
}

/// Python crashed on a bad `PORT` with an `int()` traceback during import;
/// the clone fails with a message naming the key — same fail-fast, readable.
fn parse_port(src: &EnvSource) -> Result<u16, ConfigError> {
    let raw = getenv_str(src, "APP_PORT", "5005").trim().to_owned();
    raw.parse::<u16>().map_err(|_| {
        ConfigError(format!(
            "APP_PORT must be an integer between 1 and 65535: '{raw}'"
        ))
    })
}

/// The directory the process treats as home: the executable's folder, where
/// the Stage 8 installer places the exe and its `.env`.
fn base_dir() -> Result<PathBuf, ConfigError> {
    let exe = std::env::current_exe()
        .map_err(|error| ConfigError(format!("cannot locate the running executable: {error}")))?;
    match exe.parent() {
        Some(dir) => Ok(dir.to_path_buf()),
        None => Err(ConfigError(
            "executable path has no parent directory".to_owned(),
        )),
    }
}

impl LogLevel {
    /// Python's `configure_logging` level lookup: case-insensitive level
    /// names (including the `WARN`/`FATAL` aliases and `CRITICAL`), anything
    /// else falls back to INFO.
    #[must_use]
    pub fn from_setting(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "debug" => Self::Debug,
            "warning" | "warn" => Self::Warn,
            "error" => Self::Error,
            "critical" | "fatal" => Self::Critical,
            "info" => Self::Info,
            _ => Self::Info,
        }
    }

    /// The name the Python startup line prints (`logging.getLevelName`).
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Debug => "DEBUG",
            Self::Info => "INFO",
            Self::Warn => "WARNING",
            Self::Error => "ERROR",
            Self::Critical => "CRITICAL",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn src(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_file_values(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }

    fn mcp(pairs: &[(&str, &str)]) -> McpConfig {
        match McpConfig::from_source(&src(pairs)) {
            Ok(config) => config,
            Err(error) => panic!("unexpected MCP parse failure: {error}"),
        }
    }

    #[test]
    fn transport_resolution_matrix() {
        let explicit = mcp(&[("MCTRADER_MCP_TRANSPORT", "streamable-http")]);
        assert_eq!(explicit.transport(), "streamable-http");
        // An invalid explicit value is ignored; the command still implies stdio.
        let ignored = mcp(&[
            ("MCTRADER_MCP_TRANSPORT", "carrier-pigeon"),
            ("MCTRADER_MCP_COMMAND", "x"),
        ]);
        assert_eq!(ignored.transport(), "stdio");
        assert_eq!(mcp(&[("MCTRADER_MCP_COMMAND", "x")]).transport(), "stdio");
        assert_eq!(mcp(&[("MCTRADER_MCP_URL", "http://h")]).transport(), "sse");
        assert_eq!(mcp(&[]).transport(), "");
    }

    #[test]
    fn validation_messages_are_contract_text() {
        assert_eq!(
            mcp(&[]).validate().err(),
            Some("Set MCTRADER_MCP_COMMAND, MCTRADER_MCP_URL, or set MCTRADER_MCP_TRANSPORT explicitly.".to_owned())
        );
        assert_eq!(
            mcp(&[("MCTRADER_MCP_TRANSPORT", "stdio")]).validate().err(),
            Some("MCTRADER_MCP_COMMAND is not configured".to_owned())
        );
        assert_eq!(
            mcp(&[("MCTRADER_MCP_TRANSPORT", "streamable-http")])
                .validate()
                .err(),
            Some("MCTRADER_MCP_URL is not configured".to_owned())
        );
        let good = mcp(&[
            ("MCTRADER_MCP_TRANSPORT", "streamable-http"),
            ("MCTRADER_MCP_URL", "http://h"),
        ]);
        assert_eq!(good.validate(), Ok(()));
        assert_eq!(good.health_error(), "");
    }

    #[test]
    fn mcp_defaults_and_floors() -> Result<(), ConfigError> {
        let config = mcp(&[
            ("MCTRADER_MCP_SERVER_NAME", "  "),
            ("MCTRADER_MCP_TIMEOUT", "2"),
            ("MCTRADER_MCP_CACHE_TTL", "1"),
            ("MCTRADER_MCP_ARGS", r#"["a","b"]"#),
            ("MCTRADER_MCP_ENV", r#"{"K":"V"}"#),
        ]);
        assert_eq!(config.server_name, "mctrader", "blank name falls back");
        assert_eq!(config.timeout_seconds, 5, "build-config floor is 5s");
        assert_eq!(config.cache_ttl_seconds, 5);
        assert_eq!(config.args, vec!["a", "b"]);
        assert_eq!(config.env.get("K").map(String::as_str), Some("V"));
        Ok(())
    }

    #[test]
    fn bad_json_env_values_fail_naming_the_key() {
        let error = match McpConfig::from_source(&src(&[("MCTRADER_MCP_ARGS", "not-json")])) {
            Ok(_) => panic!("bad ARGS must fail the load"),
            Err(error) => error,
        };
        assert!(error.0.contains("MCTRADER_MCP_ARGS"), "{error}");
    }

    #[test]
    fn log_level_setting_mapping() {
        assert_eq!(LogLevel::from_setting("debug"), LogLevel::Debug);
        assert_eq!(LogLevel::from_setting(" WARNING "), LogLevel::Warn);
        assert_eq!(LogLevel::from_setting("warn"), LogLevel::Warn);
        assert_eq!(LogLevel::from_setting("Critical"), LogLevel::Critical);
        assert_eq!(LogLevel::from_setting("nonsense"), LogLevel::Info);
        assert_eq!(LogLevel::Critical.label(), "CRITICAL");
        assert_eq!(LogLevel::Warn.label(), "WARNING");
    }

    #[test]
    fn full_load_reads_every_configured_key() -> Result<(), ConfigError> {
        let root = std::env::temp_dir().join(format!("shed-config-load-{}", std::process::id()));
        let root_text = root.to_string_lossy().into_owned();
        let pairs = [
            ("STORAGE_ROOT", root_text.as_str()),
            ("LOG_LEVEL", "warning"),
            ("AI_MODEL", " model:latest "),
            ("LM_ENGINE_NORMAL_MODEL", "registry:5000/m:latest"),
            ("LM_ENGINE_HOST", "http://127.0.0.1:8080/"),
            ("LMSTUDIO_MODELS_DIR", r" D:\Models "),
            ("MCTRADER_MCP_URL", "http://127.0.0.1:8100/mcp"),
            ("MCTRADER_MCP_TRANSPORT", "streamable-http"),
            ("APP_HOST", " 127.0.0.1 "),
            ("APP_PORT", "5199"),
            ("OPENAI_API_KEY", "  sk-test  "),
            ("MODEL_SELECTION_REQUIRES_PASSWORD", "yes"),
            ("TTS_PROVIDER", " EDGE "),
            ("TTS_DEFAULT_VOICE", " en-AU-NatashaNeural "),
            ("TTS_BROWSER_FALLBACK", "0"),
            ("LM_ENGINE_NUM_CTX", "65536"),
            ("LM_ENGINE_REPLY_TIMEOUT", "none"),
        ];
        let config = AppConfig::from_source(&src(&pairs), Path::new("."))?;
        assert_eq!(config.storage_root, root);
        assert!(root.is_dir(), "storage root is created at load");
        assert_eq!(config.log_level, LogLevel::Warn);
        assert_eq!(config.ai_model, "model:latest");
        assert_eq!(config.lm_engine_normal_model, "registry:5000/m");
        assert_eq!(config.lm.host, "http://127.0.0.1:8080");
        assert_eq!(
            config.lm_studio.models_dir,
            Some(std::path::PathBuf::from(r"D:\Models"))
        );
        assert!(config.mcp.validate().is_ok());
        assert_eq!(config.host, "127.0.0.1");
        assert_eq!(config.port, 5199);
        assert_eq!(config.openai_api_key, "sk-test");
        assert!(config.model_selection_requires_password);
        assert_eq!(config.tts.provider, "edge");
        assert_eq!(config.tts.default_voice, "en-AU-NatashaNeural");
        assert!(!config.tts.browser_fallback, "0 is server voices only");
        assert_eq!(config.lm.num_ctx, 65_536);
        assert_eq!(
            config.lm.reply_timeout_seconds, None,
            "`none` is the source's own no-timer word, and the page is handed no timer"
        );
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn entity_settings_are_read_with_the_sources_floors() -> Result<(), ConfigError> {
        let root = std::env::temp_dir().join(format!("shed-config-entity-{}", std::process::id()));
        let config = AppConfig::from_source(
            &src(&[
                ("STORAGE_ROOT", root.to_string_lossy().as_ref()),
                ("ENTITY_PROACTIVE_ENABLED", "yes"),
                ("ENTITY_SSE_ENABLED", "off"),
                ("ENTITY_OUTBOX_POLL_MS", "250"),
                ("ENTITY_SSE_MAX_SUBSCRIBERS", "0"),
            ]),
            Path::new("."),
        )?;
        assert!(config.entity.proactive_enabled);
        assert!(!config.entity.sse_enabled);
        assert_eq!(config.entity.outbox_poll_ms, 500);
        assert_eq!(config.entity.sse_max_subscribers, 1);
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn the_page_and_voice_settings_default_to_what_the_source_boots_with() -> Result<(), ConfigError>
    {
        // The three values `index()` renders, and the two the voice routes read, with
        // nothing configured: the picker is open to everyone, the browser may speak a
        // voice the server cannot make, and the voice list is the machine's own.
        let root = std::env::temp_dir().join(format!("shed-config-page-{}", std::process::id()));
        let config = AppConfig::from_source(
            &src(&[("STORAGE_ROOT", root.to_string_lossy().as_ref())]),
            Path::new("."),
        )?;
        assert_eq!(config.openai_api_key, "");
        assert!(!config.model_selection_requires_password);
        assert_eq!(config.tts.provider, "windows");
        assert_eq!(config.tts.default_voice, "");
        assert!(
            config.tts.browser_fallback,
            "the source reads an int that defaults to 1, and bool(1) is true"
        );
        assert!(!config.entity.proactive_enabled);
        assert!(!config.entity.say_enabled);
        assert!(!config.entity.sse_enabled);
        assert_eq!(config.entity.outbox_poll_ms, 2000);
        assert_eq!(config.entity.sse_max_subscribers, 4);
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn relative_storage_resolves_under_base_dir() -> Result<(), ConfigError> {
        let base = std::env::temp_dir().join(format!("shed-config-rel-{}", std::process::id()));
        let mut pairs: BTreeMap<String, String> = BTreeMap::new();
        pairs.insert("STORAGE_ROOT".to_owned(), "nested/deep".to_owned());
        let config = AppConfig::from_source(&EnvSource::from_file_values(pairs), &base)?;
        assert_eq!(config.storage_root, base.join("nested").join("deep"));
        assert!(config.storage_root.is_dir());
        let _ = std::fs::remove_dir_all(&base);
        Ok(())
    }

    #[test]
    fn load_from_reads_the_env_file_of_the_named_base_dir() -> Result<(), ConfigError> {
        // The dev run's lever: `--base-dir` sends the whole load — the `.env`
        // and every path resolved against the base — to the repository, whose
        // files the executable's own `target/debug` folder has none of.
        let base = std::env::temp_dir().join(format!("shed-config-base-{}", std::process::id()));
        let storage = base.join("store");
        if let Err(error) = std::fs::create_dir_all(&base) {
            panic!("cannot create {}: {error}", base.display());
        }
        // An unquoted value keeps its backslashes (python-dotenv's grammar,
        // which this parser clones), so the temp path goes in as it stands.
        let env_text = format!(
            "STORAGE_ROOT={}\nAPP_PORT=5299\n",
            storage.to_string_lossy()
        );
        if let Err(error) = std::fs::write(base.join(".env"), env_text) {
            panic!("cannot write {}: {error}", base.join(".env").display());
        }
        let config = AppConfig::load_from(&base)?;
        assert_eq!(config.base_dir, base, "the named directory is the home");
        assert_eq!(
            config.port, 5299,
            "the named base dir's .env is the one read"
        );
        assert_eq!(config.storage_root, storage);
        assert!(config.storage_root.is_dir());
        let _ = std::fs::remove_dir_all(&base);
        Ok(())
    }

    #[test]
    fn bad_port_names_the_key() {
        let root = std::env::temp_dir().join(format!("shed-config-port-{}", std::process::id()));
        let mut pairs: BTreeMap<String, String> = BTreeMap::new();
        pairs.insert(
            "STORAGE_ROOT".to_owned(),
            root.to_string_lossy().into_owned(),
        );
        pairs.insert("APP_PORT".to_owned(), "not-a-port".to_owned());
        let error = match AppConfig::from_source(
            &EnvSource::from_file_values(pairs),
            &std::env::temp_dir(),
        ) {
            Ok(_) => panic!("a bad port must fail the load"),
            Err(error) => error,
        };
        let _ = std::fs::remove_dir_all(&root);
        assert!(error.0.contains("APP_PORT"), "{error}");
    }
}
