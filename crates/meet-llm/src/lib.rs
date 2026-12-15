//! ИИ-провайдеры (Antigravity, Claude Code, Codex, OpenAI-compat),
//! пост-обработка встреч (итоги, анализ, название, улучшение терминов) и единый чат «Ассистент».

pub mod assistant;
pub mod consent;
pub mod provider;
pub mod tasks;

pub use assistant::{append_chat_entry, ask_assistant, ask_live_assistant, clear_chat, load_chat};
pub use consent::{ActionKind, AutonomyMode, ConsentDecision, ConsentGate};
pub use provider::{complete, detect_providers, LlmConfig, LlmError, LlmRequest, LlmResponse, ProviderInfo};
pub use tasks::{generate_analysis, generate_summary, generate_title, improve_transcript};
