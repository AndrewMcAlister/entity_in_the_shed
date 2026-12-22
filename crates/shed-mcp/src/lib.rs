//! The MCP client, as small as the login flow allows.
//!
//! The Stage-5 client (`agent.py:1727–2103`: stdio and sse transports, tool
//! lists with caching, auth gating, redaction) arrives with its stage. What
//! lives here today is the part the password doors and the chat tool loop
//! need: a streamable-http session (`session.rs`), the `login` call
//! (`login.rs`), and tool discovery and invocation (`tools.rs`).
//!
//! The McTrader and Market Data blocks are the same shape under different
//! `MCP` names ([`shed_config::McpConfig`]), so one client serves both; the
//! caller picks the block and the per-service caches.

mod login;
mod session;
mod token;
mod tools;

pub use login::mcp_login;
pub use token::{NormalizedCallResult, TOKEN_CANDIDATE_KEYS};
pub use tools::{call_tool, list_tools, McpTool, ToolCache};

/// The two checks every session-opening call makes first: the block is
/// configured (`validate_mctrader_mcp_config`, `agent.py:1793`) and speaks
/// the one transport this client implements. The message names the block's
/// own keys, so an operator is told which service to fill in.
pub fn preflight(config: &shed_config::McpConfig) -> Result<(), String> {
    config.validate()?;
    let transport = config.transport();
    if transport != "streamable-http" {
        return Err(format!(
            "MCP needs the streamable-http transport; this block is configured for '{transport}'"
        ));
    }
    Ok(())
}
