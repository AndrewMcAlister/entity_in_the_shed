//! The MCP client, as small as the login flow allows.
//!
//! The Stage-5 client (`agent.py:1727–2103`: stdio and sse transports, tool
//! lists with caching, auth gating, redaction) arrives with its stage. What
//! lives here today is the one session both password systems need: initialise
//! a streamable-http MCP server, call its `login` tool with the password the
//! browser sent, and hand back the session token the result carries.
//!
//! The McTrader and Market Data blocks are the same shape under different
//! `MCP` names ([`shed_config::McpConfig`]), so one login function serves
//! both; the caller picks the block and the per-service token cache.

mod login;
mod token;

pub use login::mcp_login;
