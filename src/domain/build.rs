use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct BuildResult {
    /// Квитанция о выборе исполнителя; `None`, пока выбор не начинался.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<crate::domain::capability::ProviderReceipt>,

    pub ok: bool,
    /// Whether an executor got this command's work: a process was started to do it, or the
    /// request's command was handed to a running session. Starting or opening a session and
    /// its own service commands are not work. `false` whenever the executor got none — a
    /// preview, a refusal or interruption before any work, a run with nothing to do, or a
    /// process that could not be started.
    ///
    /// Always present. In a preview each step's `mode` is the mode that would be used and
    /// its message says so.
    pub provider_dispatched: bool,
    pub steps: Vec<BuildStep>,
    pub duration_ms: u64,
    /// Каким путём найдены изменения каждого разобранного набора: у git (`git`,
    /// `git+fsmonitor`) или чтением файлов (`scan`) с причиной. Нет поля — команда изменений не
    /// разбирала: полная отправка, превью без разбора, отказ до него.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub detection: std::collections::BTreeMap<String, crate::domain::git_worktree::ChangeDetection>,
    /// Исход `--sessions force`: завершённые сеансы, блокировка начала сеансов и сообщение;
    /// без `force` поля нет (`INV.CLI.APPLY-SESSIONS-GOVERNS-FOREIGN-SESSIONS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<crate::domain::sessions::SessionsOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct BuildStep {
    pub source_set: String,
    pub mode: BuildMode,
    pub ok: bool,
    /// Дошёл ли шаг до конфигурации базы данных: загруженное применено, или применено
    /// непринятое прежней загрузки. `false` — шаг ничего не применял: пропуск, который ничего
    /// не применил, превью, `push --no-apply`, отказ (`INV.CLI.APPLY-IS-A-SEPARATE-STEP`).
    pub applied: bool,
    pub message: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BuildMode {
    EdtExport,
    Full,
    Partial { file_count: usize },
    Skipped,
}

/// Evidence about infobase mutation, independent of read-only provider calls.
#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema, PartialEq, Eq)]
pub(crate) struct ScopeOutcome {
    scope_outcome: Mutation,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ScopeReason")]
    scope_reason: Option<ScopeReason>,
}

#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Mutation {
    NoWrite,
    KnownEffect,
    Unknown,
}

impl ScopeOutcome {
    pub(crate) fn no_write(reason: ScopeReason) -> Self {
        Self {
            scope_outcome: Mutation::NoWrite,
            scope_reason: Some(reason),
        }
    }
    pub(crate) fn before_write(self) -> bool {
        self.scope_outcome == Mutation::NoWrite
    }
    pub(crate) const UNKNOWN: Self = Self {
        scope_outcome: Mutation::Unknown,
        scope_reason: None,
    };
    pub(crate) const APPLIED: Self = Self {
        scope_outcome: Mutation::KnownEffect,
        scope_reason: None,
    };
}

#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScopeReason {
    ConfigChanged,
    TargetChanged,
    Owner,
    Provider,
    Mode,
    Generation,
    Warning,
    Unsupported,
    Cancelled,
    CleanSkip,
}
