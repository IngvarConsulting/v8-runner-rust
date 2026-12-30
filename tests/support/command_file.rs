//! Независимый разбор строки 1С в двойниках, которые тесты собирают через rustc.
use std::ffi::OsString;

pub fn read() -> Vec<OsString> {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    if !argv.first().is_some_and(|key| key == "/@") {
        return argv;
    }
    assert_eq!(argv.len(), 2, "unexpected arguments alongside /@");
    let file = std::fs::File::open(&argv[1]).expect("open /@");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
    let text = std::io::read_to_string(file).expect("UTF-8 command file");
    let mut chars = text
        .strip_prefix('\u{feff}')
        .expect("UTF-8 BOM")
        .chars()
        .peekable();
    let mut args = Vec::new();
    let mut value = String::new();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.next_if_eq(&'"').is_some() => value.push('"'),
            '"' => quoted = !quoted,
            ' ' if !quoted => args.push(std::mem::take(&mut value).into()),
            _ => value.push(ch),
        }
    }
    assert!(!quoted, "unterminated command-file argument");
    args.push(value.into());
    args
}
