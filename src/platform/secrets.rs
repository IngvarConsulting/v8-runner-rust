//! Один владелец маскирования секретов в составленных аргументах.
//!
//! Секрет попадает в argv тремя способами: значением ключа командной строки, который
//! секретен целиком (`/P`, `/WSP`, `--database-password`), сегментом строки соединения
//! внутри одного аргумента (`Srvr=host;Ref=base;Pwd=secret`) и литералом, приклеенным
//! к ключу, которого раннер не знает. Правило живёт здесь, а не у каждой поверхности:
//! показ команды составляют несколько мест, и пропуск в одном означает утечку там,
//! куда не смотрели.

use std::ops::Range;
use std::path::Path;

use super::connection::{closing_quote_start, declared_parts};

pub(crate) const REPOSITORY_PASSWORD_ENV: &str = "V8_RUNNER_REPO_PASSWORD";
pub(crate) const MAINTENANCE_CODE_ENV: &str = "V8TR_MAINTENANCE_CODE";

/// Значение, которое встаёт на место секрета.
const MASKED_VALUE: &str = "***";

/// Ключи командной строки, значение которых секретно целиком. Записаны без ведущих
/// `/` и `-`; сравниваются без учёта регистра.
pub(crate) const SECRET_FLAGS: &[&str] = &[
    "p",
    "pwd",
    "ppwd",
    "wsp",
    "uc",
    "accesstoken",
    "configurationrepositoryp",
    "password",
    "database-password",
    "db-pwd",
    "cluster-pwd",
    "infobase-pwd",
    "agent-pwd",
    "permission-code",
    "target-database-password",
    "target-db-pwd",
];

/// Ключи командной строки, значение которых называет пользователя. Это не секрет:
/// превью показывает имя, чтобы план читался. Показ отказа его прячет.
pub(crate) const IDENTITY_FLAGS: &[&str] = &[
    "n",
    "wsn",
    "puser",
    "configurationrepositoryn",
    "user",
    "database-user",
    "db-user",
    "cluster-user",
    "infobase-user",
    "agent-user",
    "target-database-user",
    "target-db-user",
];

/// Секретные параметры строки соединения: пароль базы, пароли веб-сервера и прокси
/// (`IBConnectionString`, «Связи»), пароль СУБД и администратора кластера в строке
/// `CREATEINFOBASE` (`DBPwd`, `SPwd`). Набор отдельный от ключей командной строки —
/// иначе `p=` или `user=` внутри чужого значения маскировались бы зря.
const SECRET_SEGMENTS: &[&str] = &["pwd", "wsp", "wsppwd", "password", "dbpwd", "spwd"];

/// Параметры строки соединения, называющие пользователя, — и в строке `CREATEINFOBASE`
/// (`DBUID`, `SUsr`).
const IDENTITY_SEGMENTS: &[&str] = &["usr", "wsn", "wspuser", "dbuid", "susr"];

/// Что именно скрывает показ аргументов.
#[derive(Clone, Copy)]
enum Hidden {
    /// Только секреты; имя пользователя остаётся читаемым.
    Secrets,
    /// Секреты и имена пользователей.
    SecretsAndIdentities,
}

#[derive(Clone, Copy)]
enum Input {
    Argument,
    Prose,
}

/// Маскирует секреты в аргументах превью, оставляя имя пользователя читаемым.
///
/// `secrets` несёт значения, о которых известно, что они конфиденциальны: они
/// маскируются везде, где встретятся, даже приклеенными к незнакомому ключу.
pub fn mask_preview_args(args: &[String], secrets: &[&str]) -> Vec<String> {
    mask(args, Hidden::Secrets, secrets, Input::Argument)
}

/// Маскирует секреты в чужой прозе — выводе инструмента, а не в argv раннера.
///
/// Прячет и имя пользователя: проза уходит в отчёт о тесте и в журнал CI, живёт дольше
/// запуска и человеком сейчас не читается. `secrets` несёт известные значения — они
/// маскируются везде, где встретятся, в том числе приклеенными к незнакомому ключу,
/// чего одна только сверка со словарём флагов сделать не может.
pub fn mask_text(text: &str, secrets: &[&str]) -> String {
    mask(
        std::slice::from_ref(&text.to_owned()),
        Hidden::SecretsAndIdentities,
        secrets,
        Input::Prose,
    )
    .into_iter()
    .next()
    .unwrap_or_default()
}

/// Скрывает известные значения в диагностике, сохраняя остальной текст дословно.
pub fn mask_known_secrets(text: &str, secrets: &[&str]) -> String {
    render_masked(text, Vec::new(), secrets)
}

/// Составляет показ команды для отказа и журнала.
///
/// В отличие от превью прячет и имя пользователя: превью человек запросил сам и
/// смотрит сейчас, а текст отказа уходит в журнал CI и живёт дольше самого запуска.
/// Известных литералов у этого показа нет — платформенный слой не видит конфигурации,
/// поэтому секрет, приклеенный к незнакомому ключу, здесь остаётся читаемым.
pub fn render_masked_command(program: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(program.display().to_string());
    parts.extend(mask(
        args,
        Hidden::SecretsAndIdentities,
        &[],
        Input::Argument,
    ));
    parts.join(" ")
}

fn mask(args: &[String], hidden: Hidden, secrets: &[&str], input: Input) -> Vec<String> {
    let mut masked = Vec::with_capacity(args.len());
    let mut detached = false;
    let mut address = false;
    for arg in args {
        if detached {
            detached = false;
            masked.push(MASKED_VALUE.to_owned());
            continue;
        }
        if address {
            address = false;
            masked.push(render_masked(
                arg,
                userinfo_ranges(arg, false, hidden),
                secrets,
            ));
            continue;
        }
        if is_client_address_key(arg) {
            address = true;
            masked.push(render_masked(arg, Vec::new(), secrets));
            continue;
        }
        // An attached RAC option occupies one argv even if its value contains spaces.
        if matches!(input, Input::Argument) && arg.starts_with("--") {
            if let Some(start) =
                flag_value_start(arg, hidden).filter(|&start| arg[..start].ends_with('='))
            {
                masked.push(render_masked(
                    arg,
                    std::iter::once(start..arg.len()).collect(),
                    secrets,
                ));
                continue;
            }
        }
        // Connection values are opaque before flag tokenization: spaces or /P
        // inside a password must not change the detached-argument state.
        let mut ranges = connection_ranges(arg, hidden, input);
        let probe = opaque_probe(arg, &ranges);
        let mut offset = 0;
        for (word, spacing) in words(&probe) {
            if detached {
                detached = false;
                ranges.push(offset..offset + word.len());
            } else {
                match flag_value_start(word, hidden) {
                    Some(start) if start == word.len() => detached = true,
                    Some(start) => ranges.push(offset + start..offset + word.len()),
                    None if matches!(input, Input::Argument) => ranges.extend(
                        userinfo_ranges(word, true, hidden)
                            .into_iter()
                            .map(|range| offset + range.start..offset + range.end),
                    ),
                    None => {}
                }
            }
            offset += word.len() + spacing.len();
        }
        masked.push(render_masked(arg, ranges, secrets));
    }
    masked
}

/// Earlier structural values are opaque to later recognizers, but every byte
/// offset still belongs to the original input. The probe is never displayed.
fn opaque_probe(value: &str, ranges: &[Range<usize>]) -> String {
    let mut bytes = value.as_bytes().to_vec();
    for range in ranges {
        debug_assert!(value.is_char_boundary(range.start) && value.is_char_boundary(range.end));
        bytes[range.clone()].fill(b'*');
    }
    String::from_utf8(bytes).expect("complete UTF-8 ranges replaced with ASCII")
}

