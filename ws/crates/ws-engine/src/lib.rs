//! Local inference engine.
//!
//! Everything here is hand-written over `candle`'s tensors, down to the forward
//! pass in [`transformer`], which the parity tests hold to
//! `candle_transformers`' reference models.

pub mod backend;
pub mod cache;
pub mod calls;
pub mod engine;
pub mod error;
pub mod generate;
pub mod gguf;
pub mod memory;
pub mod model;
pub mod sampler;
pub mod template;
pub mod tokenizer;
pub mod transformer;

pub use backend::LocalBackend;
pub use cache::CachePlan;
pub use calls::{CallStyle, ReplyReader};
pub use engine::{EngineCmd, EngineHandle};
pub use error::{EngineError, Result};
pub use generate::{GenerateOptions, generate};
pub use gguf::{GgufInfo, inspect};
pub use memory::MemoryEstimate;
pub use model::{DEFAULT_CONTEXT_CAP, LoadOptions, LoadedInfo, LoadedModel, MAX_CONTEXT_CAP};
pub use sampler::{Sampler, SamplingParams};
pub use template::{ChatTemplate, TemplateCall, TemplateMessage};
pub use tokenizer::{EngineTokenizer, IncrementalDecoder, TokenizerSource};
