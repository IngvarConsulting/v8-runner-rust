use serde::Serialize;

use crate::domain::execution::StepResult;
use crate::domain::next_step::NextStep;
use crate::domain::platforms::PlatformReleaseRefusal;
use crate::domain::sessions::InfobaseSessions;
use crate::domain::test::{
    RetainedPaths, TestErrorKind, TestOutputMode, TestReport, TestRunResult, TestTarget,
};
use crate::domain::tools_download::DownloadReason;
use crate::domain::warning::{CodedWarning, Warning};
use crate::support::error::EnvironmentLayer;

/// Род отказа. Набор закрыт: новый род приходит вместе с версией конверта, а не молча.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Capability,
    Environment,
    Workspace,
    InvalidOutput,
    Interruption,
    Validation,
    Runtime,
    Platform,
    /// Отправка в базу, ушедшую вперёд записанного поколения.
    NonFastForward,
    /// Отправка в базу, о которой у рабочей копии нет памяти.
    UntrackedBase,
}

/// Код отказа — та же причина подробнее. Набор закрыт вместе с родом.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    CapabilityUnavailable,
    /// Предмет не тот, и другим он не станет.
    Subject,
    /// Не для этой цели.
    Target,
    /// Пока не умеет.
    Soon,
    EnvironmentUnavailable,
    InfobaseNotFound,
    ConnectionFailed,
    CredentialsRejected,
    /// Пара к роду `environment`: при `tools.platform.version: sources` выпуска, который пишет
    /// формат исходников, среди установок нет.
    PlatformReleaseMissing,
    DebugServerExternalUnavailable,
    DebugServerExternalTargetUnverified,
    WorkspaceBusy,
    /// Файловую базу держит другая команда; как `workspace_busy`, можно повторить.
    InfobaseBusy,
    /// Применению нужен монопольный доступ, а базу держат чужие сеансы; кто — в `sessions`.
    InfobaseSessions,
    /// Файловую базу держит чужой Конфигуратор; его раннер не закрывает.
    InfobaseDesignerBusy,
    InvalidOutput,
    Cancelled,
    TimedOut,
    InvalidArgument,
    UnsupportedValue,
    RuntimeFailure,
    PlatformFailure,
    /// Род `platform`: второй сигнал бросил ожидание команды чужого агента, и она, возможно,
    /// ещё идёт.
    AgentCommandAbandoned,
    /// Пара к роду `non_fast_forward`: база ушла вперёд записанного поколения.
    NonFastForward,
    /// Пара к роду `untracked_base`: памяти о базе нет.
    UntrackedBase,
    /// `agent hold`: живых агентов уже `live-max`, и снять некого.
    AgentLimit,
    /// `agent hold` при `tools.designer_agent.live: false`.
    LiveAgentOff,
    /// `agent hold` в Job, из которого сторож не может выйти.
    LiveAgentJob,
    /// Правило игнорирования git прячет файл набора; род `validation`.
    SourceSetIgnoredByGit,
    /// Каталог набора и `workPath` на разных томах: выгрузка не начинается; род `validation`.
    WorkPathOnAnotherVolume,
    TargetExists,
}

impl ErrorKind {
    /// Имя рода на проводе. Нужно сторожу закрытого набора, который сверяет типы со схемой.
    #[allow(dead_code, reason = "читает сторож закрытого набора")]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Capability => "capability",
            Self::Environment => "environment",
            Self::Workspace => "workspace",
            Self::InvalidOutput => "invalid_output",
            Self::Interruption => "interruption",
            Self::Validation => "validation",
            Self::Runtime => "runtime",
            Self::Platform => "platform",
            Self::NonFastForward => "non_fast_forward",
            Self::UntrackedBase => "untracked_base",
        }
    }

    /// Весь закрытый набор — для сторожа, который сверяет его со схемой.
    #[allow(dead_code, reason = "читает сторож закрытого набора")]
    pub const ALL: &'static [Self] = &[
        Self::Capability,
        Self::Environment,
        Self::Workspace,
        Self::InvalidOutput,
        Self::Interruption,
        Self::Validation,
        Self::Runtime,
        Self::Platform,
        Self::NonFastForward,
        Self::UntrackedBase,
    ];
}

