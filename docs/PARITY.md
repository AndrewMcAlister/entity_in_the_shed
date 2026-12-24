# Parity

The clone reproduces the Python app's observable behaviour except where this
file says otherwise. Anything not listed here is a parity bug. Each stage
ticks its rows; Stage 9's side-by-side sweep (every route hit on both apps,
JSON diffed) must come back empty except these rows.

## Divergences

### Surfaces the clone does not carry

| Surface | Why | Evidence |
|---|---|---|
| `GET /_routes`, `GET /api/debug-voices`, `GET /api/debug-models`, `POST /api/set-model` | Flask introspection artifacts / duplicates / legacy mode-switch leftover | 0 references in `index.html` + `app-helpers.js`, counted before Stage 0 |
| `MCTRADER_BASE_URL`, `MCTRADER_API_TOKEN` | read once, used nowhere else | re-grep at Stage 5 before dropping |
| `initialize_mctrader_credentials` | body is `pass` (`agent.py:11519`) | read |
| `powershell_command` + `fetch_AI_MODEL_names` | PowerShell model discovery; `discover_lm_studio_models_from_disk` is the native path the app depends on | `agent.py:1677`/`1722` |
| `discover_lm_studio_models`'s `model_names` branch | dead code: `model_names = []` is its only assignment, so the `if model_names: break` above it can never fire | `agent.py:1543`/`1574`/`1596-1600`, read at Stage 2 |
| `last_model_index.txt` in the repo root | moved under `STORAGE_ROOT` | principle 19 |
| IMAP email tools (`agent.py:5076–5225`) + the five `EMAIL_*` keys | separate concern; keys read by the code and documented nowhere in the source | env sweep before Stage 0 |
| `USE_WAITRESS` / `WAITRESS_THREADS` / `WAITRESS_CHANNEL_TIMEOUT` as a toggle | one server: tokio + axum sized like the waitress branch (32 workers, 600 s channel timeout) | the source's own `.env.example` ships `USE_WAITRESS=0`; the SSE stream needs the waitress-sized shape regardless |
| `/api/voices`'s `?refresh=1` re-fetching live Edge/Windows voices | the voice list is the frozen `voices.json` snapshot until Stage 6 installs the live lookups, so there is nothing to re-fetch; the parameter is accepted and ignored, because the client sends it and rejecting a query the server ignores would be a new failure mode | `agent.py:8499`, `picker.rs` |
| Flask/Jinja rendering | the frozen page needs exactly 3 substitutions | `agent.py:8420–8425` |
| `/api/voices` answers the 323 voices of the frozen `voices.json` where the running app answers 333 | the live list is Edge's 323 **plus** the 10 Windows desktop voices `list_windows_voices` adds even when `TTS_PROVIDER=edge` (`agent.py:3232`); and the snapshot is a captured *response body*, so it lost the order that settles ties — within equal `(matches, score)` the live answer follows the Edge service's raw list order, which is neither alphabetical nor the snapshot's. One row also went stale: `fil-PH-BlessicaNeural` carries the Filipino male voice's friendly name and `Male` gender because Edge renamed that pair after the capture. Measured against the running app: the envelope and every field of the other 322 shared voices are byte-identical, so all three differences are the frozen catalogue and Stage 6's live fetch removes them | measured 2026-11-10, `picker.rs`, `catalog.rs` |
| `/api/chat` and `/api/entity/*` first working slice | the browser's turn and chatterbox switch returned empty 404s because their routes were not registered. The first slice answers them with one plain Citron completion, a process-local proactive preference and an empty outbox; deferred jobs, persona history, tools, recovery, durable client records, SSE and the slow loop still belong to 4f-2/4f-3/Stage 7 | `api/chat.rs`, `api/entity.rs`; spare-port probe against Citron returned a reply and a sticky switch, 2026-12-22 |

`POST /api/test-speak` **is** ported despite 0 client references: it is the
voice-audition surface `MARKUP_TESTING.md` describes and 5 Python test
references pin its behaviour. `/api/restart` is client-referenced;
`/api/keyring` and `/api/unload-models` are documented operator surfaces with
no Python tests — all three port at Stage 8 with **new** Rust tests.

### Fantasy and Film character catalogue (2026-12-24)

`characters/Fantasy_and_Film_characters.json` adds the user-requested film and
fantasy cast as a new country named **Fantasy and Film**. It is intentionally
new content rather than a copy from the Python source; its path, byte count,
and SHA-256 are recorded in `tests/assets.manifest.json`. Existing country
files are unchanged. The entries use existing English neural voices as
placeholders until custom character voice models are installed.

### Per-character speaking rates (2026-12-24)