/// Слова аргумента вместе с пробелами, которые шли за каждым: показ должен вернуть
/// строку такой же, какой она была, кроме самих секретов.
fn words(arg: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let mut cursor = 0;
    while cursor < arg.len() {
        let rest = &arg[cursor..];
        let word_len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let spacing_len = rest[word_len..]
            .find(|ch: char| !ch.is_whitespace())
            .unwrap_or(rest.len() - word_len);
        found.push((&rest[..word_len], &rest[word_len..word_len + spacing_len]));
        cursor += word_len + spacing_len;
    }
    if found.is_empty() {
        found.push((arg, ""));
    }
    found
}

/// Смещение, с которого начинается значение скрываемого ключа командной строки, или
/// `arg.len()`, когда значение приедет отдельным токеном.
fn flag_value_start(arg: &str, hidden: Hidden) -> Option<usize> {
    let head_len = arg.len() - arg.trim_start_matches(['/', '-']).len();
    if head_len == 0 {
        return None;
    }
    let rest = &arg[head_len..];
    let key_len = matching_flag_len(rest, hidden)?;
    let tail = &rest[key_len..];
    if tail.is_empty() {
        return Some(arg.len());
    }
    // Приклеенный `/Psecret` неотличим от постороннего ключа вроде `/Proxy`, поэтому
    // значением считается только то, что отделено явным разделителем; приклеенную
    // форму закрывает правило литералов, когда значение секрета известно.
    let separator = tail.chars().next()?;
    if matches!(separator, ' ' | '=' | ':' | '"') {
        return Some(head_len + key_len + separator.len_utf8());
    }
    None
}

/// Длина ключа, которым начинается `rest`, если это ключ скрываемого вида.
fn matching_flag_len(rest: &str, hidden: Hidden) -> Option<usize> {
    flags(hidden)
        .filter(|key| {
            // `get`, а не срез: ключ считается в байтах, а аргумент бывает
            // многобайтным — `/Пароль` не должен ронять показ команды. Регистр
            // гасится по ASCII, чтобы длина ключа не разъехалась с длиной значения.
            rest.get(..key.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(key))
        })
        // Длиннейший ключ побеждает: иначе `/password=x` разобрался бы как ключ `p`
        // с разделителем `a`, не нашёл бы разделителя и напечатал пароль.
        .map(str::len)
        .max()
}

fn flags(hidden: Hidden) -> impl Iterator<Item = &'static str> {
    let identities = match hidden {
        Hidden::Secrets => [].as_slice(),
        Hidden::SecretsAndIdentities => IDENTITY_FLAGS,
    };
    SECRET_FLAGS.iter().chain(identities.iter()).copied()
}

fn segment_keys(hidden: Hidden) -> impl Iterator<Item = &'static str> {
    let identities = match hidden {
        Hidden::Secrets => [].as_slice(),
        Hidden::SecretsAndIdentities => IDENTITY_SEGMENTS,
    };
    SECRET_SEGMENTS.iter().chain(identities.iter()).copied()
}

fn is_hidden_segment_key(key: &str, hidden: Hidden) -> bool {
    segment_keys(hidden).any(|known| key.eq_ignore_ascii_case(known))
}

/// Маскирует значения скрываемых параметров строки соединения внутри одного аргумента.
fn segment_ranges(arg: &str, hidden: Hidden) -> Vec<Range<usize>> {
    let (found, balanced) = segments(arg);
    let mut ranges = Vec::new();
    let mut offset = 0;
    for segment in found {
        if let Some(separator) = segment.find('=') {
            if is_hidden_segment_key(segment[..separator].trim(), hidden) {
                let start = offset + separator + 1;
                let end = if balanced {
                    let value = arg[start..].trim_start();
                    let segment_end = offset + segment.len();
                    if value.starts_with('\'') {
                        // The fallback split for prose may stop inside a literal.
                        let value_start = arg.len() - value.len();
                        segment_end.max(value_start + quoted_value_len(value, "'"))
                    } else {
                        segment_end
                    }
                } else {
                    arg.len()
                };
                ranges.push(start..end);
                if !balanced {
                    break;
                }
            }
        }
        offset += segment.len() + 1;
    }
    ranges
}

/// Разбивает аргумент по `;`, не считая разделителем точку с запятой внутри кавычек:
/// платформа разрешает `Pwd="sec;ret"`, и половина такого пароля — всё ещё утечка.
///
/// Незакрытая кавычка ломает правило в опасную сторону — весь хвост становится одним
/// значением, — поэтому такой аргумент разбирается так, будто кавычек в нём нет, и
/// вызывающий узнаёт об этом вторым значением.
fn segments(value: &str) -> (Vec<&str>, bool) {
    if let Some(parts) = declared_parts(value) {
        return (parts, true);
    }
    // Arbitrary process output and malformed arguments still need masking.
    let quoted = split(value, true);
    if quoted
        .iter()
        .any(|segment| segment.matches('"').count() % 2 == 1)
    {
        return (split(value, false), false);
    }
    (quoted, true)
}

fn split(value: &str, honour_quotes: bool) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    for (index, ch) in value.char_indices() {
        match ch {
            '"' if honour_quotes => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                found.push(&value[start..index]);
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    found.push(&value[start..]);
    found
}

/// Показывает строку соединения одним значением, а не аргументом командной строки:
/// слов и ключей в ней нет, поэтому пробел значения не делит. Прячет и пароль, и имя
/// пользователя — отчёт об адресе базы человеку нужен для узнавания базы, а не учётной
/// записи. Пароль в адресе со схемой (`ws=http://alice:pass@host`) тоже скрыт.
pub fn mask_connection_string(value: &str) -> String {
    mask_connection_value(value, Hidden::SecretsAndIdentities)
}

/// Единственная цепочка маскирования строки соединения: сегменты по `;`, затем ключи,
/// которые разбор по сегментам не увидел (строка, целиком взятая в кавычки), затем
/// userinfo адреса со схемой.
fn mask_connection_value(value: &str, hidden: Hidden) -> String {
    render_masked(
        value,
        connection_ranges(value, hidden, Input::Argument),
        &[],
    )
}

fn connection_ranges(value: &str, hidden: Hidden, input: Input) -> Vec<Range<usize>> {
    let mut ranges = segment_ranges(value, hidden);
    ranges.extend(hidden_key_ranges(&opaque_probe(value, &ranges), hidden));
    let probe = opaque_probe(value, &ranges);
    ranges.extend(match input {
        Input::Argument => userinfo_ranges(&probe, true, hidden),
        Input::Prose => prose_userinfo_ranges(&probe, hidden),
    });
    ranges
}

/// Что именно из маскируемого несёт строка соединения. Значения рядом с ключом здесь
/// нет никогда: оно и есть секрет.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaskedKey {
    /// Ключ, записанный отдельно от значения: `Pwd`, `/P`, `/P=…`.
    Key(String),
    /// Ключ слитно со значением (`/Psecret`, `/Password1`): назван кратчайший ключ
    /// перечня, с которого слово начинается, — длиннейший забрал бы кусок значения.
    Glued(String),
    /// Имя или пароль в адресе за ключом (`ws=http://alice:…@host`, `/WS http://…`).
    Userinfo(String),
    /// Маскируемое, которое разбор по частям ключом не назвал: показ строки его прячет,
    /// значит строка его несёт.
    Unnamed,
}