impl ErrorCode {
    /// Имя кода на проводе. Читает сторож закрытого набора: у самого конверта код едет
    /// перечислением, а не строкой.
    #[allow(dead_code, reason = "читает сторож закрытого набора")]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::Subject => "subject",
            Self::Target => "target",
            Self::Soon => "soon",
            Self::EnvironmentUnavailable => "environment_unavailable",
            Self::InfobaseNotFound => "infobase_not_found",
            Self::ConnectionFailed => "connection_failed",
            Self::CredentialsRejected => "credentials_rejected",
            Self::PlatformReleaseMissing => "platform_release_missing",
            Self::DebugServerExternalUnavailable => "debug_server_external_unavailable",
            Self::DebugServerExternalTargetUnverified => "debug_server_external_target_unverified",
            Self::WorkspaceBusy => "workspace_busy",
            Self::InfobaseBusy => "infobase_busy",
            Self::InfobaseSessions => "infobase_sessions",
            Self::InfobaseDesignerBusy => "infobase_designer_busy",
            Self::InvalidOutput => "invalid_output",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::InvalidArgument => "invalid_argument",
            Self::UnsupportedValue => "unsupported_value",
            Self::RuntimeFailure => "runtime_failure",
            Self::PlatformFailure => "platform_failure",
            Self::AgentCommandAbandoned => "agent_command_abandoned",
            Self::NonFastForward => "non_fast_forward",
            Self::UntrackedBase => "untracked_base",
            Self::AgentLimit => "agent_limit",
            Self::LiveAgentOff => "live_agent_off",
            Self::LiveAgentJob => "live_agent_job",
            Self::SourceSetIgnoredByGit => "source_set_ignored_by_git",
            Self::TargetExists => "target_exists",
            Self::WorkPathOnAnotherVolume => "work_path_on_another_volume",
        }
    }

    /// Весь закрытый набор — для сторожа, который сверяет его со схемой.
    #[allow(dead_code, reason = "читает сторож закрытого набора")]
    pub const ALL: &'static [Self] = &[
        Self::CapabilityUnavailable,
        Self::Subject,
        Self::Target,
        Self::Soon,
        Self::EnvironmentUnavailable,
        Self::InfobaseNotFound,
        Self::ConnectionFailed,
        Self::CredentialsRejected,
        Self::PlatformReleaseMissing,
        Self::DebugServerExternalUnavailable,
        Self::DebugServerExternalTargetUnverified,
        Self::WorkspaceBusy,
        Self::InfobaseBusy,
        Self::InfobaseSessions,
        Self::InfobaseDesignerBusy,
        Self::InvalidOutput,
        Self::Cancelled,
        Self::TimedOut,
        Self::InvalidArgument,
        Self::UnsupportedValue,
        Self::RuntimeFailure,
        Self::PlatformFailure,
        Self::AgentCommandAbandoned,
        Self::NonFastForward,
        Self::UntrackedBase,
        Self::AgentLimit,
        Self::LiveAgentOff,
        Self::LiveAgentJob,
        Self::SourceSetIgnoredByGit,
        Self::WorkPathOnAnotherVolume,
        Self::TargetExists,
    ];
}