Character entries may author an optional `rate` multiplier beside `pitch`;
missing or malformed values mean `1.0`, and authored values are bounded to
`0.5..=1.5`. The picker exposes it as `rate`, and the internal profile exposes
it as `voice_rate`. `/api/speak` resolves it from `character_id`; request-body
`rate` and `pitch` remain ignored. Spock uses `0.875` with pitch `50`, and Sherlock
Holmes uses Reginald's `en-GB-ThomasNeural` voice with `0.8` and pitch `70.2`
(10% below Reginald's attached pitch of `78`). Spock's `0.875` is his previous
`0.7` multiplied by `1.25`: a 25% increase in speaking speed, with the lower
pitch making the voice deeper. Yoda uses `0.7` with pitch `42` (30% slower),
and his speech register now requires consistent inverted syntax, including
`The ways of the Force, to learn, wish you.` Harry Potter uses pitch `99`, 10%
above his previous `90`. Basildon Bond uses Reginald's `en-GB-ThomasNeural`
voice at pitch `78`, with a persona built around supreme confidence,
spectacular incompetence, and blissful obliviousness.

The frozen browser files changed to apply the multiplier to browser speech and
browser fallback. Server-hosted reply and preface queues exclude it from their
playback profile because `/api/speak` has already applied it during synthesis;
this prevents a double slowdown. `static/app-helpers.js`,
`templates/index.html`, and `tests/test_mobile_characters.js` are recorded in
`tests/assets.manifest.json` along with the character and prompt-schema files.

### Role Play delivery mode (2026-12-24)

The page offers a fifth delivery style, `roleplay` (displayed as **Role Play**),
with `prompts/prompt_roleplay.md` and a separate `prompts/system_prompt_roleplay.md`.
The latter omits the Normal base prompt's McTrader and market instructions; the
character card and conversation history are still included so the scene can
continue. Role Play skips both MCP services by default, including when a scene
merely mentions a market. An explicit market/quote request such as “What is the
price of AAPL?”, a watchlist/ticker request, or a trading-desk action such as
“start trader now” opts back into the existing tool discovery and tool loop.
Context-only mentions (“what is McTrader”), stories, scenes, and persona
descriptions do not opt in. Normal and the other four styles retain their
original base prompt and discovery flow. Role Play uses Normal's sampling
temperature and neutral speech delivery; the display labels `Role Play` and
`role-play` are canonicalized to `roleplay` at the HTTP, prompt, and speech
boundaries.

### Degenerate reply recovery (2026-12-24)

A reply with extreme replacement-character noise or long, nearly letter-free
runs of spaced digits is treated as degenerate rather than spoken or returned to
the browser. The chat loop makes one recovery attempt with no conversation
history, a 512-token cap, Normal sampling temperature, and a plain-language
instruction. If that also fails, it returns “I'm sorry, I couldn't form a
coherent reply. Please try again.” Stored transcripts are not rewritten;
known-degenerate assistant turns are omitted only from subsequent model prompt
history. Ordinary numbers, code, and coherent prose are not filtered.

### Structural changes (same behaviour, different internals)

| Change | Reason |
|---|---|
| One `AppConfig` replaces 148 scattered env reads and their derived constants | principle 19 |
| `run_agent` (~332 lines) and `call_lm_engine` (~324 lines) decompose into plan → call → parse → recover → persist | principles 2/5 |
| The retry ladder (fallback model, temperature, tools, json-mode, reasoning-effort, max-completion-tokens) becomes one ordered `RetryStrategy` chain | principle 11 |
| The ~20 slow-loop vetoes become named guard functions with catalogue entries | principle 23 |
| `synthesize_speech` (~88 lines) splits into voice choice → provider call → audio validation → cache admission, with one delete path | principles 2/17 |
| Reply-document parsing keeps the source's Python-repr acceptance, as an explicit subset parser (`document::python_literal`) instead of the plan's strict-JSON-plus-repair step: dicts, lists, tuples, both quote styles, `None`/`True`/`False`, trailing commas allowed, trailing text refused | principles 3/18 wanted the `ast.literal_eval` call replaced, but what it accepts is observable — a turn that answers with `{'reply': '…', 'tool_calls': […]}` speaks its reply and keeps its tool calls — so the rule is ported and made visible rather than swapped for a repair that would answer differently |
| `models_cache.json` is written with LF line endings | the source opens the file in text mode, so the same cache is CRLF on Windows; the clone writes one shape on every platform, and only the clone ever reads it |
| Every JSON document the clone stores is LF, where the source's are CRLF on Windows (`atomic_write_json`, `entity_store.py:62`, opens in text mode) | same reason and same scope as the cache row above: conversation records, mind-state and client documents are read back by whichever app wrote them — decision D9 gives the clone its own `STORAGE_ROOT`, so no file crosses the two apps — and JSON ignores line endings. The `.bak` copy is a byte copy of whatever was there, so a pre-clone backup keeps its CRLF and is still read correctly. One smaller difference rides along: the temp file's random middle is a uuid4 hex where `tempfile.mkstemp` used eight characters, so a crash mid-write leaves a longer name in the directory — the file is renamed or deleted before every successful call returns, and its name is never a wire value (`json_doc.rs`) |
| A model's metadata record carries only the keys the app reads, where the source copies the payload's whole dict | principle 3/12: a typed record; no path in the source produces a key outside that set |
| A model size a payload spells as non-numeric reads as "no size" | the source let the conversion raise `ValueError` out of `discover_lm_studio_models` and take the request with it; model discovery is best-effort, and one malformed field must not lose the whole catalog |
| Conversation lock + chat slot + active-job counter + `LAST_TURN_ENDED_AT` become one `TurnGate` owner | principles 6/17 |
| Windows service name `entity_in_the_shed` and default storage root `C:\Temp\entity_in_the_shed` differ from the Python app's `entity-in-the-shed` / `C:\Temp\entity-in-the-shed` | decision D9: coexistence — two live services must not share a registration, a port, or mutable state on disk |
| A port another process already holds stops the clone at bind (`cannot bind 127.0.0.1:5056: … os error 10048`, exit 1); Werkzeug binds it a second time and says nothing | `werkzeug.serving` sets `allow_reuse_address=True`, and on Windows that lets a second listener join a live port — measured during the Stage-3 gate, when the reference app came up on 5005 while the service held it: both were live and only one was reachable, which is the failure D9 exists to prevent. The loud refusal is the behaviour the installer needs, and `--smoke` cannot collide because it binds an ephemeral port (`main.rs`) |
| Env keys: every key UPPERCASE; percentage keys end `_PERCENT` with a double-quoted value ending in `%` (e.g. `ENTITY_MARKET_MOVE_PERCENT="2.0%"`) parsed to `f64` fractions once at startup; `APP_HOST`/`APP_PORT` only (the source's `HOST`/`PORT`/`FLASK_HOST`/`FLASK_PORT` fallback chain is not read) | principle 24; the source itself violates it (`lm_engine_COMPLETION_NUM_PREDICT` @403) |
| The engine's socket timeout (`timeout=(idle, idle)`, `agent.py:1176`) becomes an idle window applied to each wait separately — the wait for a response head, then every read of the streamed body — rather than to reqwest's `timeout`, which is one budget for the whole exchange | a stream that speaks slowly for longer than one window is legitimate and must not be cut off; the source's tuple restarts on every chunk, and the total guard is the caller's deadline (`agent.py:6611`), which the production caller always sets |
| A streamed body that breaks mid-way is retried only for the failure `requests` would retry: an expired idle window. A connection that dies inside a body already begun re-raises at any attempt count | the source's retryable pair (`agent.py:1032`) is `(Timeout, ConnectionError)`, and a body frame that ended early is `ChunkedEncodingError`, which is neither — so reqwest's `Kind::Body`/`Kind::Decode` shape of that break is deliberately outside the clone's streaming classifier |
| The three stream failures are types — `LmStreamUnavailable` (nothing spoken yet, the caller may fall back), `StreamTimeout`, `StreamFailure::{Timeout, Transport}` — whose `Display` keeps the source's wording wherever a user reads it | principles 3/18: the caller decides on the *class* (`agent.py:7016`), while `str(exc)` reaches `api_error_response` verbatim; a prefix on the message would change what the log and the client see |
| An expired idle window reads `the engine sent no bytes for 150ms` | the source's words are urllib3's (`Read timed out. (read timeout=150)`), and this text reaches only a log line; naming the window is what makes it readable next to the reply budget it expired |
| The progress sink is `Fn(&str)`, so the source's `try/except` around `on_delta` (`agent.py:1143-1148`) has nothing to catch | a Rust callback cannot fail without saying so in its signature, and the sink's only job is to hand on a `&str`; a sink that could fail would catch its own error where the source caught it |
| `index.html` is substituted once and served from the state's `OnceLock`; the source runs Jinja per request | the three holes are filled from settings that cannot change while the process runs, so the bytes are identical either way, and re-rendering per request would re-read and rescan the page for every keystroke. The substitution engine copies Jinja's two text-mode habits, because they are 4531 bytes of the page: the template is read through universal newlines (the CRLF file on disk reaches the browser as LF) and one trailing newline is dropped (`keep_trailing_newline=False`) — measured, and pinned by `frontend_cache_headers.rs` (`page.rs`) |
| The `except` arms of the six Stage-3 views (`@api_json_boundary`, `agent.py:1002-1012`) have no counterpart | every helper those routes call is total — each logs and returns the empty value where the Python original raises — so the arms have no trigger in either app; the envelope (`api_error_response`, `agent.py:987`) joins the first route that can reach it, Stage 4's `chat_job_not_found` (`agent.py:9409`). `set-last-model-index` is the Stage-3 route that does use it: its `request.get_json()` raises on a missing, wrongly-typed or malformed body in both apps, and both answer the 500 envelope |
| `/api/refresh-models` discovers into a fresh `ModelCatalog` and swaps it under a `Mutex`; the source rewrites the `KNOWN_MODELS`/`MODEL_METADATA` module globals in place (`agent.py:1256`, `11595`) | the lock covers only a synchronous read or the swap, never an await, so no response can observe a half-written catalog and the routes need no lock of their own |
| The catalog warmer runs on `tokio::task::spawn_blocking`; the source starts it on a daemon thread before the banner (`agent.py:2704`) | the work is synchronous file I/O, and a warmer that blocked a request thread would make the warm-up slower than the first request it exists to speed up |
| The four no-store routes send no `ETag`/`Last-Modified` and never answer 304 | Werkzeug builds the ETag from the file's mtime as a float two runtimes cannot agree on byte-for-byte, and every response already says `no-store`, so a conformant client never revalidates; measured against the running app (`asset.rs`) |
| A query parameter repeated in one URL takes its **last** value where Flask's `.get()` takes its first | `axum::Query` deserialises over a `MultiMap`; the frozen client sends each name once, so there is no defined behaviour to match (`api/mod.rs`) |

### Stored conversation stamps (Stage 4)

| Difference | Why | Evidence |
|---|---|---|
| A time-only stamp (`"12:00:00"`) is unreadable here; Python 3.11+ reads it as today at noon | a bare time names no day, so it cannot order a transcript, and every stamp this app stores is an `isoformat()` date-plus-time | `timestamp.rs`, `an_absent_or_unreadable_stamp_is_none` |
| A short offset (`+02`, `+0230`) parses in Python and not through RFC 3339 | the app writes only the full `±HH:MM`; `DateTime::parse_from_rfc3339` refuses the short forms | `timestamp.rs` |
| A fraction longer than nine digits is refused here and accepted by Python | `isoformat()` emits at most six digits, and chrono's `%.f` caps at nine | `timestamp.rs` |
| An aware stamp against a naive cutoff answers "recent" (and no gap); Python raises `TypeError` | Rust must not panic where Python raises, and the pair is unreachable from the app: every cutoff comes from `datetime.now(timezone.utc)` and every stored stamp carries the offset that clock wrote. "Recent" is the same answer an unreadable stamp gets | `timestamp.rs`, `an_aware_stamp_against_a_naive_cutoff_is_recent_rather_than_a_crash` |
| A row that is not a JSON object fails when the record is loaded (slice 4d) rather than being skipped per loop | `unprofiled_messages` takes `&[ConversationMessage]`, so the row shape settles at parse time; the source tolerates a bad row because it reads raw JSON | `freshness.rs` |

Not a divergence, and pinned by a test: where the source does `parsed.replace(tzinfo=cutoff.tzinfo)`, the clone **attaches** the aware side's offset to the naive wall time instead of converting the instant, so the two answers agree even far from UTC (`timestamp.rs`, `a_naive_stamp_takes_the_aware_cutoffs_offset_rather_than_converting`).

### Profile facts and the compaction plan (Stage 4)

| Difference | Why | Evidence |
|---|---|---|
| A profile that reaches `normalize_user_details` as a parsed JSON value leaves it in **key** order, where the source's dict leaves it in the order the model listed its topics | `serde_json`'s object is a `BTreeMap`, so the model's own order is gone before the function is called, and that order is only ever read off a value on this path. The half the ordered `UserDetails` exists for is intact: a profile **loaded from a file** keeps that file's order, and the cap counts the same topics either way (`other` is kept apart from it in both). Turning on `preserve_order` would swap the map type of every `Value` in the workspace to save one line of a rendered prompt, so the asymmetry is recorded rather than worked around. What is visible is the order of the profile's lines, for a model that listed more than one topic | `profile.rs` module doc, `a_profile_keeps_the_documents_order_and_a_duplicate_once`, `tests/records.rs` |
| Not a divergence, recorded because it is the silent one: the two phrase limits are 200 and 512 **characters**, cut with `chars().take(n)` | Python slices by code point, so a value of 300 `é`s keeps 200 of them where a byte-indexed cut keeps 100 — a difference that lands only on a person whose name or note is not ASCII, which is why it is pinned rather than trusted | `profile.rs`, `a_limit_counts_characters_not_bytes` |

### The reply layer (Stage 4, slice 4f-1)

| Difference | Why | Evidence |
|---|---|---|
| A `{…}` candidate whose entries carry no `:` — a Python **set** — parses here as an array; `literal_eval` returns a `set` object that survives the parse and only dies at the first `json.dumps` (`TypeError: Object of type set is not JSON serializable`) | `Value` has no member that cannot serialise, and the array is the closest faithful answer: both shapes fail the "is this a dict" test, so the turn falls back to the raw text either way. It cannot be a fixture either — the capture records answers with `json.dumps`, which raises on exactly this case, so no file in `tests/fixtures` can hold it (measured against the running source) | `document.rs`, `Literal::mapping` |
| Python's `re` counts `\u{1c}`–`\u{1f}` in `\s` and Rust's does not, so a pattern that matches whitespace keeps that gap: a reply with one of those four separators between a markdown fence and its `{`, or inside a prose tool-call envelope, is read as a document here and as prose there | where the source decides with `str.isspace()` or `str.split()` the port goes through `py_whitespace_char`, which closes the gap; inside a compiled pattern it cannot. Spelling the class into the eight patterns that use `\s` is a change no fixture can verify, because every captured reply is printable text | `lib.rs`, `py_whitespace_char` |
| Python's `str.isdigit()` is narrower than the `is_numeric()` this port uses: `½` is numeric and not a digit | both call sites test the characters either side of a `.` for a decimal number, and neither is ever shown a vulgar fraction; the digit tests that matter to the app are ASCII | `lib.rs`, `py_digit` |
| The two `app.logger.warning` calls in `settle_prose_tool_calls` are `tracing::warn!` with the discarded value rendered through `py_repr`, so the log line reads as Python's `%s` of a `str`/`list` did | a warning is a log line, not a return value: it is the only output of the two discard paths, and the source's own tests assert the settled document rather than the log, so the fixture's `warnings` column is the one column `tests/document.rs` does not read | `document.rs`, `fixture_settle_prose_tool_calls` |

### The market data service password system (MDS)

The Python app has no MDS: `MDS_MCP_*`, `/api/mds/auth`, the second password
field and the second session token are additions to the clone, built by
duplicating the McTrader password system (`api_mcp_auth`, `agent.py:8871`)
under a second set of names. Divergences the duplication carries:

| Difference | Why | Evidence |
|---|---|---|
| MCP login answers only the `streamable-http` transport; `stdio` and `sse` blocks are refused with a message naming the transport | the login session is the one piece of the Stage-5 MCP client ported early, and both configured services (`MCTRADER_MCP_TRANSPORT`, `MDS_MCP_TRANSPORT`) are streamable-http; the stdio and sse clients arrive with Stage 5's `run_mctrader_mcp_session` port | `shed-mcp/src/login.rs`, `a_non_streamable_transport_is_refused_before_any_request` |
| The per-IP token cache is keyed by `CF-Connecting-IP`/`X-Forwarded-For`, then the socket peer — the same three candidates `request_client_ip` reads (`agent.py:9213-9223`) | behind the tunnel the proxy headers carry; a direct connection's peer is the `remote_addr` fallback, wired through `ConnectInfo` at serve time and absent (nothing cached) in the router's own tests | `api/auth.rs`, `client_ip`, `bins/shed-server/src/main.rs` |
| The frozen client files changed: `templates/index.html` carries two labelled password fields ("McTrader password", "Market Data password") and `static/app-helpers.js` a second token key, where D2 froze both byte-for-byte from the Python app | the feature the user asked for is a second password door in the page; the manifest was regenerated for the three touched files, so the gate still proves every other frozen byte | `tests/assets.manifest.json`, `tests/test_mobile_client.js` |

### The chat tool loop (MCP tools on the turn)

The entity's turn now offers the discovered MCP tools of both services and
executes the calls the model asks for. What the source does around that loop
is not all here yet:

| Difference | Why | Evidence |
|---|---|---|
| The loop is bounded at three tool rounds plus one final tool-less turn; the source's own cap and recovery arrive with the 4f-2 port | a turn that never ends is worse than a turn that stops and answers | `api/tools.rs`, `MAX_TOOL_ROUNDS`, `the_loop_stops_at_the_cap_and_answers_in_text` |
| A tool that needs a credential is offered to everyone; without a cached token the call runs and the service's own refusal reaches the model, where the source hides the tool until sign-in (`resolve_available_tools`, `build_protected_tool_auth_reply`) | the hiding rule is 4f-2's auth gating; the injection half of it (`call_mctrader_mcp_tool`'s token argument) is ported | `api/tools.rs`, `inject_token` |
| Tool choice is the engine's native tool calling; the source's free-text inference (`infer_mctrader_tool_call`, the screener routing) is not ported | the inference layer decides for engines that do not call tools natively; this estate's engine does | `api/tools.rs` |
| The market data door authenticates against the service's REST `/auth/login`, not an MCP `login` tool — MDS's MCP surface has none | the service's own shape | `api/auth.rs`, `rest_login` |

### The two reported faults: hands-free on load, and the hum (2026-12-23)

The frozen client files changed, for the two faults the user reported; the
manifest was regenerated for the three touched files, so the gate still proves
every other frozen byte.

| Difference | Why | Evidence |
|---|---|---|
| Hands-free restored as checked starts listening with the page; the source leaves the box checked over a silent microphone until a tap or a toggle | the setting's promise is that the mic is on, and a reload is where the source broke it: `startRecording` had no load-time caller. A denial puts the box back down, as the toggle's own handler does | `templates/index.html`, `startHandsFreeOnLoad` |
| The hum is spelled `hmm` for the voice, drawn out eight times slower than an open sound, and its clip is trimmed to the sound before the fall is placed | edge-tts reads `mmm` one letter at a time -- "m" "m" "m" -- on the voices that do not know the run; `hmm` is the one spelling every voice tested (14 sampled, plus all 12 multilingual) hums as a single sound. The engine pads a short clip with silence, which the slow playback stretched into seconds of nothing around the sound, so the clip is cut to the voiced span plus a lead and a tail | `static/app-helpers.js` (`VOCALIZATION_HUM`, `vocalizationTrimWindow`, `isHumVariant`), `templates/index.html` (`VOCALIZATION_HUM_RATE_FACTOR`, `bendVocalizationPitch`), `tests/test_mobile_speech_markers.js` |

### Speech delivery tuning (clone-only, 2026-12-23)

| Difference | Why | Evidence |
|---|---|---|
| Full-stop pauses inside clips and at clip seams are 0.12 s rather than 0.24 s (lead 0.03 s, tail 0.09 s) | the user asked to halve the previously long pauses after full stops; deriving the internal target from the shortened seam keeps both synthesis layouts consistent | `crates/shed-tts/src/speech_pauses.rs` (`CLIP_LEAD_SILENCE_SECONDS`, `CLIP_TAIL_SILENCE_SECONDS`, `FULL_STOP_PAUSE_SECONDS`) |
| The `{alluring}` tone reads at rate 0.95, pitch −47 Hz, volume 0.8, where the source's table reads 0.9 / −16 Hz / 0.85 (`agent.py:622-630`) | the user set the clone's numbers directly: a little slower, a deeper drop, softer. The drop is the user's 15%-from-normal, taken to the depth floor of 25. The frozen client's `toneSpeechSettings` mirror also diverges on pitch now (0.85× / −24, a 15% drop) so the browser path matches; its rate and volume still keep the source's numbers | `settings.rs`, `TONES`; `templates/index.html`, `toneSpeechSettings` |
| The four original style prompts each carry a new bullet: scene-setting prose is always wrapped in `[ ... ]` and read in the narrator's voice; round brackets are a spoken aside in the speaker's own voice. The source's prompts have no such rule | the narrator rule only fires on bracketed text; without the bullet, scene prose arrives as unmarked dialogue and is read in the character's voice — observed on a French character whose scene prose came through in French. The bullets that told the model to keep narration plain and that bracketed words are "not meant to be spoken" were removed, and the rule is anchored with a worked example, because those lines made the model leave scene prose unmarked. The manifest was regenerated for the touched files, so the gate still proves every other frozen byte | `prompts/prompt_normal.md`, `prompt_in_love.md`, `prompt_spooky.md`, `prompt_shakespearean.md`, `tests/assets.manifest.json` |
| Square- and brace-bracket narration is whispered — the `whisper` tone's own delivery laid on the request's: 0.85× its rate, 6 Hz down its pitch, 0.40× its volume (asked of Edge as `-60%`, about −9 dB) — and read in a UK narrator voice chosen by the character's sex — `en-GB-SoniaNeural` for a female character, `en-GB-ThomasNeural` for a male one — whenever the reply is English, and in `NARRATOR_VOICE` (`en-GB-LibbyNeural`) when the reply is in another language or the profile states no sex; round-bracket asides and plain dialogue keep the selected voice at the request's delivery; the source speaks every bracket segment at the same rate, volume and voice (`agent.py:3777-3786`) | the user's rules: scene-setting prose in `[brackets]` or `{braces}` is whispered, in a different UK voice of the character's own sex; round brackets may be a verbal aside and stay in the speaker's voice. The whisper numbers are the `whisper` row of `TONES` (`WHISPER_TONE`), so the app has one whispered delivery and retuning the tone retunes the narration. The row's volume is the user's ear rather than the source's: Edge answers the source's 0.5 (`agent.py:634`) with about −6 dB and the user heard the narration as too loud, so the whisper — the `{whisper}` tone as well as the narration — asked 0.25 (about −12 dB), which the user then heard as a little too quiet, so it asks 0.40 (`-60%`, about −9 dB) today, between the two; the rate multiplier and the pitch drop remain the source's, and the frozen client's `toneSpeechSettings` mirror keeps 0.5 for the browser fallback voice, as it keeps alluring's source rate and volume. Only an English reply is read as written by a UK voice, so any other language keeps the plain narrator. Neither the narration's rate nor its volume is clamped to the provider window (`agent.py:3756` bounds the rate a request asks for, not the delivery the clone chooses for its narration). The source's "every segment is spoken at the same rate" comment predates the rules, and its `spoken_text_from_segments` join is not carried because the segments now differ. The source's scene-drop is not carried: the clone speaks the narration | `settings.rs` `spoken_segments`, `narration_delivery`, `narrator_voice`, `WHISPER_TONE`, `NARRATION_TONE`, `NARRATOR_VOICE`; `edge/synthesis.rs` `synthesize_edge_spoken`; `api/speak.rs`; `shed-text` `bracket.rs` |
| The frozen client changed: `app-helpers.js` gains an additive `serverSpeechText` (tone tags stripped, `[ ]`/`( )` wrappers kept whole) and `index.html`'s server speech path uses it, because the emphasis pass strips every wrapper bracket before the server ever sees it — no bracket convention reaches `/api/speak` otherwise. `markupBalanced` also counts braces now, after the tone tags are taken out, and `}` joins the closing markup a sentence absorbs: a tone region still splits per sentence (`{excited}Hi. How are you?` is three fragments as before), while `{She steps closer. The lamp dims.}` is held whole so the run reaches the server as one piece of narration instead of being cut in half. `stripSpeechMarkers` and the eight browser suites are untouched | the server's segmentation is the only place the narrator voice can be chosen; the client's cleaner would eat the brackets first, and the client's splitter would cut brace scene prose at its own full stops and hand the server two halves that are each a broken bracket — the second half would then be read as dialogue. Braces are counted apart from `SENTENCE_MARKUP_PAIRS` because a tone tag is a brace pair too, and the source's splitter holds a tone region together where this file deliberately does not. The manifest was regenerated for the touched files | `static/app-helpers.js` (`serverSpeechText`, `markupBalanced`, `SENTENCE_CLOSING_MARKUP`), `templates/index.html`, `tests/assets.manifest.json` |
| The server speech path respells non-verbal sounds (`respellVocalizations`) before sending them; the browser path already did | edge-tts reads an all-consonant hum one letter at a time, so "Mmm" left as written was spelled out "m" "m" "m" instead of hummed as one sound. The respelled text is also what the variant is read from, so a sound standing alone still takes the long, drawn-out delivery | `templates/index.html` `buildSpeechSegments` serverMode; `static/app-helpers.js` `respellVocalizations` |
| The server speech path unwraps the emphasis markup a spoken run carries: `**word**`, `*word*` and the word-guarded `_word_` become their words before Edge is asked for audio, so the narrator no longer reads a stray `**` out loud as "asterisk asterisk" ahead of the scene prose | the client keeps a `[ ]` or `( )` run whole for the server to read (`serverSpeechText`), and its emphasis pass therefore never sees the markup the model writes *inside* the wrapper — `[**grabs his hips and drops — all the way down**]` reached `/api/speak` with its asterisks on and Edge read them as words. The server is the one that takes the wrapper off, so the markup inside it is the server's to take off too: one unwrapper, in `shed-text` next to the bracket reader, mirrors the two emphasis branches of the frozen client's `SPEECH_EMPHASIS_PATTERN` (and its word guard, so `total_return_pct` is untouched). The browser path's beat (`SPEECH_EMPHASIS_BEAT`) is not added: that is a tuning of the browser's own clip, and the narration is already read at the whisper tone's delivery. The frozen client and its eight suites are untouched, so no manifest entry changed | `crates/shed-text/src/emphasis.rs` (`unwrap_emphasis_markup`); `crates/shed-tts/src/settings.rs` (`speech_text`, `spoken_segments`) |
| Nested emphasis inside bracketed narration or an aside is unwrapped by the browser as well as by the server: `[**scene prose**]` keeps its outer narration wrapper for the server, but neither speech path sends the inner asterisks to the voice. The display normaliser removes the same inner markers, so the reader sees the words rather than control markup | the outer bracket and the inner emphasis are separate layers; preserving the bracket must not preserve its asterisks | `static/app-helpers.js` (`unwrapWordWrappers`, `markerWords`, `serverSpeechText`), `tests/test_mobile_client.js`, `tests/test_mobile_speech_markers.js`; the touched frozen assets were re-hashed |


### The chat turn's prompt, sampler and history (2026-12-23)

`POST /api/chat` now builds the source's combined system message, sends the
source's sampler block with every request, and carries the conversation's own
past turns into the prompt. The pieces the source keeps around that turn are not
all here yet:

| Difference | Why | Evidence |
|---|---|---|
| The system message is the source's combined one: `prompts/system_prompt.md`, the runtime context (coarse clock and tool list), the character card, the language block, the mode template and the tone list, joined with the source's `---` separators (`build_combined_system_prompt`, `agent.py:7236`) | the clone sent only the character card and the language block, so no mode template ever reached the model — every delivery style answered in the same voice, and the tone tags the voice path reads were never advertised | `api/prompt.rs` `build_combined_system_prompt`, `build_runtime_context_prompt`; `api/chat.rs` `system_prompt`; `shed-prompts` `build_mode_prompt`, `load_base_system_prompt`; `shed-tts` `tone_settings` |
| The delivery style is normalised once, against the page's own five (`normalizeDeliveryStyle`, `templates/index.html:770`): empty or unknown reads as `normal`, and that one answer picks the mode template, the sampler temperature and the `delivery_style` the reply reports | the source's loader falls back to spooky for an unknown mode while its sampler falls back to normal, and the clone's page only ever sends one of the five; one answer is the only one that cannot disagree with itself | `api/prompt.rs` `normalize_delivery_style`; `api/chat.rs`; `shed-config` `LmEngine::temperature_for` |
| The user-model and mind-state prompt blocks and the voice-mode nudge are sent empty, and the `Available tools:` section lists only the MCP tools the turn discovered (`(none this turn)` when there are none) — the source fills the first three from stages not yet ported and lists its own local-tool registry beside the MCP tools | the blocks arrive with their stages; an empty block is what the source's own "empty in the common case" comment describes, and a tool the clone cannot call is not offered | `api/prompt.rs` |
| Prompt-cache blocks (Strata) are not used: the character card and the two memory texts travel inline | the cache plan is its own stage; `conversation_history` takes the plan as `None`, the source's own no-cache path | `api/chat.rs`; `shed-conversation` `conversation_history` |
| The anti-repetition samplers are sent explicitly with every request — per-mode temperature (normal 0.1, in-love 0.1, spooky 0.65, shakespearean 0.5, roleplay sharing normal 0.1), `repeat_penalty` 1.10, `repeat_last_n` 512, `presence_penalty` 0.0, `frequency_penalty` 0.0, DRY 0.8 / 1.75 / 2 / 4096 and the stop list (`<|endoftext|>`, `<|user|>`, merged with `LM_ENGINE_STOP_TOKENS` and capped at four) — where the clone sent `temperature: 0.7` alone | the engine's own preset left every penalty off, so the model repeated its stock openers turn after turn; the source calls DRY "the primary loop-breaker" (`agent.py:542`). All of them are `.env`-overridable, because the source's own note warns that heat above roughly 0.7 buys padding rather than invention | `shed-config` `lm.rs`; `api/tools.rs` `engine_payload`; `.env.example` |
| The conversation's stored history is read before the turn and the user's words plus the reply are appended after it (`STORAGE_ROOT/Conversations/<character>/<client>.json`, `agent.py:308`, `3824`, `5006`); the rows travel between the system message and this turn's words | with no history the engine saw the same near-identical prompt every turn, and DRY's window had no earlier turn to break a loop in — the sampler alone cannot stop cross-turn repetition | `api/chat.rs` `Conversation`; `shed-conversation` `conversation_history`, `write_conversation_record_file` |
| Summarisation, the idle housekeeper and the reunion greeting's user profile are not ported yet: the transcript is append-only past its cap, `CONVERSATION_MAX_MESSAGES` bounds only what the prompt carries, and `CONVERSATION_REUNION_SECONDS` has a stored `user_details` profile to greet by only once the profile worker lands | the housekeeper is its own stage; the source's own rule is that a turn never pays for the summary of a conversation still in progress | `shed-conversation` `housekeeping.rs`; `api/chat.rs` `Conversation::persist` |
| Stored rows are stamped in UTC (`+00:00`); the source writes local time with its offset | the clone has no local clock (`chrono` is built without its `clock` feature, `shed-conversation` `housekeeping.rs:1358`); both stamps parse through the same ladder and compare by instant | `api/chat.rs` `utc_now`; `docs/PARITY.md`, "Stored conversation stamps" |

### What must **not** change

`CONTRACT.md` in full: the queue-**and**-push delivery door, the single-turn
gate, the 202 + job-polling flow, the busy reply text, the `sentences[]`
shape and re-attachment, the `text` vs `text_markup` split, the SSE registry
semantics, and the frozen client files.

## Stage status

| Stage | Scope | Parity status |
|---|---|---|
| 0 | workspace skeleton, frozen assets + manifest, gates | asset gate green; JS suites green unchanged |
| 1 | config, logging, `/health`, smoke boot | green — `/health` byte-parity against the live capture; `--smoke` exits 0 |
| 2 | models + LLM transport | green — divergences recorded above (idle-window shape, streaming retry set, LF cache file, typed metadata record); fake-engine suites green |
| 3 | prompts, characters, pages, catalogue routes, envelope/request-id middleware | green — page and assets byte-identical through the frozen-asset gate; header and payload shapes measured against the running app; Stage-3 divergences recorded above |
| 4 | conversation + chat (turns, jobs, `TurnGate`) | pending |
| 5 | tools + MCP | pending |
| 6 | TTS (Edge spike, SAPI, cache, speak routes) | pending |
| 7 | entity + mind (outbox, SSE, slow loop) | pending |
| 8 | ops (restart, unload, keyring, service `entity_in_the_shed`) | pending |
| 9 | side-by-side sweep, unknown-key warning, plan deletion | pending |
