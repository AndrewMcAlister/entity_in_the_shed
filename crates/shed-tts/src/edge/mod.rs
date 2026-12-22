//! Microsoft Edge read-aloud synthesis.

pub mod synthesis;
pub mod token;

pub use synthesis::{synthesize_edge, synthesize_edge_spoken, EdgeSynthesisError};
