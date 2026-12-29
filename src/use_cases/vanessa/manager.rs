use super::*;
use crate::support::path::filesystem_object_identity;

fn invalid(message: &str) -> AppError {
    AppError::Validation(format!("test va: {message}"))
}

pub(crate) fn resolve(
    config: &AppConfig,
    id: &str,
    launch: &LaunchOptions,
    thin: bool,
) -> Result<Option<AppConfig>, AppError> {
    let Some(name) = config
        .tests
        .va
        .profiles
        .get(id)
        .and_then(|p| p.manager_infobase.as_deref())
    else {
        return Ok(None);
    };
    if !cfg!(windows) || !thin {
        return Err(invalid("manager_infobase requires a Windows thin client"));
    }
    if launch
        .raw_args
        .iter()
        .chain(&config.tools.enterprise.additional_launch_keys)
        .any(|arg| conflicts_with_manager(arg))
    {
        return Err(invalid(
            "manager connection, authentication and test launch arguments are reserved",
        ));
    }
    let mut manager = config.clone();
    manager.infobase = config
        .infobases
        .get(name)
        .ok_or_else(|| invalid("manager_infobase must name a declared file infobase"))?
        .clone();
    manager.infobase_name = Some(name.to_owned());
    validate_login(&manager, "manager")?;
    let m = manager.v8_connection();
    let c = config.v8_connection();
    if manager.infobase.standalone.is_some() || !m.admits_snapshot_address(true) {
        return Err(invalid("manager_infobase requires a File address"));
    }
    if config.infobase.standalone.is_some() || !c.admits_snapshot_address(c.file_path().is_some()) {
        return Err(invalid("client requires File or Srvr/Ref"));
    }
    if crate::platform::connection::declared_parameters(&config.infobase.connection).is_some_and(
        |parts| {
            parts
                .iter()
                .any(|(k, _)| matches!(k.as_str(), "usr" | "pwd" | "locale"))
        },
    ) {
        return Err(invalid(
            "client connection must contain only the address; specify user and password separately",
        ));
    }
    let marker = |path: &str| filesystem_object_identity(&Path::new(path).join("1Cv8.1CD"));
    let path = m
        .file_path()
        .ok_or_else(|| invalid("manager requires a file address"))?;
    let mid = marker(path).map_err(|_| {
        invalid(&format!("manager_infobase unavailable; prepare it with --infobase {name} infobase create --empty"))
    })?;
    if let Some(path) = c.file_path() {
        let cid = marker(path).map_err(|_| invalid("client file infobase unavailable"))?;
        if !mid.reliable() || mid == cid {
            return Err(invalid(
                "manager and client must be distinct file infobases",
            ));
        }
    }
    Ok(Some(manager))
}

fn conflicts_with_manager(arg: &str) -> bool {
    use crate::domain::runner::launch_key_alias_matches;
    use crate::platform::secrets::{IDENTITY_FLAGS, SECRET_FLAGS};
    let reserved = [
        "f",
        "s",
        "ws",
        "ibname",
        "ibconnectionstring",
        "usr",
        "wa",
        "wa+",
        "wa-",
        "wsaut",
        "testclient",
        "c",
        "execute",
        "out",
    ];
    if reserved
        .iter()
        .chain(IDENTITY_FLAGS)
        .chain(SECRET_FLAGS)
        .any(|name| launch_key_alias_matches(arg, name))
    {
        return true;
    }
    if ["noproxy", "proxy"]
        .iter()
        .any(|name| launch_key_alias_matches(arg, name))
    {
        return false;
    }
    // /Nuser, /Psecret, /Fpath and /Shost\base are valid attached values.
    let key = arg.trim_start();
    key.starts_with(['/', '-'])
        && key
            .trim_start_matches(['/', '-'])
            .starts_with(['n', 'N', 'p', 'P', 'f', 'F', 's', 'S'])
}

fn validate_login(config: &AppConfig, role: &str) -> Result<(), AppError> {
    if config
        .infobase
        .password
        .as_deref()
        .is_some_and(|p| !p.is_empty())
        && config
            .infobase
            .user
            .as_deref()
            .is_none_or(|u| u.trim().is_empty())
    {
        return Err(invalid(&format!(
            "{role} password requires a non-empty user"
        )));
    }
    Ok(())
}

pub(crate) fn child_path() -> Result<Option<std::ffi::OsString>, AppError> {
    let original = std::env::var_os("PATH").unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut entries = std::env::split_paths(&original).collect::<Vec<_>>();
    let length = |v: &std::ffi::OsStr| v.to_string_lossy().encode_utf16().count();
    let old = length(&original);
    let mut short = None;
    if old > 8191 {
        entries.retain(|p| seen.insert(p.as_os_str().to_owned()));
        let value = std::env::join_paths(&entries)
            .map_err(|_| invalid("invalid PATH for Vanessa manager"))?;
        if length(&value) > 8191 {
            return Err(invalid(&format!(
                "PATH length {old} exceeds cmd.exe limit 8191 even after deduplication"
            )));
        }
        short = Some(value);
    }
    if !entries.iter().any(|p| p.join("chcp.com").is_file()) {
        return Err(invalid(&format!("chcp.com unavailable in manager PATH (original length {old}); include Windows System32")));
    }
    Ok(short)
}

