//! Расширения через агентский shell Конфигуратора: группа `config extensions`.
//!
//! Ответ `properties get` двух форм (живые ответы 8.3.27.2074 от 15.09.2026):
//! `--all-extensions` — одно сообщение `success`, в `body` которого массив записей
//! `{type: "extension-properties", body: {…}}`; `--extension=X` — сообщение
//! `extension-properties` верхнего уровня с записью в `body`. Значения — JSON-логические;
//! пустая строка в `version` и `security-profile-name` означает «не задано».
//!
//! Шлюз автономного сервера 8.3.27 отдаёт ту же запись, но с переставленными
//! значениями `active` и `version` (`"active":"", "version":true` — живой ответ
//! 15.09.2026). Перестановка узнаётся по типам значений, а не по тексту, и
//! выправляется; запись, где ни один из двух ключей не логический, — отказ.

mod gate;

use std::path::Path;

use serde_json::Value;

use crate::config::model::AppConfig;
use crate::domain::extensions::{ExtensionSettings, InstalledExtension};
use crate::platform::agent::{
    AgentError, AgentErrorType, AgentMessageType, AgentReply, WaitPolicy,
};
use crate::platform::utilities::PlatformUtilities;
use crate::support::error::AppError;
use crate::use_cases::agent_session::{
    argument, connect, critical_failure, run_command, run_critical, run_critical_typed,
    transcript_log, wait_policy, AgentHandle,
};
use crate::use_cases::context::ExecutionContext;
use crate::use_cases::interruption::Deferrals;

pub(crate) struct ExtensionAgent {
    handle: AgentHandle,
    wait: WaitPolicy,
}

impl ExtensionAgent {
    pub(crate) fn open(
        context: &ExecutionContext,
        config: &AppConfig,
        v8: Option<&Path>,
    ) -> Result<Self, AppError> {
        let wait = wait_policy(context);
        let log = if context.extension_read_dir.is_some() {
            transcript_log(config, &format!("extensions-{}", uuid::Uuid::new_v4()))?
        } else {
            transcript_log(config, "extensions")?
        };
        let mut utilities = PlatformUtilities::from_config(config);
        let handle = connect(context, config, &mut utilities, v8, log, &wait, None)?;
        Ok(Self { handle, wait })
    }

    /// `properties get --all-extensions | --extension=<name>`.
    pub(crate) fn inventory(
        &mut self,
        name: Option<&str>,
    ) -> Result<Vec<InstalledExtension>, AppError> {
        Self::inventory_on(&mut self.handle, &self.wait, name)
    }

    /// Тот же запрос в сессии, которой владеет вызывающий сценарий.
    pub(crate) fn inventory_on(
        handle: &mut AgentHandle,
        wait: &WaitPolicy,
        name: Option<&str>,
    ) -> Result<Vec<InstalledExtension>, AppError> {
        let command = match name {
            Some(name) => format!(
                "config extensions properties get --extension={}",
                argument(name)
            ),
            None => "config extensions properties get --all-extensions".to_owned(),
        };
        let reply = run_command(handle, &command, wait)?;
        parse_properties(&reply)
    }

    /// `properties set --safe-mode=no --unsafe-action-protection=no`.
    pub(crate) fn disable_safety(
        &mut self,
        action: &str,
        name: &str,
        deferrals: &mut Deferrals,
    ) -> Result<(), AppError> {
        self.set_properties(
            action,
            name,
            ExtensionSettings {
                safe_mode: Some(false),
                unsafe_action_protection: Some(false),
                ..Default::default()
            },
            deferrals,
        )
    }

    pub(crate) fn set_active(
        &mut self,
        action: &str,
        name: &str,
        active: bool,
        deferrals: &mut Deferrals,
    ) -> Result<(), AppError> {
        self.set_properties(
            action,
            name,
            ExtensionSettings {
                active: Some(active),
                ..Default::default()
            },
            deferrals,
        )
    }

