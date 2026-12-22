//! The state every route shares: one per process, behind an `Arc`.
//!
//! The Python app keeps this in module globals — `KNOWN_MODELS`,
//! `MODEL_METADATA`, the character caches, `TTS_PROVIDER` — written at import
//! time and read by whichever view needs it. Here it is one value built at
//! startup and handed to the router, which is what `agent.py:1256`'s
//! `global KNOWN_MODELS, MODEL_PATHS, MODEL_METADATA` was reaching for: the
//! discovered catalog has to outlive the function that discovered it and stay
//! visible to the routes, and an `Arc` says that out loud where a global only
//! implies it.
//!
//! The caches belong to the catalogs that own them
//! (`CharacterCatalog::index`/`files` are `agent.py:942`/`948`), not to this
//! struct, so a route never has to remember to invalidate anything.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use shed_characters::catalog::{characters_dir, CharacterCatalog};
use shed_config::AppConfig;
use shed_models::{ContextSettings, ModelCatalog};

use crate::page::PagePaths;

/// `MCTRADER_IP_TOKEN_TTL_SECONDS` (`agent.py:962`): a signed-in visitor
/// keeps their session token for a day.
pub const IP_TOKEN_TTL_SECONDS: u64 = 86400;

/// One service's per-IP session tokens (`MCTRADER_IP_TOKEN_CACHE`,
/// `agent.py:960-961`): the token a visitor authenticated with, kept so the
/// password is not asked for again within the TTL. Keyed by the resolved
/// client address, never the socket peer — behind a tunnel every visitor's
/// peer is the tunnel process. McTrader and the market data service each own
/// one of these; the two passwords are never interchangeable.
#[derive(Clone, Default)]
pub struct IpTokenCache {
    entries: Arc<Mutex<HashMap<String, (String, Instant)>>>,
}

