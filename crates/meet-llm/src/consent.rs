//! Ворота согласия (`ConsentGate`) для живого и пост-встречного ассистента:
//! 3 понятных режима автономии (`readonly`, `confirm`, `auto`) и защита исключённых путей (`kb_exclude`).

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyMode {
    Readonly,
    Confirm,
    Auto,
    /// Сессионный режим YOLO (до конца встречи): чтение, запись, команды и MCP без карточек,
    /// кроме путей из `kb_exclude`.
    Yolo,
}

impl AutonomyMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "yolo" => Self::Yolo,
            "auto" => Self::Auto,
            "confirm" => Self::Confirm,
            _ => Self::Readonly,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    ReadLocal,
    WriteLocal,
    ExternalRead,
    ExternalWrite,
    ShellCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ConsentDecision {
    Allow,
    AskUser { reason: String },
    Deny { reason: String },
}

#[derive(Debug, Clone)]
pub struct ConsentGate {
    pub mode: AutonomyMode,
    pub exclude_paths: Vec<String>,
}

impl ConsentGate {
    pub fn new(mode: AutonomyMode, exclude_paths: Vec<String>) -> Self {
        Self {
            mode,
            exclude_paths,
        }
    }

    pub fn is_path_excluded(&self, target: &str) -> bool {
        let norm = target.replace('\\', "/").to_lowercase();
        let target_path = Path::new(&norm);
        self.exclude_paths.iter().any(|ex| {
            let ex_norm = ex.trim().replace('\\', "/").to_lowercase();
            if ex_norm.is_empty() {
                return false;
            }
            norm.contains(&ex_norm) || target_path.starts_with(&ex_norm)
        })
    }

    pub fn evaluate(&self, kind: ActionKind, target: &str) -> ConsentDecision {
        if matches!(kind, ActionKind::ReadLocal | ActionKind::WriteLocal)
            && self.is_path_excluded(target)
        {
            return ConsentDecision::Deny {
                reason: format!("Путь «{target}» в списке исключений базы знаний"),
            };
        }

        match self.mode {
            AutonomyMode::Readonly => match kind {
                ActionKind::ReadLocal | ActionKind::ExternalRead => ConsentDecision::Allow,
                ActionKind::WriteLocal | ActionKind::ExternalWrite | ActionKind::ShellCommand => {
                    ConsentDecision::Deny {
                        reason: "Ассистент работает в режиме «Только чтение»".into(),
                    }
                }
            },
            AutonomyMode::Confirm => match kind {
                ActionKind::ReadLocal | ActionKind::ExternalRead => ConsentDecision::Allow,
                ActionKind::WriteLocal => ConsentDecision::AskUser {
                    reason: format!("Запись в локальный файл «{target}»"),
                },
                ActionKind::ExternalWrite => ConsentDecision::AskUser {
                    reason: format!("Изменение во внешней системе «{target}»"),
                },
                ActionKind::ShellCommand => ConsentDecision::AskUser {
                    reason: format!("Выполнение команды «{target}»"),
                },
            },
            AutonomyMode::Auto => match kind {
                ActionKind::ReadLocal | ActionKind::ExternalRead | ActionKind::WriteLocal => {
                    ConsentDecision::Allow
                }
                // Внешние мутации и произвольные команды всё равно просят подтверждение
                ActionKind::ExternalWrite | ActionKind::ShellCommand => ConsentDecision::AskUser {
                    reason: format!("Требуется подтверждение для «{target}»"),
                },
            },
            AutonomyMode::Yolo => ConsentDecision::Allow,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_exclusions_and_three_autonomy_modes() {
        let gate_ro = ConsentGate::new(AutonomyMode::Readonly, vec!["Personal/Secrets".into()]);
        assert_eq!(
            gate_ro.evaluate(ActionKind::ReadLocal, "/Vaults/Work/meeting.md"),
            ConsentDecision::Allow
        );
        assert!(matches!(
            gate_ro.evaluate(ActionKind::ReadLocal, "/Vaults/Personal/Secrets/pass.md"),
            ConsentDecision::Deny { .. }
        ));
        assert!(matches!(
            gate_ro.evaluate(ActionKind::WriteLocal, "/Vaults/Work/note.md"),
            ConsentDecision::Deny { .. }
        ));

        let gate_confirm = ConsentGate::new(AutonomyMode::Confirm, vec![]);
        assert!(matches!(
            gate_confirm.evaluate(ActionKind::WriteLocal, "summary.md"),
            ConsentDecision::AskUser { .. }
        ));

        let gate_auto = ConsentGate::new(AutonomyMode::Auto, vec![]);
        assert_eq!(
            gate_auto.evaluate(ActionKind::WriteLocal, "summary.md"),
            ConsentDecision::Allow
        );
        assert!(matches!(
            gate_auto.evaluate(ActionKind::ExternalWrite, "Jira/SMDEV-1"),
            ConsentDecision::AskUser { .. }
        ));
    }
}