/// Structured business error metadata carried by machine-readable command envelopes.
#[derive(Debug, Clone, Serialize, PartialEq, Eq, schemars::JsonSchema)]
pub struct EnvelopeError {
    pub code: ErrorCode,
    pub kind: ErrorKind,
    pub message: String,
    /// Шаг, которым вызывающий выходит из отказа. Проза остаётся человеку.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<NextStep>,
    /// Поколение конфигурации базы; заполняется отказом `non_fast_forward`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_generation: Option<String>,
    /// Поколение, записанное после прошлого обмена; заполняется тем же отказом.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_generation: Option<String>,
    /// Формат исходников и опись установок; заполняется отказом `platform_release_missing`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform_release: Option<Box<PlatformReleaseRefusal>>,
    /// Кто держит базу; заполняется отказами `infobase_sessions` и `infobase_designer_busy`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sessions: Option<Box<InfobaseSessions>>,
    /// Слой окружения, который отказал; заполняется отказом `environment_unavailable`, когда
    /// слой определён. Без поля слой не определён.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<EnvironmentLayer>,
    /// Confirmed reason for a pinned tool download failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_reason: Option<DownloadReason>,
}

impl EnvelopeError {
    pub fn new(code: ErrorCode, kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            code,
            kind,
            message: message.into(),
            next: None,
            base_generation: None,
            local_generation: None,
            platform_release: None,
            sessions: None,
            layer: None,
            download_reason: None,
        }
    }

    /// Называет шаг, которым вызывающий выходит из отказа.
    #[must_use]
    pub fn with_next(mut self, next: Option<NextStep>) -> Self {
        self.next = next;
        self
    }
}

/// Shared machine-readable command payload for CLI JSON and MCP structured content.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct Envelope<T: Serialize> {
    pub ok: bool,
    pub command: String,
    pub duration_ms: u64,
    pub data: T,
    pub warnings: Vec<String>,
    /// Предупреждения из `warnings`, у которых есть машинный код, — в том же порядке и с тем же
    /// текстом в `message`. Поля нет, когда таких предупреждений нет. Пишет его только
    /// `follow_with`; типом это не закреплено — держат тесты превью, прогона, MCP и внешней
    /// выгрузки.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warning_details: Vec<CodedWarning>,
    pub steps: Vec<StepResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<EnvelopeError>,
}

impl<T: Serialize> Envelope<T> {
    pub fn ok(command: impl Into<String>, duration_ms: u64, data: T) -> Self {
        Self {
            ok: true,
            command: command.into(),
            duration_ms,
            data,
            warnings: vec![],
            warning_details: vec![],
            steps: vec![],
            error: None,
        }
    }

    pub fn err(command: impl Into<String>, duration_ms: u64, data: T) -> Self {
        Self {
            ok: false,
            command: command.into(),
            duration_ms,
            data,
            warnings: vec![],
            warning_details: vec![],
            steps: vec![],
            error: None,
        }
    }

    pub fn with_error(mut self, error: EnvelopeError) -> Self {
        self.error = Some(error);
        self
    }

    /// Дописывает предупреждения после уже названных: текст — в `warnings`, предупреждение с
    /// кодом — ещё и в `warning_details`. Этим путём предупреждение с кодом попадает в конверт у
    /// presenter CLI, MCP и внешней выгрузки, поэтому два поля не расходятся.
    pub fn follow_with<'a>(&mut self, warnings: impl IntoIterator<Item = &'a Warning>) {
        for warning in warnings {
            self.warnings.push(warning.message().to_owned());
            if let Some(coded) = warning.coded() {
                self.warning_details.push(coded.clone());
            }
        }
    }
}

/// Shared JSON data projection for test command envelopes.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct TestEnvelopeData {
    pub ok: bool,
    pub target: TestTarget,
    pub mode: TestOutputMode,
    pub error_kind: Option<TestErrorKind>,
    pub diagnostics: Vec<String>,
    pub retained_paths: Option<RetainedPaths>,
    pub report: Option<TestReport>,
    pub execution: crate::domain::execution::ExecutionOutcome<TestReport>,
}

impl TestEnvelopeData {
    pub fn from_result(result: &TestRunResult) -> Self {
        let execution = &result.execution;
        Self {
            ok: execution.is_ok(),
            target: result.target.clone(),
            mode: result.mode.clone(),
            error_kind: execution
                .errors
                .first()
                .and_then(|error| TestErrorKind::from_code(&error.code)),
            diagnostics: execution.diagnostics.clone(),
            retained_paths: execution
                .artifacts
                .as_ref()
                .and_then(RetainedPaths::from_artifact_set),
            report: execution.payload.clone(),
            execution: execution.clone(),
        }
    }
}

