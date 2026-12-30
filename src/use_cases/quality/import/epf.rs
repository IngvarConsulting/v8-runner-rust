//! Both native execution and offline import consume the same launch response.
use super::{EpfDiagnostic, EpfEvent, EpfWait, EpfWaitStatus, Outcome, Status, Value};
use serde::Deserialize;

pub(super) fn apply(envelope: &Value, ok: bool, row: &mut Outcome) {
    use EpfWaitStatus::*;
    let data = &envelope["data"];
    let wait = &data["external_epf_wait"];
    let code = wait["exit_code"]
        .as_i64()
        .and_then(|v| i32::try_from(v).ok());
    let cancelled =
        envelope["error"]["code"] == "cancelled" || data["execution"]["status"] == "cancelled";
    let status = if wait["wait_status"].is_null() {
        // Legacy responses have no wait_status. An absent exit code is not a timeout.
        if cancelled {
            Some(Cancelled)
        } else if wait["timed_out"] == true {
            Some(TimedOut)
        } else if wait["timed_out"] == false && code.is_some() {
            Some(Exited)
        } else {
            None
        }
    } else {
        wait["wait_status"]
            .as_str()
            .and_then(|_| EpfWaitStatus::deserialize(&wait["wait_status"]).ok())
    };
    row.status = Status::Failed;
    let Some(status) = status else {
        row.reason = Some("Не удалось подтвердить результат ожидания клиента 1С".into());
        return;
    };
    let mut reason = match status {
        Exited if ok && code == Some(0) && wait["timed_out"] == false => {
            row.status = Status::Completed;
            row.reason = None;
            return;
        }
        Exited => match code {
            Some(code) => format!("Запуск EPF не завершился успешно (exit {code})"),
            None => "Нет кода выхода клиента 1С".into(),
        },
        Rejected => "Платформа отказала в открытии внешней обработки".into(),
        ConfirmationRequired => "Требуется подтверждение открытия внешней обработки".into(),
        TimedOut => "Истекло время ожидания клиента 1С".into(),
        Cancelled => {
            row.status = Status::Cancelled;
            "Ожидание клиента 1С отменено".into()
        }
        WaitFailed => "Ошибка ожидания завершения клиента 1С".into(),
    };
    let diagnostic = wait["diagnostic"]["event"].as_str().and_then(|name| {
        let event = EpfEvent::deserialize(&wait["diagnostic"]["event"]).ok()?;
        if !status.allows(event) {
            return None;
        }
        reason.push_str(&format!(" ({name})"));
        Some(EpfDiagnostic { event })
    });
    row.external_epf_wait = Some(EpfWait {
        wait_status: status,
        diagnostic,
    });
    row.reason = Some(reason);
}
