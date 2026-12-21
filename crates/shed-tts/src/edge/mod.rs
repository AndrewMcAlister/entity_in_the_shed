//! Microsoft Edge read-aloud synthesis.

pub mod synthesis;
pub mod token;

pub use synthesis::{synthesize_edge, EdgeSynthesisError};