impl std::fmt::Display for MaskedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Key(key) => write!(f, "`{key}`"),
            Self::Glued(key) => write!(f, "`{key}` glued to its value"),
            Self::Userinfo(key) => write!(f, "a user or a password in the address of `{key}`"),
            Self::Unnamed => f.write_str("a value the output masks"),
        }
    }
}

/// Маскируемое, которое несёт строка соединения, — то, что показ этой строки спрятал бы.
///
/// Перечень один: строка не несёт ничего, что вывод прячет (`Hidden::SecretsAndIdentities`),
/// — ни секретов, ни имён пользователей, ни userinfo адреса. База, названная одной строкой,
/// своих реквизитов не имеет, их место — местный слой. У части объявленной формы сверяется
/// ключ и userinfo значения; часть без `=` и сырая форма (`/F … /N …`) читаются токенами,
/// которые получит платформа, — как ключи командной строки и слитно со значением
/// (`/NAdmin`). Значение за `/F` и `/S` ключом не считается (путь `/pub/ib` — не `/P`), за
/// `/WS` — проверяется как адрес.
pub fn connection_masked_key(connection: &str) -> Option<MaskedKey> {
    let hidden = Hidden::SecretsAndIdentities;
    let connection = connection.trim();
    let found = if connection.starts_with(['/', '-']) {
        masked_key_in_tokens(connection, hidden)
    } else {
        // Непарная кавычка не мешает: части тогда делятся по каждой `;`, и ключ, если он
        // есть, всё равно стоит в начале своей части.
        let (parts, _quotes_are_balanced) = segments(connection);
        parts
            .into_iter()
            .find_map(|segment| match segment.find('=') {
                Some(separator) => {
                    let key = segment[..separator].trim();
                    let value = &segment[separator + 1..];
                    if is_hidden_segment_key(key, hidden) {
                        Some(MaskedKey::Key(key.to_owned()))
                    } else if mask_userinfo(value, true, hidden) != value {
                        Some(MaskedKey::Userinfo(key.to_owned()))
                    } else {
                        None
                    }
                }
                None => masked_key_in_tokens(segment, hidden),
            })
    };
    // Строку, целиком взятую в кавычки, разбор по частям видит одной частью с ключом
    // `"Srvr`; ключ в ней находит тот же проход, что и маскирование. Последний рубеж —
    // сам показ: что он прячет, того строка не несёт, даже если ключа назвать нечем.
    found
        .or_else(|| {
            next_hidden_key(&connection.to_ascii_lowercase(), 0, hidden).map(
                |(key_start, value_start)| {
                    MaskedKey::Key(connection[key_start..value_start - 1].to_owned())
                },
            )
        })
        .or_else(|| {
            (mask_connection_value(connection, hidden) != connection).then_some(MaskedKey::Unnamed)
        })
}

/// Первый маскируемый ключ среди токенов `text` — тех, что получит платформа.
fn masked_key_in_tokens(text: &str, hidden: Hidden) -> Option<MaskedKey> {
    let tokens = crate::platform::connection::split_arg_string(text);
    let mut tokens = tokens.iter().map(String::as_str);
    while let Some(token) = tokens.next() {
        if is_infobase_address_key(token) {
            let address = tokens.next().unwrap_or_default();
            if is_client_address_key(token) && mask_userinfo(address, false, hidden) != address {
                return Some(MaskedKey::Userinfo(token.to_owned()));
            }
            continue;
        }
        let head_len = token.len() - token.trim_start_matches(['/', '-']).len();
        if head_len == 0 {
            continue;
        }
        let rest = &token[head_len..];
        let Some(key_len) = matching_flag_len(rest, hidden) else {
            continue;
        };
        let tail = &rest[key_len..];
        return Some(if tail.is_empty() || tail.starts_with(['=', ':']) {
            MaskedKey::Key(token[..head_len + key_len].to_owned())
        } else {
            let shortest = shortest_flag_len(rest, hidden).unwrap_or(key_len);
            MaskedKey::Glued(token[..head_len + shortest].to_owned())
        });
    }
    None
}

/// Длина кратчайшего ключа скрываемого вида, которым начинается `rest`.
fn shortest_flag_len(rest: &str, hidden: Hidden) -> Option<usize> {
    flags(hidden)
        .filter(|key| {
            rest.get(..key.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(key))
        })
        .map(str::len)
        .min()
}

/// Ключ адреса базы в сырой форме строки соединения: за ним идёт путь или адрес.
fn is_infobase_address_key(word: &str) -> bool {
    flag_name(word).is_some_and(|name| {
        ["f", "s", "ws"]
            .iter()
            .any(|key| name.eq_ignore_ascii_case(key))
    })
}

/// Имя ключа командной строки без одного ведущего `/` или `-`.
fn flag_name(word: &str) -> Option<&str> {
    word.strip_prefix('/').or_else(|| word.strip_prefix('-'))
}

/// Прячет пароль в объявленном клиентском адресе, оставляя сам адрес узнаваемым.
///
/// Адрес приходит из `infobase.web.url`, которое не валидируется, поэтому схемы в нём
/// может не быть: раз это заведомо адрес, схема и не требуется.
pub fn mask_url_userinfo(value: &str) -> String {
    mask_userinfo(value, false, Hidden::Secrets)
}

/// Whether a native client address carries a username or password, with or without a scheme.
pub(crate) fn has_url_userinfo(value: &str) -> bool {
    !userinfo_ranges(value, false, Hidden::SecretsAndIdentities).is_empty()
}

/// Ключ, за которым идёт клиентский адрес: его значение маскируется как адрес,
/// а не целиком — адрес человеку нужен, чтобы понять, куда раннер собрался.
fn is_client_address_key(arg: &str) -> bool {
    flag_name(arg).is_some_and(|name| name.eq_ignore_ascii_case("ws"))
}

/// Прячет пароль из userinfo адреса: `http://alice:pass@host/base` → `http://alice:***@host/base`.
///
/// При `Hidden::Secrets` маскируется только то, что после `:`. Имя пользователя
/// остаётся видимым, чтобы адрес можно было узнать.
///
/// `require_scheme` разделяет два случая. У значения `/WS` схемы может не быть вовсе —
/// поле `infobase.web.url` не валидируется, — поэтому там адресом считается и голый
/// authority. В любом другом аргументе без схемы на адрес похож и путь вида
/// `C:\dir@host`, и маскировать его значило бы портить читаемое.
///
/// `Hidden::SecretsAndIdentities` прячет и имя пользователя, как прячет `Usr=` и `/N`:
/// `***:***@` или `***@`.
fn mask_userinfo(value: &str, require_scheme: bool, hidden: Hidden) -> String {
    render_masked(value, userinfo_ranges(value, require_scheme, hidden), &[])
}

fn userinfo_ranges(value: &str, require_scheme: bool, hidden: Hidden) -> Vec<Range<usize>> {
    let start = match value.find("://") {
        Some(end) => end + "://".len(),
        None if require_scheme => return Vec::new(),
        None if value.starts_with("//") => "//".len(),
        None => 0,
    };
    authority_userinfo_ranges(authority_prefix(&value[start..]), start, hidden)
}

fn authority_prefix(value: &str) -> &str {
    value.split(['/', '?', '#']).next().unwrap_or(value)
}

