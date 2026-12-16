//! Darwin process inventory. Read argv only for a matching process, never its environment.
use super::{process_facts, ProcessInspectionError as Error, ProcessRow};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

fn pids() -> Result<Vec<i32>, Error> {
    let mut ids = vec![0i32; 65536];
    // SAFETY: proc_listallpids writes at most the supplied number of bytes, returning a PID count.
    let count = unsafe {
        libc::proc_listallpids(
            ids.as_mut_ptr().cast(),
            std::mem::size_of_val(ids.as_slice()) as i32,
        )
    };
    let count = usize::try_from(count)
        .ok()
        .filter(|n| *n > 0 && *n < ids.len())
        .ok_or(Error::Inventory)?;
    ids.truncate(count);
    Ok(ids)
}

// KERN_PROCARGS2 begins with argc, the executable path and padding, then NUL-terminated argv.
fn parse_args(bytes: &[u8]) -> Option<Vec<&OsStr>> {
    let (argc, data) = bytes.split_first_chunk::<4>()?;
    let argc = usize::try_from(i32::from_ne_bytes(*argc)).ok()?;
    let mut offset = data.iter().position(|b| *b == 0)?;
    offset += data[offset..].iter().position(|b| *b != 0)?;
    let mut data = &data[offset..];
    if argc == 0 || argc > data.len() {
        return None;
    }
    let mut argv = Vec::new();
    for _ in 0..argc {
        let end = data.iter().position(|b| *b == 0)?;
        argv.push(OsStr::from_bytes(&data[..end]));
        data = &data[end + 1..];
    }
    Some(argv)
}

pub(in crate::platform) fn with_args<T>(
    pid: u32,
    inspect: impl FnOnce(&[&OsStr]) -> Option<T>,
) -> Option<T> {
    let mut mib = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        i32::try_from(pid).ok()?,
    ];
    // SAFETY: sysconf has no pointer arguments.
    let mut size = usize::try_from(unsafe { libc::sysconf(libc::_SC_ARG_MAX) }).ok()?;
    let mut bytes = vec![0u8; size];
    // SAFETY: mib has three integers, bytes owns size writable bytes, no new value is passed.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            bytes.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    inspect(&parse_args(bytes.get(..size)?)?)
}

fn visit(
    images: &[&str],
    cancelled: impl Fn() -> bool,
    mut inspect: impl FnMut(u32, u32, &[&OsStr]) -> Option<bool>,
) -> Result<Option<u32>, Error> {
    let mut unknown = None;
    for raw in pids()? {
        if raw <= 0 {
            continue;
        }
        if cancelled() {
            return Ok(None);
        }
        let pid = raw as u32;
        // SAFETY: proc_bsdshortinfo contains only integer fields. The kernel fills exactly size bytes.
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as i32;
        // SAFETY: info is writable and the kernel receives its exact size.
        let written = unsafe {
            libc::proc_pidinfo(
                raw,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        if written != size {
            if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                || crate::support::machine::process_definitely_gone(pid)
            {
                continue;
            }
            return Err(Error::Inventory);
        }
        let name = info.pbsi_comm.map(|c| c as u8);
        let name = name.split(|b| *b == 0).next().unwrap_or_default();
        if !images
            .iter()
            .any(|image| name.eq_ignore_ascii_case(image.as_bytes()))
        {
            continue;
        }
        let found = process_facts(pid).and_then(|before| {
            if !images.contains(&before.image.as_str()) {
                return None;
            }
            let answer = with_args(pid, |args| inspect(pid, info.pbsi_ppid, args))?;
            (process_facts(pid)? == before).then_some(answer)
        });
        match found {
            Some(true) => return Ok(Some(pid)),
            Some(false) => {}
            None if crate::support::machine::process_definitely_gone(pid) => {}
            None => unknown = Some(pid),
        }
    }
    unknown.map_or(Ok(None), |pid| Err(Error::Process(pid)))
}

pub(super) fn first(
    image: &str,
    cancelled: impl Fn() -> bool,
    matches: impl Fn(&[&OsStr]) -> Option<bool>,
) -> Result<Option<u32>, Error> {
    visit(&[image], cancelled, |_, _, args| matches(args))
}

pub(super) fn processes(images: &[&str]) -> Option<Vec<ProcessRow>> {
    let mut rows = Vec::new();
    visit(
        images,
        || false,
        |pid, parent, args| {
            let command = args
                .iter()
                .map(|arg| arg.to_str())
                .collect::<Option<Vec<_>>>()?
                .join("\0");
            rows.push(ProcessRow {
                pid,
                parent,
                command,
            });
            Some(false)
        },
    )
    .ok()?;
    Some(rows)
}

pub(super) fn listening_pid(port: u16) -> Option<u32> {
    if !super::port_answers(port) {
        return None;
    }
    pids()
        .ok()?
        .into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .find(|pid| super::macos_listener::owns_port(*pid, port))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arguments_preserve_spaces_empty_values_and_stop_before_environment() {
        let bytes = b"\x03\0\0\0/path/ibsrv\0\0ibsrv\0--db-path=/my base\0\0ENV=private\0";
        assert_eq!(
            parse_args(bytes).unwrap(),
            ["ibsrv", "--db-path=/my base", ""]
        );
        assert!(parse_args(b"\x02\0\0\0ibsrv\0ibsrv\0partial").is_none());
        assert!(parse_args(b"\xff\xff\xff\xff").is_none());
    }
}