pub fn test_envelope(result: &TestRunResult) -> Envelope<TestEnvelopeData> {
    Envelope {
        ok: result.execution.is_ok(),
        command: "test".to_owned(),
        duration_ms: result.duration_ms,
        warnings: result.warnings.clone(),
        warning_details: vec![],
        steps: result.steps.clone(),
        error: None,
        data: TestEnvelopeData::from_result(result),
    }
}

/// Файл, в котором лежит порождённая форма конверта.
#[allow(dead_code, reason = "читает сторож свежести артефакта")]
pub const COMMAND_ENVELOPE_SCHEMA_PATH: &str = "docs/schemas/command-envelope.schema.json";

/// Форма конверта, порождённая из типов.
///
/// Раньше файл писался руками, и закрытый состав полей держался на внимательности: набор
/// родов отказа можно было расширить в коде и не заметить, что схема о нём молчит. Теперь
/// схема порождается, а тест сверяет её с файлом — как у форм данных команд.
#[allow(dead_code, reason = "читает сторож свежести артефакта")]
pub fn generated_envelope_schema() -> serde_json::Value {
    let schema = schemars::schema_for!(Envelope<serde_json::Value>);
    let mut value = crate::command_data::generated_schema(schema, "command-envelope");
    let object = value.as_object_mut().expect("root schema object");
    object.insert(
        "$id".to_owned(),
        serde_json::Value::String(format!(
            "{}/command-envelope.schema.json",
            crate::command_data::REPOSITORY_RAW_SCHEMA_ROOT
        )),
    );
    object.insert(
        "title".to_owned(),
        serde_json::Value::String("v8-runner command envelope".to_owned()),
    );
    object.insert(
        "description".to_owned(),
        serde_json::Value::String(
            "Форма машинного ответа команды: общая часть конверта, шаги и отказ. Данные команды описывает её собственная форма из docs/schemas/command-data."
                .to_owned(),
        ),
    );
    // `data` у каждой команды своя, и пинает её свой контракт: здесь поле остаётся любым.
    if let Some(properties) = object
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        properties.insert("data".to_owned(), serde_json::Value::Bool(true));
    }
    value
}

#[cfg(test)]
mod schema_tests {
    use super::*;