/// В прозе пробел закрывает адрес. Явное значение в кавычках, за `ws=` или `/WS`
/// может содержать пробел, поэтому у него своя граница.
fn prose_userinfo_ranges(value: &str, hidden: Hidden) -> Vec<Range<usize>> {
    value
        .match_indices("://")
        .flat_map(|(scheme_end, delimiter)| {
            let start = scheme_end + delimiter.len();
            let authority = authority_prefix(&value[start..]);
            let prefix = value[..scheme_end].trim_end_matches(|ch: char| {
                ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')
            });
            let key_prefix = prefix.trim_end_matches([' ', '\t']);
            let connection_key = key_prefix
                .strip_suffix('=')
                .and_then(|prefix| {
                    trailing_web_key(prefix.trim_end_matches([' ', '\t']), "ws".len())
                })
                .filter(|(_, key)| key.eq_ignore_ascii_case("ws"));
            let quote =
                connection_key.map_or_else(|| prefix.chars().next_back(), |(before, _)| before);
            let end = match quote {
                Some('"') => closing_quote_start(authority, "\""),
                Some('\'') => closing_quote_start(authority, "'"),
                _ if connection_key.is_some() => authority.find([';', '\r', '\n']),
                _ if key_prefix.len() < prefix.len()
                    && trailing_web_key(key_prefix, "/WS".len())
                        .is_some_and(|(_, key)| is_client_address_key(key)) =>
                {
                    authority.find(['\r', '\n'])
                }
                _ => authority.find(char::is_whitespace),
            };
            authority_userinfo_ranges(&authority[..end.unwrap_or(authority.len())], start, hidden)
        })
        .collect()
}

/// Ищет ключ заданной длины по ближайшей границе слева.
fn trailing_web_key(prefix: &str, key_len: usize) -> Option<(Option<char>, &str)> {
    let start = prefix.len().checked_sub(key_len)?;
    let (before, key) = prefix.split_at_checked(start)?;
    let boundary = before.chars().next_back();
    boundary
        .is_none_or(|ch| ch.is_whitespace() || matches!(ch, ';' | '"' | '\''))
        .then_some((boundary, key))
}

fn authority_userinfo_ranges(authority: &str, start: usize, hidden: Hidden) -> Vec<Range<usize>> {
    let Some(at) = authority.rfind('@') else {
        return Vec::new();
    };
    let colon = authority[..at].find(':');
    match (hidden, colon) {
        (Hidden::SecretsAndIdentities, Some(colon)) => {
            vec![start..start + colon, start + colon + 1..start + at]
        }
        (Hidden::SecretsAndIdentities, None) => std::iter::once(start..start + at).collect(),
        (Hidden::Secrets, Some(colon)) => std::iter::once(start + colon + 1..start + at).collect(),
        (Hidden::Secrets, None) => Vec::new(),
    }
}

/// Второй проход, закрывающий то, что разбор по сегментам не увидел.
///
/// Кавычки в строке соединения стоят не только вокруг значения: платформа велит брать
/// в кавычки строку целиком, удваивая внутренние. Тогда весь аргумент — один сегмент с
/// ключом `"Srvr`, и пароль в нём уцелел бы. Поэтому после разбора ключ ищется ещё раз
/// — по границе слева и `=` справа, — и его значение маскируется до ближайшей `;`.
/// Проход идемпотентен: уже замаскированное значение он маскирует в себя же.
fn hidden_key_ranges(value: &str, hidden: Hidden) -> Vec<Range<usize>> {
    let lowered = value.to_ascii_lowercase();
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while let Some((_, start)) = next_hidden_key(&lowered, cursor, hidden) {
        let end = start + hidden_value_len(&value[start..]);
        ranges.push(start..end);
        cursor = end;
    }
    ranges
}

/// Длина значения ключа в начале `rest`. Значение в удвоенных кавычках (строка целиком
/// в кавычках) кончается на закрывающих `""`, в одинарных — на закрывающей `"`, иначе
/// на ближайшей `;`. Кавычка внутри значения удваивается: `""""` в удвоенных и `""` в
/// одинарных — это кавычка, а не конец. Незакрытая кавычка тянет значение до конца:
/// где кончается пароль, неизвестно, и хвост — всё ещё его часть.
fn hidden_value_len(rest: &str) -> usize {
    let value = rest.trim_start_matches([' ', '\t']);
    let leading = rest.len() - value.len();
    let len = if value.starts_with("\"\"") {
        quoted_value_len(value, "\"\"")
    } else if value.starts_with('"') {
        quoted_value_len(value, "\"")
    } else if value.starts_with('\'') {
        quoted_value_len(value, "'")
    } else {
        value.find(';').unwrap_or(value.len())
    };
    leading + len
}

/// Длина значения, открытого кавычкой `quote`, вместе с закрывающей: `quote`, за которой
/// идёт ещё одна `quote`, — экранированная кавычка внутри значения.
fn quoted_value_len(rest: &str, quote: &str) -> usize {
    closing_quote_start(&rest[quote.len()..], quote).map_or(rest.len(), |end| end + 2 * quote.len())
}

/// Ближайший скрываемый ключ строки соединения после `from`: смещение ключа и смещение
/// его значения — за `=`, которой ключ кончается.
fn next_hidden_key(lowered: &str, from: usize, hidden: Hidden) -> Option<(usize, usize)> {
    segment_keys(hidden)
        .filter_map(|key| {
            let mut search = from;
            while let Some(found) = lowered[search..].find(key) {
                let key_start = search + found;
                let value_start = key_start + key.len();
                let at_boundary = key_start == 0
                    || matches!(
                        lowered[..key_start].chars().next_back(),
                        Some(';' | ' ' | '\'' | '"')
                    );
                if at_boundary && lowered[value_start..].starts_with('=') {
                    return Some((key_start, value_start + 1));
                }
                search = value_start;
            }
            None
        })
        .min()
}

/// Structural and known-literal coverage share ORIGINAL coordinates. Recognizing
/// a flag inside a password must not reveal the rest of that known password.
fn render_masked(value: &str, mut ranges: Vec<Range<usize>>, secrets: &[&str]) -> String {
    if ranges.is_empty() && !secrets.iter().any(|secret| !secret.is_empty()) {
        return value.to_owned();
    }
    debug_assert!(ranges
        .iter()
        .all(|range| value.is_char_boundary(range.start) && value.is_char_boundary(range.end)));
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    ranges.dedup();
    let mut next = 0;
    let mut covered_until = 0;
    let mut covered_once = false;
    let mut masked = String::with_capacity(value.len());
    for (index, ch) in value
        .char_indices()
        .chain(std::iter::once((value.len(), '\0')))
    {
        let mut end = index;
        let mut empty = false;
        while let Some(range) = ranges.get(next).filter(|range| range.start <= index) {
            end = end.max(range.end);
            empty |= range.start == range.end;
            next += 1;
        }
        end = end.max(
            secrets
                .iter()
                .copied()
                .filter(|secret| !secret.is_empty() && value[index..].starts_with(*secret))
                .map(|secret| index + secret.len())
                .max()
                .unwrap_or(index),
        );
        if end > index {
            if index >= covered_until {
                masked.push_str(MASKED_VALUE);
            }
            covered_until = covered_until.max(end);
            covered_once = true;
        } else if empty && !(covered_once && index <= covered_until) {
            // A later hidden word absorbs an empty value even at its endpoint.
            // A standalone empty Pwd= still needs its marker, including in EOF.
            masked.push_str(MASKED_VALUE);
        }
        if index < value.len() && index >= covered_until {
            masked.push(ch);
        }
    }
    masked
}