impl IpTokenCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `get_cached_ip_token` (`agent.py:2024-2047`): the live token, or none.
    /// An expired entry is removed on the way past, as the source does.
    pub fn get(&self, client_ip: &str) -> Option<String> {
        let mut entries = self.lock();
        let entry = entries.get(client_ip)?;
        if entry.1.elapsed().as_secs() < IP_TOKEN_TTL_SECONDS {
            return Some(entry.0.clone());
        }
        entries.remove(client_ip);
        None
    }

    /// `store_ip_token` (`agent.py:2049-2070`): against the resolved address.
    pub fn store(&self, client_ip: &str, token: &str) {
        if token.is_empty() {
            return;
        }
        self.lock()
            .insert(client_ip.to_owned(), (token.to_owned(), Instant::now()));
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, (String, Instant)>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Everything a handler reads. Built once, by the binary, after the model
/// discovery and before the first request.
pub struct AppCore {
    /// The startup configuration; read-only after `AppConfig::from_source`.
    pub config: AppConfig,
    /// `KNOWN_MODELS` + `MODEL_METADATA` (`agent.py:1239`/`1241`). Behind a
    /// lock because `/api/refresh-models` (`agent.py:11595-11603`) rewrites
    /// them in place while the process runs — the one piece of the source's
    /// module state that is not fixed at boot — and every other route reads
    /// it. The lock is only ever held for a synchronous read or a swap,
    /// never across an await.
    models: Mutex<ModelCatalog>,
    /// The four context-window settings, read once instead of per call.
    pub context: ContextSettings,
    /// The country index and per-country file caches (`agent.py:942`–`948`).
    pub characters: CharacterCatalog,
    /// Per-client proactive preference. The durable client record and outbox
    /// arrive with the full entity stage; this is the route-level owner for the
    /// switch the browser writes.
    entity_preferences: Mutex<HashMap<String, bool>>,
    /// The two password doors' session tokens, one cache per MCP service.
    mcp_tokens: IpTokenCache,
    mds_tokens: IpTokenCache,
    /// The discovered tool lists, keyed by service URL (`MCTRADER_MCP_CACHE`
    /// covers both services: the key is the URL, and the two differ).
    mcp_tools: shed_mcp::ToolCache,
    /// The page and asset files the browser asks for by name.
    pub paths: PagePaths,
    /// `index.html` with its three values substituted, rendered on the first
    /// request for it and reused after that. The page is a static file whose
    /// substitutions come from settings that cannot change while the process
    /// runs, so re-rendering per request — what Jinja does — would read 189 KB
    /// from disk and rescan it for every keystroke of a conversation.
    rendered_page: OnceLock<Vec<u8>>,
}

/// The handle axum clones into each request.
pub type AppState = Arc<AppCore>;

impl AppCore {
    /// Assemble the state from the config and the catalog discovery produced.
    ///
    /// The catalog arrives rather than being discovered here: `shed-http`
    /// serves whatever the engine stage found, and a router that could swap
    /// the catalog mid-flight would be a race the Python app has and this one
    /// does not need.
    #[must_use]
    pub fn new(config: AppConfig, models: ModelCatalog) -> Self {
        let context = ContextSettings::from_config(&config);
        let paths = PagePaths::new(&config.base_dir);
        let characters = CharacterCatalog::new(characters_dir(&config.base_dir));
        Self {
            config,
            models: Mutex::new(models),
            context,
            characters,
            entity_preferences: Mutex::new(HashMap::new()),
            mcp_tokens: IpTokenCache::new(),
            mds_tokens: IpTokenCache::new(),
            mcp_tools: shed_mcp::ToolCache::new(),
            paths,
            rendered_page: OnceLock::new(),
        }
    }

    /// The discovered tool lists (`agent.py:1911`'s cache).
    #[must_use]
    pub fn mcp_tools(&self) -> &shed_mcp::ToolCache {
        &self.mcp_tools
    }

    /// The McTrader session cache (`MCTRADER_IP_TOKEN_CACHE`).
    #[must_use]
    pub fn mcp_tokens(&self) -> &IpTokenCache {
        &self.mcp_tokens
    }

    /// The market data service's session cache — a second service, a second
    /// password, a second token; the two caches never share an entry.
    #[must_use]
    pub fn mds_tokens(&self) -> &IpTokenCache {
        &self.mds_tokens
    }

    /// Read the catalog: the closure runs under the lock, so the borrow it
    /// gets is the real `&ModelCatalog` rather than a clone of it, and the
    /// lock is gone the moment the closure returns.
    pub fn with_models<T>(&self, read: impl FnOnce(&ModelCatalog) -> T) -> T {
        read(&self.lock_models())
    }

    /// Replace the catalog wholesale — `global KNOWN_MODELS` after a
    /// discovery (`agent.py:1256`), which is what a refresh does.
    pub fn replace_models(&self, next: ModelCatalog) {
        *self.lock_models() = next;
    }

    pub fn entity_preference(&self, client_id: &str) -> Option<bool> {
        self.entity_preferences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(client_id)
            .copied()
    }

    pub fn set_entity_preference(&self, client_id: &str, enabled: bool) {
        self.entity_preferences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(client_id.to_owned(), enabled);
    }

    /// The catalog's lock. Poisoning would mean a panic happened while a
    /// route held it, and `ModelCatalog` has no invariant a panic could
    /// leave broken in it — the value under the lock is still consistent,
    /// so the guard is taken anyway rather than failing the request that
    /// merely wanted to read it.
    fn lock_models(&self) -> MutexGuard<'_, ModelCatalog> {
        self.models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The rendered page when it is already in hand.
    #[must_use]
    pub fn cached_page(&self) -> Option<&[u8]> {
        self.rendered_page.get().map(Vec::as_slice)
    }

    /// Store the rendered page. The first writer wins; a later call keeps the
    /// bytes already there, which is what a cache is for.
    pub fn store_page(&self, rendered: Vec<u8>) -> &[u8] {
        self.rendered_page.get_or_init(|| rendered).as_slice()
    }

    /// `warm_character_catalog` (`agent.py:2690-2701`): populate the country
    /// index and the voice catalog off the request path, so the first picker
    /// load does not pay for the first read of every `characters/` file.
    ///
    /// The source starts this on a daemon thread before the banner
    /// (`agent.py:2704-2705`, called at `11570`); the equivalent here is
    /// `tokio::task::spawn_blocking` from the binary, because this is
    /// synchronous file I/O and the request threads should not pay for it.
    /// The source's `except` arm logs a warning; neither `country_list` nor
    /// `list_available_voices` has a failure left to take — both return the
    /// empty value and log their own cause — so the ready line is the only
    /// outcome, and the count in it is the diagnostic the `except` was
    /// protecting.
    pub fn warm_character_catalog(&self) {
        let countries = self.characters.country_list();
        let voices = shed_tts::list_available_voices(&self.config.tts.provider, "");
        tracing::info!(
            "Character catalog ready: {} countries, {} voices available",
            countries.len(),
            voices.len(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::IpTokenCache;

    #[test]
    fn a_stored_token_is_read_back_for_the_same_address() {
        let cache = IpTokenCache::new();
        assert_eq!(cache.get("198.51.100.7"), None);
        cache.store("198.51.100.7", "jwt-one");
        assert_eq!(cache.get("198.51.100.7").as_deref(), Some("jwt-one"));
        // The other address has no entry of its own.
        assert_eq!(cache.get("198.51.100.8"), None);
    }

    #[test]
    fn an_empty_token_is_never_stored() {
        let cache = IpTokenCache::new();
        cache.store("198.51.100.7", "");
        assert_eq!(cache.get("198.51.100.7"), None);
    }

    #[test]
    fn the_two_services_do_not_share_entries() {
        let mcp = IpTokenCache::new();
        let mds = IpTokenCache::new();
        mcp.store("198.51.100.7", "mctrader-jwt");
        assert_eq!(mds.get("198.51.100.7"), None);
    }
}