fn bat_value(field: &str, value: &str) -> Result<String, AppError> {
    if value.chars().any(char::is_control)
        || (value.contains('"') && value.contains(['&', '|', '^', '<', '>', '(', ')']))
    {
        return Err(invalid(&format!("unsafe characters in client {field}")));
    }
    Ok(value.replace('"', "\"\"").replace('%', "%%"))
}

pub(crate) fn add_client(config: &AppConfig, obj: &mut Map<String, Value>) -> Result<(), AppError> {
    validate_login(config, "client")?;
    let c = config.v8_connection();
    let address = if let Some(path) = c.file_path() {
        format!("File=\"{}\";", bat_value("File", path)?)
    } else {
        let (server, reference) = c
            .cluster_address()
            .ok_or_else(|| invalid("client address unavailable"))?;
        format!(
            "Srvr=\"{}\";Ref=\"{}\";",
            bat_value("Srvr", &server)?,
            bat_value("Ref", &reference)?
        )
    };
    let mut args = Vec::new();
    for (key, field, value) in [("N", "user", c.user), ("P", "password", c.password)] {
        if let Some(value) = value.filter(|s| !s.is_empty()) {
            args.push(format!("/{key}\"{}\"", bat_value(field, &value)?));
        }
    }
    let row = serde_json::json!({
        "Имя": "v8-runner",
        "ТипКлиента": "Тонкий",
        "ИмяКомпьютера": crate::support::authority::LOCALHOST,
        "ПутьКИнфобазе": address,
        "ДопПараметры": args.join(" "),
        "АктивизироватьСтроку": true
    });
    append(obj, row)
}

fn append(obj: &mut Map<String, Value>, row: Value) -> Result<(), AppError> {
    let mut target = "КлиентыТестирования".to_string();
    for (primary, alias) in [
        ("ДанныеКлиентовТестирования", "datatestclients"),
        ("КлиентыТестирования", "testclienttable"),
    ] {
        let mut matching = obj.keys().filter(|key| {
            key.to_lowercase() == primary.to_lowercase() || key.eq_ignore_ascii_case(alias)
        });
        let Some(key) = matching.next() else { continue };
        if matching.next().is_some() {
            return Err(invalid("duplicate Vanessa client table aliases"));
        }
        let rows = obj[key]
            .as_array()
            .ok_or_else(|| invalid("Vanessa client table must be an array"))?;
        for item in rows {
            let fields = item
                .as_object()
                .ok_or_else(|| invalid("invalid Vanessa client profile"))?;
            if fields.iter().any(|(k, v)| {
                matches!(
                    k.to_lowercase().as_str(),
                    "имя" | "синоним" | "name" | "synonym" | "alias"
                ) && v
                    .as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("v8-runner"))
            }) {
                return Err(invalid(
                    "Vanessa client name or alias v8-runner is already in use",
                ));
            }
        }
        if alias == "testclienttable" {
            target = key.clone();
        }
    }
    obj.entry(target)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| invalid("invalid client table"))?
        .push(row);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn va_manager_keeps_named_clients_and_rejects_collisions() {
        let mut profiles = json!({"other":1,"КлиентыТестирования":[{"Имя":"Existing"}],"datatestclients":[{"Имя":"QA"}]});
        let obj = profiles.as_object_mut().unwrap();
        let row = json!({"Имя":"v8-runner","АктивизироватьСтроку":true});
        append(obj, row.clone()).unwrap();
        assert_eq!(obj["КлиентыТестирования"], json!([{"Имя":"Existing"},row]));
        assert_eq!(obj["other"], 1);
        assert!(append(obj, row.clone()).is_err());
        for mut bad in [
            json!({"testclienttable":[],"КлиентыТестирования":[]}),
            json!({"datatestclients":[{"Синоним":"V8-Runner"}]}),
            json!({"КлиентыТестирования":"opaque"}),
        ] {
            assert!(append(bad.as_object_mut().unwrap(), row.clone()).is_err());
        }
    }
    #[test]
    fn va_manager_keeps_compatible_launch_keys() {
        for key in [
            "/NoProxy",
            "/Lru",
            "/L",
            "ru",
            "/VLru_RU",
            "/DisableStartupMessages",
            "/TESTMANAGER",
        ] {
            assert!(!conflicts_with_manager(key), "{key}");
        }
        for key in [
            "/AccessToken=marker",
            "/AccessToken",
            "/Fother",
            "-Sserver\\ref",
            "/IBConnectionString=other",
            "/Nuser",
            "/Pwd",
            "/Psecret",
            "-wa+",
            "/WA-",
            "/UC",
            "/Execute",
            "/TESTCLIENT",
            "/Out",
        ] {
            assert!(conflicts_with_manager(key), "{key}");
        }
    }

    #[test]
    fn va_manager_names_invalid_fields_without_echoing_values() {
        for field in ["File", "Srvr", "Ref", "user", "password"] {
            let error = bat_value(field, "hidden\"&").unwrap_err().to_string();
            assert!(error.contains(field) && !error.contains("hidden"));
        }
    }

    #[test]
    fn va_manager_quotes_only_generated_bat_values() {
        assert_eq!(bat_value("user", "Логин %\"x").unwrap(), "Логин %%\"\"x");
        for bad in ["\r\n", "a\"&b", "a\0b"] {
            assert!(bat_value("password", bad).is_err());
        }
    }
}