/// Password values in the additional command line of a Vanessa client profile.
pub(crate) fn va_password_arguments(args: &str) -> impl Iterator<Item = &str> {
    use regex::Regex;
    static PATTERN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)(?:^|\s)[/-](?:pwd[=:]?\s*|p\s*)(?:"((?:""|[^"])*)"|([^\s"]+))"#).unwrap()
    });
    PATTERN
        .captures_iter(args)
        .filter_map(|caps| caps.get(1).or_else(|| caps.get(2)).map(|v| v.as_str()))
}

#[cfg(test)]
mod tests {
    use super::{
        connection_masked_key, flags, mask_connection_string, mask_preview_args, mask_url_userinfo,
        render_masked_command, segment_keys, Hidden, MaskedKey,
    };
    use std::path::Path;

    fn preview(args: &[&str], secrets: &[&str]) -> Vec<String> {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        mask_preview_args(&owned, secrets)
    }

    fn rendered(args: &[&str]) -> String {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        render_masked_command(Path::new("1cv8c"), &owned)
    }

    #[test]
    fn maintenance_code_is_masked_as_one_argument() {
        assert_eq!(
            rendered(&["--permission-code=alpha beta", "next"]),
            "1cv8c --permission-code=*** next"
        );
        assert_eq!(
            rendered(&["/UC", "alpha beta", "next"]),
            "1cv8c /UC *** next"
        );
    }

    #[test]
    fn overlapping_known_literals_are_hidden_from_the_original_text() {
        for secrets in [
            ["alice", "alicePrivateSuffix"],
            ["alicePrivateSuffix", "alice"],
        ] {
            assert_eq!(
                super::render_masked("alicePrivateSuffix", Vec::new(), &secrets),
                "***"
            );
        }
        for (text, secrets, expected) in [
            ("abcd", vec!["abc", "bcd"], "***"),
            ("ababa", vec!["aba"], "***"),
            ("ёжик", vec!["ёж", "жик"], "***"),
            ("abcabc", vec!["abc"], "******"),
            ("keep alice suffix", vec!["", "alice"], "keep *** suffix"),
            ("unchanged", vec![""], "unchanged"),
        ] {
            assert_eq!(super::render_masked(text, Vec::new(), &secrets), expected);
        }
    }

    #[test]
    fn prose_keeps_the_words_after_a_url() {
        for text in [
            "see http://x.org and mail me@host now",
            "see http://x.org:8080\tthen mail me@host",
            r#"see "http://x.org"then-me@host"#,
            r#"see "ws=http://x.org" then me@host"#,
        ] {
            assert_eq!(super::mask_text(text, &[]), text);
        }
        assert_eq!(
            super::mask_text("see http://alice@host and mail me@host now", &[]),
            "see http://***@host and mail me@host now"
        );
        assert_eq!(
            super::mask_text("see http://alice:pa%20ss@host and mail me@host", &[]),
            "see http://***:***@host and mail me@host"
        );
    }

    #[test]
    fn prose_masks_spaces_in_explicit_url_values() {
        for (text, userinfo) in [
            (
                r#"see "http://alice:pa ss@host" then mail me@host"#,
                "alice:pa ss",
            ),
            (
                "connection ws=http://alice:pa'ss word@host;Ref=demo",
                "alice:pa'ss word",
            ),
            (
                r#"connection ws=http://alice:pa"ss word@host;Ref=demo"#,
                r#"alice:pa"ss word"#,
            ),
            (
                "connection ws= http://alice:pa ss@host;Ref=demo",
                "alice:pa ss",
            ),
            (
                "connection ws = http://alice:pa ss@host;Ref=demo",
                "alice:pa ss",
            ),
            (
                r#"command /WS "http://alice:pa ss@host" /Out log.txt"#,
                "alice:pa ss",
            ),
            (
                "command /WS http://alice:pa ss@host /Out log.txt",
                "alice:pa ss",
            ),
            (
                r#"ws="http://alice:pa""ss word@host";Ref=demo"#,
                r#"alice:pa""ss word"#,
            ),
        ] {
            assert_eq!(
                super::mask_text(text, &[]),
                text.replace(userinfo, "***:***"),
                "{text}"
            );
        }
    }

    #[test]
    fn structural_masking_cannot_fragment_a_known_literal() {
        for password in [
            "prefix /P private",
            "prefix Pwd=private; suffix",
            "prefix http://alice:private@host suffix",
            "P foo",
        ] {
            let shown = super::mask_text(&format!("Form.xml: {password}"), &[password]);
            assert_eq!(shown, "Form.xml: ***", "{password}");
        }
        assert_eq!(
            super::mask_text("Form.xml: Pwd=ёжик; Ref=x", &["Pwd=ёжик;"]),
            "Form.xml: *** Ref=x"
        );
        assert_eq!(
            super::mask_text("Form.xml: /P P foo", &["P foo"]),
            "Form.xml: /P ***"
        );
        assert_eq!(
            super::mask_text("Form.xml: Pwd=unknown", &["Pwd"]),
            "Form.xml: ***=***"
        );
    }

    #[test]
    fn opaque_probe_preserves_connection_priority_and_empty_markers() {
        for (args, expected) in [
            (vec!["Pwd=\"x /P\"", "keep"], vec!["Pwd=***", "keep"]),
            (vec!["/P Pwd=\"foo bar\";Ref=x"], vec!["/P ***"]),
            (vec!["/P Pwd="], vec!["/P ***"]),
            (vec!["Pwd="], vec!["Pwd=***"]),
            (vec!["/P http://@host"], vec!["/P ***"]),
            (
                vec!["/WS", "http://alice:@host", "keep"],
                vec!["/WS", "http://alice:***@host", "keep"],
            ),
            (
                vec!["/WS", "http://:pass@host", "keep"],
                vec!["/WS", "http://:***@host", "keep"],
            ),
            (vec!["/P", ""], vec!["/P", "***"]),
        ] {
            assert_eq!(preview(&args, &[]), expected, "{args:?}");
        }
        assert_eq!(
            super::mask_text("http://:@host", &[]),
            "http://***:***@host"
        );
        assert_eq!(
            super::mask_text(
                "Form.xml http://a:one@host/path http://b:two@host/path",
                &[]
            ),
            "Form.xml http://***:***@host/path http://***:***@host/path"
        );
    }

    #[test]
    fn masks_the_detached_password_value_and_keeps_the_user_readable() {
        let args = preview(
            &["ENTERPRISE", "/N", "Администратор", "/P", "s3cret"],
            &["s3cret"],
        );
        assert_eq!(args, vec!["ENTERPRISE", "/N", "Администратор", "/P", "***"]);
    }

    #[test]
    fn masks_every_attached_password_separator_form() {
        for arg in ["/P=s3cret", "/P:s3cret", "-p=s3cret", "/P s3cret"] {
            let args = preview(&[arg], &[]);
            assert!(
                !args[0].contains("s3cret") && args[0].ends_with("***"),
                "{arg} -> {}",
                args[0]
            );
        }
    }

    #[test]
    fn keeps_unrelated_keys_that_merely_start_with_a_hidden_key() {
        let args = preview(&["/Proxy", "/PublishWSOnDemand", "/Personal=area"], &[]);
        assert_eq!(args, vec!["/Proxy", "/PublishWSOnDemand", "/Personal=area"]);
    }