    pub(crate) fn set_properties(
        &mut self,
        action: &str,
        name: &str,
        settings: ExtensionSettings,
        deferrals: &mut Deferrals,
    ) -> Result<(), AppError> {
        let mut command = format!(
            "config extensions properties set --extension={}",
            argument(name)
        );
        for (flag, value) in settings.options() {
            command.push_str(&format!(" {flag}={value}"));
        }
        self.run(action, &command, deferrals)
    }

    /// Конфигуратор перебирает формы после безопасного `LanguageNotFound` (#518).
    /// Шлюз сначала читает коды языков, поскольку отказ на создании может оставить
    /// расширение (#656, #676). Без синонима используется имя.
    pub(crate) fn create(
        &mut self,
        action: &str,
        name: &str,
        name_prefix: &str,
        synonym: Option<&str>,
        purpose: Option<&str>,
        deferrals: &mut Deferrals,
    ) -> Result<(), AppError> {
        let synonym = synonym.unwrap_or(name);
        if let Some(exchange) = self.handle.gate_exchange().cloned() {
            if [name, name_prefix, synonym, purpose.unwrap_or_default()]
                .iter()
                .any(|value| value.contains(['\r', '\n', '\0']))
            {
                return Err(AppError::Validation(
                    "SSH gate extension arguments must be a single line without NUL".to_owned(),
                ));
            }
            let form = gate::prepare_synonym(&mut self.handle, &exchange, &self.wait, synonym)?;
            let command = create_command(name, name_prefix, &form, purpose, gate::shell_argument);
            return run_critical_typed(&mut self.handle, action, &command, &self.wait, deferrals)
                .map(|_| ())
                .map_err(|error| {
                    let uncertain = matches!(
                        &error,
                        AgentError::Command { .. }
                            | AgentError::Transport { .. }
                            | AgentError::SessionClosed { .. }
                            | AgentError::TimedOut { .. }
                            | AgentError::InvalidReply { .. }
                            | AgentError::NoTerminalMessage { .. }
                            | AgentError::Question { .. }
                            | AgentError::Canceled { .. }
                    );
                    let failure = critical_failure(action, error);
                    if uncertain {
                        failure.with_context(
                            "the SSH gate may have changed the extension inventory; check with extensions list",
                        )
                    } else {
                        failure
                    }
                });
        }
        let (mut form, fallbacks) = synonym_forms(synonym);
        let tried_every_language = !fallbacks.is_empty();
        for fallback in fallbacks {
            let command = create_command(name, name_prefix, &form, purpose, argument);
            match run_critical_typed(&mut self.handle, action, &command, &self.wait, deferrals) {
                Ok(_) => return Ok(()),
                // Отмена, пришедшая за время отказа, останавливает перебор: база не тронута.
                Err(error) if is_language_refusal(&error) => {
                    self.wait
                        .refuse_if_cancelled(action)
                        .map_err(AppError::from)?;
                    form = fallback;
                }
                Err(error) => return Err(critical_failure(action, error)),
            }
        }
        let command = create_command(name, name_prefix, &form, purpose, argument);
        run_critical_typed(&mut self.handle, action, &command, &self.wait, deferrals)
            .map(|_| ())
            .map_err(|error| {
                let hint = (tried_every_language && is_language_refusal(&error))
                    .then_some(NO_SHIPPED_LANGUAGE);
                let failure = critical_failure(action, error);
                match hint {
                    Some(hint) => failure.with_context(hint),
                    None => failure,
                }
            })
    }

    pub(crate) fn close(self, context: &ExecutionContext) {
        self.handle.finish(context, &self.wait);
    }

    /// Команды, меняющие состав или свойства расширений: фаза критическая, её не
    /// бросают на полпути. Отмену, которую команда отложила, учёт сценария получает под его
    /// словом `action` — тем же, что у `ibcmd`. Чтение (`properties`, `list`) идёт мимо
    /// этого пути.
    fn run(
        &mut self,
        action: &str,
        command: &str,
        deferrals: &mut Deferrals,
    ) -> Result<(), AppError> {
        run_critical(&mut self.handle, action, command, &self.wait, deferrals).map(|_| ())
    }
}

