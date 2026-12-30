const CREDENTIALS: &str = "Пользователь ИБ не идентифицирован";
const LOCK: &str = "Ошибка блокировки информационной базы для конфигурирования.";
const DESIGNER: &str = "Возможно, информационная база уже открыта Конфигуратором.";
const SESSIONS: &str = "С этой информационной базой уже работает конфигуратор:";

fn probe_lines(log: &str) -> impl Iterator<Item = &str> {
    log.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LoginFailure {
    CredentialsRejected,
    DesignerBusy,
}

pub(crate) fn contains_session_details(log: &str) -> bool {
    probe_lines(log).any(|line| line == SESSIONS)
}

/// Только полные сигнатуры текущего /Out. Пятая непустая строка исключает совпадение.
pub(crate) fn classify_login_failure(log: Option<&str>) -> Option<LoginFailure> {
    let mut lines = probe_lines(log?);
    match lines.next()? {
        CREDENTIALS if lines.next().is_none() => Some(LoginFailure::CredentialsRejected),
        LOCK if lines.next() == Some(DESIGNER) => match lines.next() {
            None => Some(LoginFailure::DesignerBusy),
            Some(SESSIONS) => {
                let row = lines.next()?;
                (lines.next().is_none() && is_designer_session_row(row))
                    .then_some(LoginFailure::DesignerBusy)
            }
            _ => None,
        },
        _ => None,
    }
}

/// В строке сеанса 8.3.27.2490 поле пользователя может отсутствовать.
fn is_designer_session_row(line: &str) -> bool {
    const FIELDS: [&str; 5] = [
        "компьютер:",
        "пользователь:",
        "сеанс:",
        "начат:",
        "приложение:",
    ];
    let row = line.to_lowercase();
    let mut values = row.split(", ").peekable();
    FIELDS.iter().all(|field| {
        if *field == "пользователь:" && values.peek().is_some_and(|v| v.starts_with("сеанс:"))
        {
            return true;
        }
        values
            .next()
            .and_then(|value| value.strip_prefix(field))
            .is_some_and(|value| !value.trim().is_empty())
    }) && values.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::{classify_login_failure, LoginFailure};

    #[test]
    fn only_complete_unambiguous_probe_signatures_are_classified() {
        let credentials = "Пользователь ИБ не идентифицирован";
        let busy = "Ошибка блокировки информационной базы для конфигурирования.\r\nВозможно, информационная база уже открыта Конфигуратором.";
        let heading = "С этой информационной базой уже работает конфигуратор:";
        let anonymous = format!(
            "{busy}\n{heading}\nкомпьютер: test, сеанс: 1, начат: test, приложение: Конфигуратор"
        );
        for (log, expected) in [
            (format!("\u{feff}{credentials}\r\n"), Some(LoginFailure::CredentialsRejected)),
            (format!("{busy}\r\n"), Some(LoginFailure::DesignerBusy)),
            (
                format!("{busy}\n{heading}\nКомпьютер: test, Пользователь: test, Сеанс: 1, Начат: test, Приложение: test"),
                Some(LoginFailure::DesignerBusy),
            ),
            (anonymous.clone(), Some(LoginFailure::DesignerBusy)),
            (anonymous.replace("сеанс: 1, ", ""), None),
            (anonymous.replace("сеанс:", "пользователь: , сеанс:"), None),
            (format!("{anonymous}\nОшибка лицензии"), None),
            (format!("{busy}\n{heading}\n"), None),
            (format!("{busy}\n{heading}\nОшибка лицензии"), None),
            (
                format!("Ошибка лицензии\n{credentials}"),
                None,
            ),
            (format!("{credentials}\n{busy}"), None),
            (
                format!("{busy}\n{heading}\n{credentials}"),
                None,
            ),
            (format!("prefix: {credentials}"), None),
        ] {
            assert_eq!(
                classify_login_failure(Some(&log)),
                expected,
                "{log}"
            );
        }
        assert_eq!(classify_login_failure(None), None);
    }
}