    #[test]
    fn masks_only_the_password_segment_of_a_connection_string() {
        let args = preview(
            &[
                "/IBConnectionString",
                "Srvr=\"srv:1541\";Ref=\"ut\";Usr=Админ;Pwd=s3cret;",
            ],
            &[],
        );
        assert_eq!(args[1], "Srvr=\"srv:1541\";Ref=\"ut\";Usr=Админ;Pwd=***;");
    }

    /// Строка `CREATEINFOBASE` кластера несёт пароль СУБД и администратора кластера:
    /// превью прячет пароли, показ отказа — ещё и имена (#204).
    #[test]
    fn masks_the_dbms_and_cluster_passwords_of_a_creation_string() {
        let string = "Srvr=srv;Ref=demo;DBMS=PostgreSQL;DBSrvr=db;DB=demo;DBUID=postgres;DBPwd=pg;CrSQLDB=Y;Locale=ru;SchJobDn=Y;SUsr=cadm;SPwd=c";
        assert_eq!(
            preview(&["CREATEINFOBASE", string], &[])[1],
            "Srvr=srv;Ref=demo;DBMS=PostgreSQL;DBSrvr=db;DB=demo;DBUID=postgres;DBPwd=***;CrSQLDB=Y;Locale=ru;SchJobDn=Y;SUsr=cadm;SPwd=***"
        );
        let shown = rendered(&["CREATEINFOBASE", string]);
        for hidden in ["postgres", "DBPwd=pg", "cadm", "SPwd=c;", "SPwd=c\n"] {
            assert!(!shown.contains(hidden), "{hidden} in {shown}");
        }
        assert!(shown.ends_with("SPwd=***"), "{shown}");
    }

    #[test]
    fn masks_a_single_quoted_password_after_a_quoted_file_path() {
        let address = "File='db;copy';Pwd='secret;tail';Locale=ru;";
        assert_eq!(
            mask_connection_string(address),
            "File='db;copy';Pwd=***;Locale=ru;"
        );
        assert_eq!(
            super::mask_text(&format!("Invalid address;{address}\nprovider detail"), &[]),
            "Invalid address;File='db;copy';Pwd=***;Locale=ru;\nprovider detail"
        );
        assert_eq!(
            super::mask_text("Invalid address Pwd= 'secret;tail';Locale=ru", &[]),
            "Invalid address Pwd=***;Locale=ru"
        );
    }

    #[test]
    fn masks_a_password_quoted_around_a_semicolon() {
        let args = preview(&["File=/tmp/ib;Pwd=\"sec;ret\";Locale=ru"], &[]);
        assert_eq!(args[0], "File=/tmp/ib;Pwd=***;Locale=ru");
    }

    /// Незакрытая кавычка не должна прятать `;` от разбора: иначе весь хвост строки
    /// соединения станет одним значением и пароль в нём уцелеет.
    #[test]
    fn masks_the_password_after_an_unbalanced_quote() {
        let args = preview(&["Srvr=host;Ref=\"ut;Pwd=s3cret"], &[]);
        assert!(!args[0].contains("s3cret"), "{}", args[0]);
        // Где кончается значение — неизвестно, поэтому хвост не печатается вовсе.
        assert_eq!(
            preview(&["Srvr=h;Pwd=\"sec;ret"], &[]),
            vec!["Srvr=h;Pwd=***"]
        );
    }

    /// Значение `/P` — весь остаток слова: платформа читает его до пробела и не делит
    /// по `;`, поэтому пароль с точкой с запятой маскируется целиком, а не наполовину.
    #[test]
    fn masks_a_password_that_itself_contains_a_semicolon() {
        assert_eq!(preview(&["/P=pa;ss"], &[]), vec!["/P=***"]);
        assert_eq!(preview(&["/P=s3cret;Pwd=other"], &[]), vec!["/P=***"]);
    }

    /// Платформа велит брать строку соединения в кавычки целиком, удваивая внутренние
    /// (`IBConnectionString`, «Связи»). Тогда весь аргумент — один сегмент с ключом
    /// `"Srvr`, и разбор по сегментам пароля в нём не видит.
    #[test]
    fn masks_the_password_of_a_connection_string_quoted_as_a_whole() {
        for arg in [
            "\"Srvr=host;Ref=base;Usr=alice;Pwd=s3cret\"",
            "\"Srvr=\"\"srv:1541\"\";Ref=\"\"ut\"\";Pwd=s3cret\"",
            "Srvr=host;Ref=\"ut;Usr=alice;Pwd=s3cret\";Locale=ru",
        ] {
            let args = preview(&[arg], &[]);
            assert!(!args[0].contains("s3cret"), "{arg} -> {}", args[0]);
        }
        // Пароль в удвоенных кавычках с пробелом или `;` внутри кончается на `""`.
        for arg in [
            "\"Srvr=h;Pwd=\"\"a b\"\";Ref=x\"",
            "\"Srvr=h;Pwd=\"\"a;b c\"\";Ref=x\"",
            "\"Srvr=h;Pwd=\"\"a\"\"\"\"b c\"\";Ref=x\"",
        ] {
            assert_eq!(
                preview(&[arg], &[]),
                vec!["\"Srvr=h;Pwd=***;Ref=x\""],
                "{arg}"
            );
            assert_eq!(rendered(&[arg]), "1cv8c \"Srvr=h;Pwd=***;Ref=x\"", "{arg}");
        }
    }

    /// Хвост аргумента после незакавыченного пароля скрыт: где кончается пароль в
    /// `Pwd=sec /N Admin`, неизвестно, и показ жертвует читаемостью, а не паролем.
    #[test]
    fn the_tail_after_an_unquoted_password_in_one_argument_is_hidden() {
        assert_eq!(
            preview(
                &["/IBConnectionString Srvr=h;Pwd=sec /N Admin /Out log.txt"],
                &[]
            ),
            vec!["/IBConnectionString Srvr=h;Pwd=***"]
        );
        assert_eq!(
            preview(
                &["/IBConnectionString Srvr=h;Pwd=sec;Ref=x /Out log.txt"],
                &[]
            ),
            vec!["/IBConnectionString Srvr=h;Pwd=***;Ref=x /Out log.txt"]
        );
    }

    /// Показ отказа прячет имя пользователя и в адресе, как прячет `Usr=` и `/N`; превью
    /// оставляет его читаемым.
    #[test]
    fn a_refusal_hides_the_user_of_an_address_and_a_preview_keeps_it() {
        for args in [
            vec!["ws=http://alice:s3cret@h/erp"],
            vec!["/WS", "http://alice:s3cret@h/erp"],
        ] {
            let shown = rendered(&args);
            assert!(shown.contains("http://***:***@h/erp"), "{shown}");
            assert!(!shown.contains("alice"), "{shown}");
            let previewed = preview(&args, &[]).join(" ");
            assert!(previewed.contains("http://alice:***@h/erp"), "{previewed}");
            assert!(!previewed.contains("s3cret"), "{previewed}");
        }
    }

    /// Пароль с пробелом в адресе и в закавыченной связке ключей не делится словами,
    /// а кавычка в пути не сбивает показ остальных сегментов.
    #[test]
    fn a_space_inside_a_value_does_not_split_its_masking() {
        assert_eq!(
            preview(&["ws=http://alice:pa ss@host"], &[]),
            vec!["ws=http://alice:***@host"]
        );
        let bundle = preview(&["/C\"mode=x; Password=abc def\""], &[]);
        assert!(!bundle[0].contains("abc"), "{}", bundle[0]);
        assert!(!bundle[0].contains("def"), "{}", bundle[0]);
        assert_eq!(
            rendered(&["File=\"C:\\My Bases\\erp\";Usr=Admin;Pwd=x"]),
            "1cv8c File=\"C:\\My Bases\\erp\";Usr=***;Pwd=***"
        );
    }