/// Запись шлюза с переставленными `active`/`version`: логическое значение под
/// `version` и строка под `active` меняются местами. Запись агента возвращается как есть.
fn straighten_gate_record(record: &Value) -> Value {
    let swapped = matches!(
        (record.get("active"), record.get("version")),
        (Some(Value::String(_)), Some(Value::Bool(_)))
    );
    if !swapped {
        return record.clone();
    }
    let mut fixed = record.clone();
    if let Some(object) = fixed.as_object_mut() {
        let active = object.remove("version").unwrap_or(Value::Null);
        let version = object.remove("active").unwrap_or(Value::Null);
        object.insert("active".to_owned(), active);
        object.insert("version".to_owned(), version);
    }
    fixed
}

/// Отказ простому синониму, когда в конфигурации нет ни одного из языков, которыми раннер
/// заворачивает его.
const NO_SHIPPED_LANGUAGE: &str = "the configuration has neither the ru nor the en language: pass --synonym in the NStr form with a language it has, for example --synonym \"uk='...'\"";

/// Формы синонима в порядке проб: первая и запасные. Уже многоязычная строка (`ru='…'`)
/// передаётся как есть и без запасных; простая заворачивается в обе поставляемые локали, а
/// конфигурации, где какой-то из них нет, достаётся форма с одной.
fn synonym_forms(value: &str) -> (String, Vec<String>) {
    if names_a_language(value) {
        return (value.to_owned(), Vec::new());
    }
    let escaped = value.replace('\'', "''");
    (
        format!("ru='{escaped}'; en='{escaped}'"),
        vec![format!("ru='{escaped}'"), format!("en='{escaped}'")],
    )
}

