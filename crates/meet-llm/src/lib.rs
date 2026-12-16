//! ИИ-провайдеры (Antigravity, Claude Code, Codex, OpenAI-compat),
//! пост-обработка встреч (итоги, анализ, название, улучшение терминов) и единый чат «Ассистент».

pub mod assistant;
pub mod consent;
pub mod provider;
pub mod tasks;

pub use assistant::{
    append_chat_entry, ask_assistant, ask_assistant_streaming, ask_live_assistant,
    ask_live_assistant_with_history, clear_chat, load_chat,
};
pub use consent::{ActionKind, AutonomyMode, ConsentDecision, ConsentGate};
pub use provider::{
    complete, complete_streaming, detect_providers, list_provider_models, LlmConfig, LlmError,
    LlmRequest, LlmResponse, ModelOption, ProviderInfo,
};
pub use tasks::{
    apply_improve_edits, generate_analysis, generate_summary, generate_title, improve_transcript,
    preview_improve_transcript, ImproveEdit,
};