    /// В один аргумент через `--raw-key` кладут и целую связку ключей: значение
    /// ищется по каждому слову, а не только по первому.
    #[test]
    fn masks_a_key_that_is_not_the_first_word_of_an_argument() {
        assert_eq!(
            preview(&["/Proxy -PSrv 10.0.0.1 -PPort 3128 -PPwd s3cret"], &[]),
            vec!["/Proxy -PSrv 10.0.0.1 -PPort 3128 -PPwd ***"]
        );
        assert_eq!(
            preview(&["/N alice /P s3cret"], &[]),
            vec!["/N alice /P ***"]
        );
    }

    /// Значение скрываемого ключа приезжает следующим аргументом и тогда, когда ключ
    /// закрыл собой предыдущий.
    #[test]
    fn masks_a_detached_value_that_arrives_in_the_next_argument() {
        assert_eq!(
            preview(&["/AccessToken", "jwt", "/Out", "/tmp/log"], &[]),
            vec!["/AccessToken", "***", "/Out", "/tmp/log"]
        );
        assert_eq!(preview(&["/P"], &[]), vec!["/P"]);
    }

    #[test]
    fn masks_the_web_server_password_of_a_connection_string() {
        let args = preview(&["Srvr=host;wsn=alice;wsp=s3cret;wsppwd=proxy-s3cret"], &[]);
        assert_eq!(args[0], "Srvr=host;wsn=alice;wsp=***;wsppwd=***");
    }

    #[test]
    fn masks_a_known_secret_glued_to_an_unrecognised_key() {
        let args = preview(&["/Pses3cret"], &["s3cret"]);
        assert_eq!(args, vec!["/Pse***"]);
    }

    #[test]
    fn masks_the_web_server_password_key() {
        assert_eq!(preview(&["/WSP", "s3cret"], &[]), vec!["/WSP", "***"]);
        assert_eq!(preview(&["/WSP=s3cret"], &[]), vec!["/WSP=***"]);
        assert_eq!(
            preview(&["/AccessToken", "jwt"], &[]),
            vec!["/AccessToken", "***"]
        );
    }

    #[test]
    fn a_rendered_command_hides_the_user_as_well_as_the_password() {
        assert_eq!(
            rendered(&["/N", "alice", "/P", "s3cret"]),
            "1cv8c /N *** /P ***"
        );
    }

    #[test]
    fn a_rendered_command_keeps_the_readable_part_of_a_connection_string() {
        let line = rendered(&[
            "/IBConnectionString",
            "Srvr=host;Ref=base;Usr=alice;Pwd=s3cret",
        ]);
        assert_eq!(
            line,
            "1cv8c /IBConnectionString Srvr=host;Ref=base;Usr=***;Pwd=***"
        );
    }

    /// Ключи строки соединения — отдельный набор: `n=` и `user=` внутри чужого
    /// значения не пароль и не имя пользователя базы, и маскировать их незачем.
    #[test]
    fn keeps_segment_keys_that_are_only_command_line_keys() {
        assert_eq!(
            rendered(&["Filter=n=5;user=bob"]),
            "1cv8c Filter=n=5;user=bob"
        );
    }

    /// Пароль пользователя хранилища приезжает тем же путём, что `/WSP`.
    #[test]
    fn masks_the_repository_password_and_access_code() {
        assert_eq!(
            preview(
                &[
                    "/ConfigurationRepositoryN",
                    "bob",
                    "/ConfigurationRepositoryP",
                    "s3cret"
                ],
                &[]
            ),
            vec![
                "/ConfigurationRepositoryN",
                "bob",
                "/ConfigurationRepositoryP",
                "***"
            ]
        );
        assert_eq!(preview(&["/UC=s3cret"], &[]), vec!["/UC=***"]);
    }

    /// Разбор адреса написан руками, поэтому таблица форм: со схемой и без неё, IPv6,
    /// `@` в пути и запросе, пустой пароль, голое имя пользователя, повторное применение.
    #[test]
    fn mask_url_userinfo_hides_the_password_in_every_shape_of_address() {
        for (value, expected) in [
            (
                "http://alice:s3cret@host/base",
                "http://alice:***@host/base",
            ),
            (
                "https://alice:s3cret@host:443/b?x=1#f",
                "https://alice:***@host:443/b?x=1#f",
            ),
            // Схемы может не быть вовсе: поле не валидируется.
            ("//alice:s3cret@host/base", "//alice:***@host/base"),
            ("alice:s3cret@host/base", "alice:***@host/base"),
            // Пароль с разделителями внутри: маскируется от первого `:` до последней `@`.
            ("http://alice:p@ss:word@host/b", "http://alice:***@host/b"),
            (
                "http://alice:s3cret@[2001:db8::1]:8080/b",
                "http://alice:***@[2001:db8::1]:8080/b",
            ),
            // Прятать нечего.
            ("http://alice@host/base", "http://alice@host/base"),
            ("http://host/base", "http://host/base"),
            (
                "http://[2001:db8::1]:8080/base",
                "http://[2001:db8::1]:8080/base",
            ),
            ("http://host/path@with-at", "http://host/path@with-at"),
            ("http://host/base?q=a@b", "http://host/base?q=a@b"),
            // Уже замаскированное второй раз не портится.
            ("http://alice:***@host/base", "http://alice:***@host/base"),
        ] {
            assert_eq!(mask_url_userinfo(value), expected, "вход: {value}");
        }
    }

    /// Маскируется значение `/WS`, а не всё, что похоже на адрес: путь с `@` и строка
    /// подключения остаются читаемыми.
    #[test]
    fn only_the_client_address_is_masked_as_an_address() {
        let masked = preview(
            &[
                "/WS",
                "http://alice:s3cret@host/base",
                "/C",
                "C:\\dir@host",
                "/IBConnectionString",
                "Srvr=host;Ref=base",
            ],
            &[],
        );

        assert_eq!(masked[1], "http://alice:***@host/base");
        assert_eq!(
            masked[3], "C:\\dir@host",
            "путь не адрес и портиться не должен"
        );
        assert_eq!(masked[5], "Srvr=host;Ref=base");
    }

    #[test]
    fn a_multibyte_value_does_not_split_a_character() {
        let args = preview(&["/P=пароль", "Srvr=сервер;Pwd=пароль"], &[]);
        assert_eq!(args, vec!["/P=***", "Srvr=сервер;Pwd=***"]);
    }

    /// Значение сегмента кончается на `;`, а не на пробеле: пароль с пробелом внутри
    /// одного аргумента не оставляет хвоста ни в превью, ни в показе отказа.
    #[test]
    fn masks_a_connection_string_password_that_holds_a_space() {
        let quoted = "Srvr=h;Pwd=\"a b\";Ref=x";
        let bare = "Srvr=h;Pwd=a b;Ref=x";
        assert_eq!(preview(&[quoted], &[]), vec!["Srvr=h;Pwd=***;Ref=x"]);
        assert_eq!(preview(&[bare], &[]), vec!["Srvr=h;Pwd=***;Ref=x"]);
        assert_eq!(
            preview(&["/IBConnectionString", quoted], &[]),
            vec!["/IBConnectionString", "Srvr=h;Pwd=***;Ref=x"]
        );
        let shown = rendered(&[bare, "/N", "Admin"]);
        assert!(!shown.contains(" b"), "{shown}");
        assert!(!shown.contains("Admin"), "{shown}");
    }