/// Начинается ли строка с кода языка в форме `NStr()`. Сочетание `='` в середине простого текста
/// языка не называет.
fn names_a_language(value: &str) -> bool {
    value
        .trim_start()
        .split_once("='")
        .is_some_and(|(code, _)| {
            !code.is_empty() && code.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
}

fn create_command(
    name: &str,
    name_prefix: &str,
    synonym: &str,
    purpose: Option<&str>,
    quote: fn(&str) -> String,
) -> String {
    let mut command = format!(
        "config extensions create --extension={} --name-prefix={} --synonym={}",
        quote(name),
        quote(name_prefix),
        quote(synonym)
    );
    if let Some(purpose) = purpose {
        command.push_str(&format!(" --purpose={}", quote(purpose)));
    }
    command
}

fn is_language_refusal(error: &AgentError) -> bool {
    matches!(
        error,
        AgentError::Command {
            error_type: AgentErrorType::LanguageNotFound,
            ..
        }
    )
}

fn parse_properties(reply: &AgentReply) -> Result<Vec<InstalledExtension>, AppError> {
    let mut entries: Vec<&Value> = Vec::new();
    for message in &reply.messages {
        match (message.kind, message.body.as_ref()) {
            (AgentMessageType::ExtensionProperties, Some(body)) => entries.push(body),
            (AgentMessageType::Success, Some(Value::Array(items))) => entries.extend(items),
            (AgentMessageType::Success, Some(other)) if !other.is_null() => {
                return Err(AppError::InvalidOutput(
                    "agent extension properties reply body is not an array".to_owned(),
                ));
            }
            _ => {}
        }
    }
    entries
        .iter()
        .map(|entry| {
            let record = entry.get("body").unwrap_or(entry);
            let record = &straighten_gate_record(record);
            let text = |key: &str| -> Result<String, AppError> {
                record
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        AppError::InvalidOutput(format!(
                            "agent extension properties record lacks '{key}'"
                        ))
                    })
            };
            let flag = |key: &str| -> Result<bool, AppError> {
                match record.get(key) {
                    Some(Value::Bool(value)) => Ok(*value),
                    Some(Value::String(value)) if value == "yes" || value == "true" => Ok(true),
                    Some(Value::String(value)) if value == "no" || value == "false" => Ok(false),
                    _ => Err(AppError::InvalidOutput(format!(
                        "agent extension properties record lacks a boolean '{key}'"
                    ))),
                }
            };
            let optional = |key: &str| -> Result<Option<String>, AppError> {
                text(key).map(|value| if value.is_empty() { None } else { Some(value) })
            };
            Ok(InstalledExtension {
                name: text("name")?,
                version: optional("version")?,
                name_prefix: None,
                active: flag("active")?,
                purpose: text("purpose")?,
                safe_mode: flag("safe-mode")?,
                security_profile_name: optional("security-profile-name")?,
                unsafe_action_protection: flag("unsafe-action-protection")?,
                used_in_distributed_infobase: flag("used-in-distributed-infobase")?,
                scope: text("scope")?,
                hash_sum: text("hash-sum")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_properties, synonym_forms};

    #[test]
    fn a_plain_synonym_is_wrapped_with_fallbacks_and_an_nstr_one_is_kept() {
        assert_eq!(
            synonym_forms("Про'ба"),
            (
                "ru='Про''ба'; en='Про''ба'".to_owned(),
                vec!["ru='Про''ба'".to_owned(), "en='Про''ба'".to_owned()],
            )
        );
        assert_eq!(
            synonym_forms("uk='Проба'"),
            ("uk='Проба'".to_owned(), Vec::new())
        );
        assert_eq!(
            synonym_forms("look =' odd"),
            (
                "ru='look ='' odd'; en='look ='' odd'".to_owned(),
                vec![
                    "ru='look ='' odd'".to_owned(),
                    "en='look ='' odd'".to_owned(),
                ],
            )
        );
    }

    fn reply(json: &str) -> crate::platform::agent::AgentReply {
        crate::platform::agent::AgentReply {
            messages: serde_json::from_str(json).expect("messages"),
        }
    }

    /// `--all-extensions`: записи вложены в `body` сообщения `success`.
    #[test]
    fn a_live_shaped_list_reply_is_read_as_records() {
        let records = parse_properties(&reply(
            r#"[{"type":"success","message":"","body":[{"type":"extension-properties","body":{"name":"Зонд","version":"","active":true,"purpose":"customization","safe-mode":true,"security-profile-name":"","unsafe-action-protection":true,"used-in-distributed-infobase":false,"scope":"infobase","hash-sum":"lp1b"}}]}]"#,
        ))
        .expect("records");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "Зонд");
        assert_eq!(records[0].version, None);
        assert!(records[0].active);
        assert!(records[0].safe_mode);
        assert_eq!(records[0].hash_sum, "lp1b");
    }

    /// `--extension=X`: запись — сообщение `extension-properties` верхнего уровня.
    #[test]
    fn a_live_shaped_single_reply_is_read_as_a_record() {
        let records = parse_properties(&reply(
            r#"[{"type":"extension-properties","body":{"name":"Зонд","version":"1.0","active":false,"purpose":"customization","safe-mode":true,"security-profile-name":"","unsafe-action-protection":true,"used-in-distributed-infobase":false,"scope":"infobase","hash-sum":"lp1b"}},{"type":"success","message":"","body":[]}]"#,
        ))
        .expect("records");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].version.as_deref(), Some("1.0"));
        assert!(!records[0].active);
    }

    /// Запись шлюза: `active` и `version` переставлены — узнаётся по типам и выправляется.
    #[test]
    fn a_gate_record_with_swapped_active_and_version_is_straightened() {
        let records = parse_properties(&reply(
            r#"[{"body":[{"body":{"active":"","hash-sum":"lp1b","name":"Зонд","purpose":"customization","safe-mode":false,"scope":"infobase","security-profile-name":"","unsafe-action-protection":false,"used-in-distributed-infobase":false,"version":true},"type":"extension-properties"}],"type":"success"}]"#,
        ))
        .expect("records");
        assert_eq!(records.len(), 1);
        assert!(records[0].active);
        assert_eq!(records[0].version, None);
        assert!(!records[0].safe_mode);
    }

    #[test]
    fn a_record_without_a_flag_is_refused_not_defaulted() {
        assert!(parse_properties(&reply(
            r#"[{"type":"success","message":"","body":[{"type":"extension-properties","body":{"name":"Зонд","version":"","purpose":"customization","safe-mode":true,"security-profile-name":"","unsafe-action-protection":true,"used-in-distributed-infobase":false,"scope":"infobase","hash-sum":"x"}}]}]"#,
        ))
        .is_err());
    }
}
