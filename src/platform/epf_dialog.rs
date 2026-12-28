//! Observation only. No dialog actions and no forwarding of arbitrary UI text.
use super::connection::V8Connection;
use crate::domain::launch::{EpfDiagnostic, EpfWaitStatus, LaunchVia};
use std::sync::mpsc;

#[cfg(any(windows, test))]
mod journal;
#[cfg(windows)]
mod windows;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Block {
    Confirm,
    Denied,
    Invalid,
}

impl Block {
    pub fn status(self) -> EpfWaitStatus {
        match self {
            Self::Confirm => EpfWaitStatus::ConfirmationRequired,
            Self::Denied | Self::Invalid => EpfWaitStatus::Rejected,
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::Confirm => "1С запрашивает подтверждение открытия внешней обработки.",
            Self::Denied => "Нет права на интерактивное открытие внешних обработок.",
            Self::Invalid => {
                "1С не смогла подключить внешнюю обработку. Неверный формат хранилища данных."
            }
        }
    }
    pub fn diagnostic(self) -> EpfDiagnostic {
        let (source, event) = match self {
            Self::Confirm => ("windows_ui_automation", "security_warning"),
            Self::Denied => ("event_log", "_$Access$_.AccessDenied"),
            Self::Invalid => ("event_log", "_$Session$_.ExternalDataProcessorConnectError"),
        };
        EpfDiagnostic {
            source: source.into(),
            event: event.into(),
            message: self.message().into(),
        }
    }
}

pub(crate) struct Observer {
    #[cfg(windows)]
    path: String,
    #[cfg(windows)]
    journal: Option<journal::Journal>,
}

pub(crate) struct Monitor {
    result: mpsc::Receiver<Block>,
    // Dropping the sender wakes the polling thread, even on timeout/cancellation.
    _stop: mpsc::Sender<()>,
}
impl Monitor {
    pub fn poll(&self) -> Option<Block> {
        self.result.try_recv().ok()
    }
}

impl Observer {
    #[cfg(windows)]
    pub fn prepare(path: &str, via: LaunchVia, connection: &V8Connection) -> Self {
        let journal = if via == LaunchVia::Connection && connection.has_single_file_launch_target()
        {
            journal::Journal::capture(connection)
        } else {
            None
        };
        Self {
            path: path.replace('/', "\\"),
            journal,
        }
    }
    #[cfg(windows)]
    pub fn start(self, pid: u32) -> Option<Monitor> {
        let (tx, result) = mpsc::channel();
        let (_stop, stop) = mpsc::channel();
        std::thread::Builder::new()
            .name("epf-dialog".into())
            .spawn(move || {
                if let Some(reason) = windows::observe(self, pid, stop) {
                    let _ = tx.send(reason);
                }
            })
            .ok()?;
        Some(Monitor { result, _stop })
    }
    #[cfg(not(windows))]
    pub fn prepare(_: &str, _: LaunchVia, _: &V8Connection) -> Self {
        Self {}
    }
    #[cfg(not(windows))]
    pub fn start(self, _: u32) -> Option<Monitor> {
        None
    }
}

#[cfg(any(windows, test))]
fn classify(
    names: &[String],
    path: &str,
    evidence: impl FnOnce() -> Option<Block>,
) -> Option<Block> {
    let has = |text: &str| names.iter().any(|s| s.trim() == text);
    if has("Да")
        && has("Нет")
        && names.iter().any(|s| {
            s.starts_with("Предупреждение безопасности")
                && s.trim_end().ends_with("Разрешить открывать данный файл?")
                && s.lines().any(|line| {
                    line.starts_with("Открывается ")
                        && line.ends_with(&format!(" из файла \"{path}\"."))
                })
        })
    {
        return Some(Block::Confirm);
    }
    if !has("OK") {
        return None;
    }
    let starts = |text: &str| names.iter().any(|s| s.lines().next() == Some(text));
    if starts("Нарушение прав доступа!") {
        return evidence().filter(|b| *b == Block::Denied);
    }
    if starts("К сожалению, возникла непредвиденная ошибка") {
        return evidence().filter(|b| *b == Block::Invalid);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_warning_requires_the_requested_file_and_both_choices() {
        let mut names = vec!["1С:Предприятие".to_string(),
            "Предупреждение безопасности\nОткрывается \"Обработка\" из файла \"C:\\x.epf\".\nРазрешить открывать данный файл?".to_string(),
            " Да ".to_string(), "Нет".to_string()];
        let path = r"C:\x.epf";
        assert_eq!(classify(&names, path, || None), Some(Block::Confirm));
        assert_eq!(classify(&names, r"C:\y.epf", || None), None);
        let original = names[1].clone();
        for marker in [
            "Предупреждение безопасности",
            "Открывается ",
            "Разрешить открывать данный файл?",
        ] {
            names[1] = original.replace(marker, "Другой текст");
            assert_eq!(classify(&names, path, || None), None);
        }
        names[1] = original;
        names.pop();
        assert_eq!(classify(&names, path, || None), None);
    }

    #[test]
    fn generic_denial_needs_matching_evidence() {
        let names = ["1С:Предприятие", "Нарушение прав доступа!\nОписание", "OK"].map(String::from);
        assert_eq!(classify(&names, "x", || None), None);
        assert_eq!(classify(&names, "x", || Some(Block::Invalid)), None);
        assert_eq!(
            classify(&names, "x", || Some(Block::Denied)),
            Some(Block::Denied)
        );
        assert_eq!(classify(&[], "x", || Some(Block::Denied)), None);
    }
}
