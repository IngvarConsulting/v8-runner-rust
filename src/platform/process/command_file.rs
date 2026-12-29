//! Native command-file transport. Keep previews, diagnostics and receipts on the
//! original request. Only the actual spawn sees /@.
use super::IoKind;
use std::{
    borrow::Cow,
    io::{self, Write},
    process::Command,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::cleanup_entry;
#[cfg(windows)]
pub(super) use windows::CommandFile;
#[cfg(unix)]
pub(super) type CommandFile = std::fs::File;

fn encode(args: &[Cow<'_, str>], verbatim: &[usize]) -> io::Result<String> {
    let mut line = String::from("\u{feff}");
    for (i, arg) in args.iter().enumerate() {
        if arg.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "1C /@ cannot contain NUL",
            ));
        }
        if i != 0 {
            line.push(' ');
        }
        let address;
        let arg = if i > 0 && args[i - 1].eq_ignore_ascii_case("/IBConnectionString") {
            address = crate::platform::connection::quote_spaced_file(arg);
            &address
        } else {
            arg
        };
        if verbatim.contains(&i) {
            // /C has already been escaped by encode_launch_parameter.
            if cfg!(unix) && arg.contains(' ') {
                line.push('"');
                line.push_str(arg);
                line.push('"');
            } else {
                line.push_str(arg);
            }
        } else if arg.is_empty() || arg.contains([' ', '\t', '\r', '\n', '"']) {
            line.push_str(&crate::platform::connection::quote_1c_argument(arg));
        } else {
            line.push_str(arg);
        }
    }
    Ok(line)
}

pub(super) fn prepare(
    work: &std::path::Path,
    cmd: &mut Command,
    args: &[Cow<'_, str>],
    verbatim: &[usize],
    mode: IoKind,
) -> io::Result<CommandFile> {
    if work.as_os_str().is_empty() {
        return Err(io::Error::other(
            "missing workPath for private 1C command file",
        ));
    }
    let root = crate::support::temp::temp_root(work)?;
    let line = encode(args, verbatim)?;
    #[cfg(windows)]
    let result = windows::prepare(&root, cmd, args, mode, line.as_bytes());
    #[cfg(unix)]
    let result = {
        let _ = mode;
        anonymous(&root, cmd, line.as_bytes())
    };
    result.map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("cannot prepare private 1C command file: {e}"),
        )
    })
}

#[cfg(unix)]
fn anonymous(root: &std::path::Path, cmd: &mut Command, data: &[u8]) -> io::Result<CommandFile> {
    use std::io::Seek;
    use std::os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, PermissionsExt},
            process::CommandExt,
        },
    };
    // tempfile unlinks the name before the first secret is written.
    let mut file = tempfile::tempfile_in(root)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    let metadata = file.metadata()?;
    if metadata.nlink() != 0 || metadata.mode() & 0o777 != 0o600 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected an anonymous file with mode 0600",
        ));
    }
    file.write_all(data)?;
    file.rewind()?;
    let fd = file.as_raw_fd();
    let path = format!("/dev/fd/{fd}");
    std::fs::metadata(&path)?;
    cmd.arg("/@").arg(path);
    // SAFETY: the file is kept open through spawn. Clear CLOEXEC only in
    // this child, using an async-signal-safe syscall after fork.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{enterprise::encode_launch_parameter, secrets::has_credentials};

    #[test]
    fn credential_keys_select_protection_even_for_a_literal_mask() {
        for args in [
            vec!["/N", "Админ"],
            vec!["/P", "***"],
            vec!["/Proxy -PSrv host -PPwd secret"],
            vec!["/IBConnectionString", "File=\"a b\";Pwd=\"p;q\";"],
            vec!["CREATEINFOBASE", "Srvr=s;DBPwd=secret;"],
            vec!["/WS", "https://user:pass@host/base"],
        ] {
            assert!(has_credentials(
                &args.into_iter().map(String::from).collect::<Vec<_>>()
            ));
        }
        assert!(!has_credentials(&[
            "DESIGNER".into(),
            "/F".into(),
            "base".into(),
            "/DumpCfg".into(),
            "main.cf".into()
        ]));
    }

    #[test]
    fn command_file_quotes_the_address_and_encodes_c_only_once() {
        let value = encode_launch_parameter("a \"b\" /Execute file");
        let args = [
            "ENTERPRISE",
            "/IBConnectionString",
            "File=Путь базы;",
            "/N",
            "Иван \"А\"",
            "/P",
            "",
            "/C",
            &value,
        ]
        .map(Cow::Borrowed);
        assert_eq!(
            encode(&args, &[8]).unwrap(),
            concat!(
                "\u{feff}",
                r#"ENTERPRISE /IBConnectionString "File=""Путь базы"";" /N "Иван ""А""" /P "" /C "a ""b"" /Execute file""#
            )
        );
    }

    #[test]
    fn a_private_file_failure_never_dispatches_plain_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("unusable");
        std::fs::write(&work, b"not a directory").unwrap();
        let mut cmd = Command::new("1cv8");
        assert!(prepare(
            &work,
            &mut cmd,
            &["/P".into(), "secret".into()],
            &[],
            IoKind::Captured
        )
        .is_err());
        assert_eq!(cmd.get_args().count(), 0);
    }

    #[test]
    fn only_the_command_file_reaches_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("1cv8");
        let file = prepare(
            dir.path(),
            &mut cmd,
            &["DESIGNER".into(), "/P".into(), "private".into()],
            &[],
            IoKind::Captured,
        )
        .unwrap();
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "/@");
        let path = std::path::PathBuf::from(args[1]);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\u{feff}DESIGNER /P private"
        );
        drop(file);
        #[cfg(windows)]
        assert!(!path.exists());
    }
}
