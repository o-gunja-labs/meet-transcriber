//! ИИ-провайдеры (Antigravity, Claude Code, Codex, OpenAI-compat),
//! пост-обработка встреч (итоги, анализ, название, улучшение терминов) и единый чат «Ассистент».

pub mod assistant;
pub mod attachments;
pub mod consent;
pub mod participant;
pub mod provider;
pub mod slash;
pub mod tasks;

pub use assistant::{
    append_chat_entry, ask_assistant, ask_assistant_interactive, ask_assistant_streaming,
    ask_assistant_streaming_with_attachments, ask_live_assistant, ask_live_assistant_interactive,
    ask_live_assistant_streaming, ask_live_assistant_with_history, build_kb_map, clear_chat,
    load_chat,
};
pub use consent::{ActionKind, AutonomyMode, ConsentDecision, ConsentGate};
pub use participant::{
    apply_agenda_updates, build_participant_system, check_live_agenda,
    extract_streaming_say_preview, is_voice_addressing_assistant, is_voice_asking_to_see_screen,
    match_voice_button, parse_agenda_updates, parse_participant_reply, run_participant_turn,
    run_participant_turn_with_user_cb, update_live_summary, AgendaUpdate, LiveSummaryItem,
    LiveSummaryState, LiveSummaryTask, LiveTranscriptLine, ParticipantAction, ParticipantInput,
};
pub use slash::{
    discover_harness_commands, find_harness_skill, resolve_active_provider, HarnessCommand,
    HarnessCommandsPayload, HarnessMcpServer,
};
pub use provider::{
    complete, complete_interactive, complete_streaming, detect_providers, is_auth_error,
    is_proxy_disabled, list_provider_models, resolve_proxy_url, test_provider_connection,
    AssistantStreamEvent, ConsentPrompt, LlmConfig, LlmError, LlmRequest, LlmResponse, ModelOption,
    ProviderCheckResult, ProviderInfo,
};
pub use tasks::{
    apply_improve_edits, generate_analysis, generate_summary, generate_title, improve_transcript,
    load_lexicon_for_llm, preview_improve_transcript, ImproveEdit,
};