    fn artifact_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(COMMAND_ENVELOPE_SCHEMA_PATH)
    }

    #[test]
    fn generated_envelope_schema_is_current() {
        let generated = crate::command_data::schema_json_pretty(&generated_envelope_schema());
        if std::env::var_os("UPDATE_ENVELOPE_SCHEMA").is_some() {
            std::fs::write(artifact_path(), &generated).expect("write envelope schema");
        }
        let actual = std::fs::read_to_string(artifact_path()).expect("envelope schema artifact");
        assert_eq!(
            actual, generated,
            "{COMMAND_ENVELOPE_SCHEMA_PATH} is stale; rerun UPDATE_ENVELOPE_SCHEMA=1 cargo test generated_envelope_schema_is_current"
        );
    }

    /// Набор слоёв окружения закрыт: схема перечисляет ровно четыре согласованных значения,
    /// литералами (`INV.WIRE.AN-ENVIRONMENT-REFUSAL-NAMES-ITS-LAYER`). Новое значение или
    /// переименование меняет контракт и валит проверку, а не уходит потребителю молча.
    #[test]
    fn the_environment_layer_set_is_closed_and_named_by_the_schema() {
        let schema = generated_envelope_schema();
        let layers = crate::support::schema::enum_values(
            schema
                .pointer("/$defs/EnvironmentLayer")
                .expect("EnvironmentLayer is defined by the schema"),
        );
        assert_eq!(
            layers,
            ["infobase_user", "agent_endpoint", "agent_start", "platform"]
        );
        use crate::support::error::EnvironmentLayer;
        for (layer, name) in [
            (EnvironmentLayer::InfobaseUser, "infobase_user"),
            (EnvironmentLayer::AgentEndpoint, "agent_endpoint"),
            (EnvironmentLayer::AgentStart, "agent_start"),
            (EnvironmentLayer::Platform, "platform"),
        ] {
            assert_eq!(serde_json::to_value(layer).unwrap(), name);
        }
    }

    /// Набор кодов предупреждений закрыт по кругу, как набор кодов отказа: каждый код,
    /// который умеет выдать раннер, назван схемой, и схема не называет кода, которого нет.
    /// Объект каждого кода закрыт: новое поле — новая версия конверта.
    #[test]
    fn every_warning_code_is_named_by_the_schema_and_by_a_producer() {
        use crate::domain::status::HolderStatus;
        let schema = generated_envelope_schema();
        let variants = schema
            .pointer("/$defs/CodedWarning/oneOf")
            .and_then(serde_json::Value::as_array)
            .expect("CodedWarning is a closed set of tagged objects");
        let named: Vec<String> = variants
            .iter()
            .map(|variant| {
                assert_eq!(
                    variant["additionalProperties"],
                    serde_json::Value::Bool(false),
                    "{variant}"
                );
                variant
                    .pointer("/properties/code/const")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_else(|| panic!("a variant names its code: {variant}"))
                    .to_owned()
            })
            .collect();

        // Каждый производитель — по примеру: код на проводе берётся из сериализации, а не из
        // таблицы, которую можно забыть поправить.
        let produced = [
            CodedWarning::InfobaseOfAnotherCopy {
                message: "push writes the infobase '/srv/ib' of another working copy".to_owned(),
                name: Some("origin".to_owned()),
                address: "file:/srv/ib".to_owned(),
                owners: vec![HolderStatus {
                    project: "/home/dev/other".into(),
                    host: Some("dev-box".to_owned()),
                    since: chrono::DateTime::parse_from_rfc3339("2026-10-01T09:00:00Z")
                        .expect("since")
                        .to_utc(),
                    this_copy: false,
                    this_machine: true,
                }],
            },
            CodedWarning::external_reference_types_may_change(),
        ];
        let produced_codes: Vec<String> = produced
            .iter()
            .map(|warning| {
                let value = serde_json::to_value(warning).expect("serialize");
                assert_eq!(value["code"], warning.code(), "{value}");
                assert_eq!(value["message"], warning.message(), "{value}");
                warning.code().to_owned()
            })
            .collect();
        assert_eq!(named, produced_codes);

        // Конверт с таким предупреждением проходит свою схему.
        let mut envelope = Envelope::ok("push", 1, serde_json::json!({}));
        envelope.follow_with(&produced.map(Warning::Coded));
        let value = serde_json::to_value(&envelope).expect("envelope");
        assert_eq!(
            value["warnings"][0], value["warning_details"][0]["message"],
            "{value}"
        );
        let validator = jsonschema::validator_for(&schema).expect("schema");
        assert!(validator.is_valid(&value), "{value}");
        // Строка соединения базу не называет: `name: null`, и поле при этом есть.
        let mut ad_hoc = value.clone();
        ad_hoc["warning_details"][0]["name"] = serde_json::Value::Null;
        assert!(validator.is_valid(&ad_hoc), "{ad_hoc}");
        let mut unnamed = value.clone();
        unnamed["warning_details"][0]
            .as_object_mut()
            .expect("detail")
            .remove("name");
        assert!(!validator.is_valid(&unnamed), "{unnamed}");
        // Без предупреждения с кодом поля нет — прежний конверт не меняется.
        let plain =
            serde_json::to_value(Envelope::ok("push", 1, serde_json::json!({}))).expect("envelope");
        assert!(plain.get("warning_details").is_none(), "{plain}");
    }

    /// Набор родов и кодов закрыт по кругу: что умеет назвать код, то перечисляет схема, и
    /// наоборот. Порождение схемы само по себе этого не держит — оно лишь повторяет типы.
    #[test]
    fn every_error_kind_and_code_is_named_by_the_schema_and_by_a_table() {
        let schema = generated_envelope_schema();
        let named = |definition: &str| -> Vec<String> {
            crate::support::schema::enum_values(
                schema
                    .pointer(&format!("/$defs/{definition}"))
                    .unwrap_or_else(|| panic!("{definition} is defined by the schema")),
            )
        };

        let kinds = named("ErrorKind");
        let codes = named("ErrorCode");
        for kind in ErrorKind::ALL {
            assert!(kinds.contains(&kind.as_str().to_owned()), "{kind:?}");
        }
        for code in ErrorCode::ALL {
            assert!(codes.contains(&code.as_str().to_owned()), "{code:?}");
        }
        assert_eq!(kinds.len(), ErrorKind::ALL.len());
        assert_eq!(codes.len(), ErrorCode::ALL.len());

        // Соответствие рода отказа паре «код, род» на проводе проверяется целиком и по
        // литералам: иначе можно поменять местами два кода, и набор останется тем же.
        use crate::support::error::{CancelledAt, CapabilityReason};
        use crate::use_cases::result::{EnvironmentReason, UseCaseErrorKind};
        let cli: Vec<(UseCaseErrorKind, &str, &str)> = vec![
            (
                UseCaseErrorKind::InfobaseNotFound,
                "infobase_not_found",
                "environment",
            ),
            (
                UseCaseErrorKind::ConnectionFailed,
                "connection_failed",
                "platform",
            ),
            (
                UseCaseErrorKind::CredentialsRejected,
                "credentials_rejected",
                "platform",
            ),
            (
                UseCaseErrorKind::Capability(CapabilityReason::Unavailable),
                "capability_unavailable",
                "capability",
            ),
            (
                UseCaseErrorKind::Capability(CapabilityReason::Subject),
                "subject",
                "capability",
            ),
            (
                UseCaseErrorKind::Capability(CapabilityReason::Target),
                "target",
                "capability",
            ),
            (
                UseCaseErrorKind::Capability(CapabilityReason::Soon),
                "soon",
                "capability",
            ),
            (
                UseCaseErrorKind::Environment(EnvironmentReason::Unavailable),
                "environment_unavailable",
                "environment",
            ),
            (
                UseCaseErrorKind::Environment(EnvironmentReason::PlatformReleaseMissing),
                "platform_release_missing",
                "environment",
            ),
            (
                UseCaseErrorKind::Environment(EnvironmentReason::DebugServerExternalUnavailable),
                "debug_server_external_unavailable",
                "environment",
            ),
            (
                UseCaseErrorKind::Environment(
                    EnvironmentReason::DebugServerExternalTargetUnverified,
                ),
                "debug_server_external_target_unverified",
                "environment",
            ),
            (
                UseCaseErrorKind::WorkspaceBusy,
                "workspace_busy",
                "workspace",
            ),
            (UseCaseErrorKind::InfobaseBusy, "infobase_busy", "workspace"),
            (
                UseCaseErrorKind::InfobaseSessions,
                "infobase_sessions",
                "workspace",
            ),
            (
                UseCaseErrorKind::InfobaseDesignerBusy,
                "infobase_designer_busy",
                "workspace",
            ),
            (
                UseCaseErrorKind::NonFastForward,
                "non_fast_forward",
                "non_fast_forward",
            ),
            (
                UseCaseErrorKind::UntrackedBase,
                "untracked_base",
                "untracked_base",
            ),
            (UseCaseErrorKind::AgentLimit, "agent_limit", "environment"),
            (
                UseCaseErrorKind::LiveAgentOff,
                "live_agent_off",
                "capability",
            ),
            (
                UseCaseErrorKind::LiveAgentJob,
                "live_agent_job",
                "environment",
            ),
            (
                UseCaseErrorKind::SourceSetIgnoredByGit,
                "source_set_ignored_by_git",
                "validation",
            ),
            (
                UseCaseErrorKind::TargetExists,
                "target_exists",
                "validation",
            ),
            (
                UseCaseErrorKind::WorkPathOnAnotherVolume,
                "work_path_on_another_volume",
                "validation",
            ),
            (
                UseCaseErrorKind::InvalidOutput,
                "invalid_output",
                "invalid_output",
            ),
            (
                UseCaseErrorKind::Cancelled(CancelledAt::Boundary),
                "cancelled",
                "interruption",
            ),
            (
                UseCaseErrorKind::Cancelled(CancelledAt::Work),
                "cancelled",
                "interruption",
            ),
            (UseCaseErrorKind::TimedOut, "timed_out", "interruption"),
            (
                UseCaseErrorKind::Validation,
                "invalid_argument",
                "validation",
            ),
            (UseCaseErrorKind::Runtime, "runtime_failure", "runtime"),
            (UseCaseErrorKind::Platform, "platform_failure", "platform"),
            (
                UseCaseErrorKind::AgentCommandAbandoned,
                "agent_command_abandoned",
                "platform",
            ),
        ];
        let mut produced_codes: Vec<&str> = Vec::new();
        let mut produced_kinds: Vec<&str> = Vec::new();
        for (kind, code_name, kind_name) in cli {
            let (code, rendered) = crate::cli::output::cli_error_contract(kind);
            assert_eq!(code.as_str(), code_name, "{kind:?}");
            assert_eq!(rendered.as_str(), kind_name, "{kind:?}");
            produced_codes.push(code_name);
            produced_kinds.push(kind_name);
        }

        // У MCP словарь свой и уже: ни одного кода возможности он не выдаёт, но едет тем
        // же конвертом и тем же набором.
        use crate::mcp::error::{McpBusinessErrorKind, McpErrorCode};
        for (code, name) in [
            (McpErrorCode::InvalidArgument, "invalid_argument"),
            (McpErrorCode::UnsupportedValue, "unsupported_value"),
            (McpErrorCode::RuntimeFailure, "runtime_failure"),
            (McpErrorCode::PlatformFailure, "platform_failure"),
            (McpErrorCode::Internal, "runtime_failure"),
            (McpErrorCode::InfobaseNotFound, "infobase_not_found"),
            (McpErrorCode::ConnectionFailed, "connection_failed"),
        ] {
            let rendered: ErrorCode = code.into();
            assert_eq!(rendered.as_str(), name, "{code:?}");
            produced_codes.push(name);
        }
        for (kind, name) in [
            (McpBusinessErrorKind::Validation, "validation"),
            (McpBusinessErrorKind::Runtime, "runtime"),
            (McpBusinessErrorKind::Platform, "platform"),
        ] {
            let rendered: ErrorKind = kind.into();
            assert_eq!(rendered.as_str(), name, "{kind:?}");
            produced_kinds.push(name);
        }

        // Что не назвала ни одна таблица — перечислено здесь как заведённое под будущего
        // производителя. Иначе набор растёт молча: порождение схемы повторяет типы и само
        // этого не ловит.
        const RESERVED_KINDS: &[&str] = &[];
        const RESERVED_CODES: &[&str] = &[];
        for kind in ErrorKind::ALL {
            let name = kind.as_str();
            assert_eq!(
                produced_kinds.contains(&name),
                !RESERVED_KINDS.contains(&name),
                "{name}: род либо называется таблицей, либо заведён под будущего производителя"
            );
        }
        for code in ErrorCode::ALL {
            let name = code.as_str();
            assert_eq!(
                produced_codes.contains(&name),
                !RESERVED_CODES.contains(&name),
                "{name}: код либо называется таблицей, либо заведён под будущего производителя"
            );
        }
    }
}