    #[test]
    fn a_connection_string_shown_as_a_value_hides_the_password_and_the_user() {
        // Удвоенная кавычка внутри закавыченного пароля — часть пароля, а не его конец.
        assert_eq!(
            mask_connection_string("Pwd=\"a\"\"b c\";Ref=x"),
            "Pwd=***;Ref=x"
        );
        assert_eq!(
            preview(&["Pwd=\"a\"\"b c\";Ref=x"], &[]),
            vec!["Pwd=***;Ref=x"]
        );
        assert_eq!(rendered(&["Pwd=\"a\"\"b c\";Ref=x"]), "1cv8c Pwd=***;Ref=x");
        assert_eq!(
            mask_connection_string("Srvr=h;Ref=erp;Usr=Admin;Pwd=\"a b\""),
            "Srvr=h;Ref=erp;Usr=***;Pwd=***"
        );
        assert_eq!(
            mask_connection_string("Srvr=h;Pwd=a b;Ref=x"),
            "Srvr=h;Pwd=***;Ref=x"
        );
        assert_eq!(
            mask_connection_string("Srvr=h;Pwd=\"se;cr et\";Ref=x"),
            "Srvr=h;Pwd=***;Ref=x"
        );
        assert_eq!(
            mask_connection_string("ws=http://alice:pass word@host/erp"),
            "ws=http://***:***@host/erp"
        );
        assert_eq!(
            mask_connection_string("ws=http://alice@host/erp"),
            "ws=http://***@host/erp"
        );
        for value in [
            "\"Srvr=h;Pwd=\"\"a b\"\";Ref=x\"",
            "\"Srvr=h;Pwd=\"\"a;b c\"\";Ref=x\"",
            "\"Srvr=h;Pwd=\"\"a\"\"\"\"b c\"\";Ref=x\"",
        ] {
            assert_eq!(
                mask_connection_string(value),
                "\"Srvr=h;Pwd=***;Ref=x\"",
                "{value}"
            );
        }
        assert_eq!(
            mask_connection_string("File=C:\\My Bases\\erp"),
            "File=C:\\My Bases\\erp"
        );
    }

    fn key(name: &str) -> Option<MaskedKey> {
        Some(MaskedKey::Key(name.to_owned()))
    }

    #[test]
    fn a_connection_string_names_the_credential_key_as_written() {
        for (connection, found) in [
            ("Srvr=srv;Ref=erp;Usr=Admin", key("Usr")),
            ("Srvr=srv;Ref=erp; PWD = secret;", key("PWD")),
            ("ws=http://host/ib;Wsn=alice", key("Wsn")),
            ("ws=http://host/ib;wsp=secret", key("wsp")),
            ("ws=http://host/ib;Wsppwd=secret", key("Wsppwd")),
            ("File=/tmp/ib;Password=secret", key("Password")),
            ("Srvr=srv;Ref=\"a;b\";Usr=Admin", key("Usr")),
            ("\"Srvr=srv;Ref=erp;Pwd=\"\"secret\"\"\"", key("Pwd")),
            ("/S srv\\erp /N Admin /P secret", key("/N")),
            ("/F /tmp/ib /P=secret", key("/P")),
            ("-F /tmp/ib -wsn admin", key("-wsn")),
            ("/F /tmp/ib /UC code", key("/UC")),
        ] {
            assert_eq!(connection_masked_key(connection), found, "{connection}");
        }
    }

    /// Платформа получает токены со снятыми кавычками, и проверка смотрит на те же токены:
    /// `"/N"` — это `/N`, а закавыченный путь с пробелом — одно значение `/F`.
    #[test]
    fn a_raw_connection_is_checked_by_the_tokens_the_platform_gets() {
        assert_eq!(
            connection_masked_key("/F /tmp/ib \"/N\" Admin \"/P\" pwd"),
            key("/N")
        );
        assert_eq!(connection_masked_key("/F \"/tmp/my /pub\""), None);
        for connection in [
            "/F \"/tmp/my /pub\" /N Admin",
            "/S srv\\erp \"/P\" pwd",
            "/F /tmp/ib",
        ] {
            let tokens = crate::platform::connection::split_arg_string(connection);
            assert_eq!(
                crate::platform::connection::V8Connection::from_connection_string(connection)
                    .infobase_args(),
                tokens,
                "the check reads what the platform gets: {connection}"
            );
        }
    }

    /// Слитная форма называет кратчайший ключ перечня: длиннейший забрал бы начало значения.
    #[test]
    fn a_glued_key_is_named_without_its_value() {
        for (connection, found) in [
            ("/F /tmp/ib /Psecret", "/P"),
            ("/F /tmp/ib /Pwdsecret", "/P"),
            ("/F /tmp/ib /Password1", "/P"),
            ("-F /tmp/ib -nadmin", "-n"),
        ] {
            let named = connection_masked_key(connection);
            assert_eq!(
                named,
                Some(MaskedKey::Glued(found.to_owned())),
                "{connection}"
            );
            let shown = named.map(|named| named.to_string()).unwrap_or_default();
            assert!(
                !shown.contains("secret") && !shown.contains("admin") && !shown.contains('1'),
                "{shown}"
            );
        }
    }

    #[test]
    fn a_password_in_the_address_userinfo_is_refused_by_its_key() {
        for (connection, found) in [
            ("ws=http://alice:secret@host/ib", "ws"),
            ("Ws=https://alice@host/ib", "Ws"),
            ("/WS http://alice:secret@host/ib", "/WS"),
        ] {
            assert_eq!(
                connection_masked_key(connection),
                Some(MaskedKey::Userinfo(found.to_owned())),
                "{connection}"
            );
        }
    }

    /// Страж единого перечня: каждый ключ, который показ прячет, строка не несёт — и
    /// параметром объявленной формы, и ключом командной строки. Второй список, который
    /// разошёлся бы с маскированием, этот тест поймает на первом же расхождении.
    #[test]
    fn every_key_the_output_masks_is_refused() {
        for segment in segment_keys(Hidden::SecretsAndIdentities) {
            let connection = format!("File=/tmp/ib;{segment}=value");
            assert_eq!(
                connection_masked_key(&connection),
                key(segment),
                "{connection}"
            );
            assert_ne!(mask_connection_string(&connection), connection);
        }
        for flag in flags(Hidden::SecretsAndIdentities) {
            let connection = format!("/F /tmp/ib /{flag} value");
            assert_eq!(
                connection_masked_key(&connection),
                key(&format!("/{flag}")),
                "{connection}"
            );
        }
    }

    #[test]
    fn a_part_without_equals_is_read_as_command_line_keys() {
        assert_eq!(
            connection_masked_key("Srvr=srv;Ref=erp;/N Admin"),
            key("/N")
        );
        assert_eq!(
            connection_masked_key("File=/tmp/ib;garbage;Wsp=secret"),
            key("Wsp")
        );
        assert_eq!(connection_masked_key("File=/tmp/ib;garbage"), None);
    }

    #[test]
    fn an_address_without_credentials_carries_no_key() {
        for connection in [
            "File=/tmp/ib",
            "Srvr=srv;Ref=erp;",
            "ws=http://host/ib",
            "/F /pub/ib",
            "/F /nfs/ib",
            "/S srv\\erp",
            "/WS http://host/ib",
        ] {
            assert_eq!(connection_masked_key(connection), None, "{connection}");
        }
    }
}
