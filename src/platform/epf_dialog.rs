//! Observation only. No dialog actions and no forwarding of arbitrary UI text.
use crate::domain::launch::{EpfDiagnostic, EpfWaitStatus};
use std::sync::mpsc;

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
            Self::Denied => ("windows_ui_automation", "access_denied"),
            Self::Invalid => ("windows_ui_automation", "invalid_format"),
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
}

pub(crate) struct Monitor {
    result: mpsc::Receiver<(std::time::Instant, Block)>,
    // Dropping the sender wakes the polling thread, even on timeout/cancellation.
    _stop: mpsc::Sender<()>,
}
impl Monitor {
    pub fn poll(&self) -> Option<Block> {
        let (observed, block) = self.result.try_recv().ok()?;
        (observed.elapsed() <= std::time::Duration::from_millis(100)).then_some(block)
    }
}

impl Observer {
    pub fn prepare(_path: &str) -> Self {
        Self {
            #[cfg(windows)]
            path: _path.replace('/', "\\"),
        }
    }
    #[cfg(windows)]
    pub fn start(self, pid: u32) -> Option<Monitor> {
        let (tx, result) = mpsc::sync_channel(0);
        let (_stop, stop) = mpsc::channel();
        std::thread::Builder::new()
            .name("epf-dialog".into())
            .spawn(move || {
                while let Some(reason) = windows::observe(&self, pid, &stop) {
                    if tx.send(reason).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Monitor { result, _stop })
    }
    #[cfg(not(windows))]
    pub fn start(self, _: u32) -> Option<Monitor> {
        None
    }
}

#[cfg(any(windows, test))]
#[derive(PartialEq, Eq)]
enum Kind {
    Button,
    Text,
}

#[cfg(any(windows, test))]
struct Control {
    pid: i32,
    kind: Kind,
    name: String,
    enabled: bool,
    visible: bool,
}

#[cfg(any(windows, test))]
fn classify(nodes: &[Control], pid: i32, path: &str) -> Option<Block> {
    let active = |node: &&Control| node.pid == pid && node.enabled && node.visible;
    let has = |text: &str| {
        nodes
            .iter()
            .filter(active)
            .any(|n| n.kind == Kind::Button && n.name.trim() == text)
    };
    let messages = nodes
        .iter()
        .filter(active)
        .filter(|n| n.kind == Kind::Text)
        .map(|n| n.name.as_str());
    for s in messages {
        if has("Да")
            && has("Нет")
            && s.starts_with("Предупреждение безопасности")
            && s.trim_end().ends_with("Разрешить открывать данный файл?")
            && s.lines().any(|line| {
                line.starts_with("Открывается ")
                    && line.ends_with(&format!(" из файла \"{path}\"."))
            })
        {
            return Some(Block::Confirm);
        }
        // A file journal v2 session number is reusable and carries no OS PID.
        // Only a complete cause and path in the client's own dialog can identify a refusal.
        if has("OK") {
            let address = format!("file://{}", path.replace('\\', "/"));
            if s.lines().any(|line| {
                line.split_once(" '").is_some_and(|(reason, tail)| {
                    reason == "Неверный формат хранилища данных"
                        && tail.strip_suffix('\'') == Some(address.as_str())
                })
            }) {
                return Some(Block::Invalid);
            }
            if s.lines().next() == Some("Нарушение прав доступа!")
                && s.lines()
                    .any(|line| line == "ИнтерактивноеОткрытиеВнешнихОбработок")
                && s.lines().any(|line| line == path)
            {
                return Some(Block::Denied);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    fn node(kind: Kind, text: &str) -> Control {
        Control {
            pid: 1,
            kind,
            name: text.to_owned(),
            enabled: true,
            visible: true,
        }
    }

    #[test]
    fn security_warning_requires_the_requested_file_and_both_choices() {
        let mut nodes = [node(Kind::Text, "Предупреждение безопасности\nОткрывается \"Обработка\" из файла \"C:\\x.epf\".\nРазрешить открывать данный файл?"),
            node(Kind::Button," Да "),node(Kind::Button,"Нет")];
        let check = |nodes: &[Control]| classify(nodes, 1, r"C:\x.epf");
        assert_eq!(check(&nodes), Some(Block::Confirm));
        assert_eq!(classify(&nodes, 1, r"C:\y.epf"), None);
        let original = nodes[0].name.clone();
        for marker in [
            "Предупреждение безопасности",
            "Открывается ",
            "Разрешить открывать данный файл?",
        ] {
            nodes[0].name = original.replace(marker, "Другой текст");
            assert_eq!(check(&nodes), None);
        }
        nodes[0].name = original;
        assert_eq!(check(&nodes[..2]), None);
        for i in 0..3 {
            nodes[i].visible = false;
            assert_eq!(check(&nodes), None);
            nodes[i].visible = true;
            nodes[i].enabled = false;
            assert_eq!(check(&nodes), None);
            nodes[i].enabled = true;
            nodes[i].pid = 2;
            assert_eq!(check(&nodes), None);
            nodes[i].pid = 1;
        }
        nodes[1].kind = Kind::Text;
        assert_eq!(check(&nodes), None);
    }

    #[test]
    fn stale_observations_never_stop_a_wait() {
        let (tx, result) = mpsc::channel();
        let (_stop, _rx) = mpsc::channel();
        let monitor = Monitor { result, _stop };
        tx.send((
            std::time::Instant::now() - std::time::Duration::from_secs(1),
            Block::Confirm,
        ))
        .unwrap();
        assert_eq!(monitor.poll(), None);
    }

    #[test]
    fn generic_denial_needs_matching_evidence() {
        let mut nodes = [
            node(Kind::Text, "Нарушение прав доступа!\nОписание"),
            node(Kind::Button, "OK"),
        ];
        let check = |nodes: &[Control]| classify(nodes, 1, r"C:\x.epf");
        assert_eq!(check(&nodes), None);
        nodes[0].name =
            "Нарушение прав доступа!\nИнтерактивноеОткрытиеВнешнихОбработок\nC:\\x.epf".into();
        assert_eq!(check(&nodes), Some(Block::Denied));
        assert_eq!(classify(&nodes, 1, r"C:\y.epf"), None);
        nodes[0].name = "К сожалению, возникла непредвиденная ошибка".into();
        assert_eq!(check(&nodes), None);
        nodes[0].name = "Неверный формат хранилища данных 'file://C:/x.epf'".into();
        assert_eq!(check(&nodes), Some(Block::Invalid));
        assert_eq!(classify(&nodes, 1, r"C:\y.epf"), None);
        nodes[0].name = "Неверный формат хранилища данных другого файла 'file://C:/x.epf'".into();
        assert_eq!(check(&nodes), None);
        nodes[0].name = "Неверный формат хранилища данных 'file://C:/x.epf'".into();
        nodes[0].pid = 2;
        assert_eq!(check(&nodes), None);
        assert_eq!(check(&[]), None);
    }
}
