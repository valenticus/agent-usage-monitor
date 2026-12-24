//! Locating the programs AUM starts.
//!
//! * Windows utilities (`cmd.exe`, `powershell.exe`, `taskkill.exe`) are
//!   started from the system directory by absolute path. A bare name would be
//!   searched in the application directory first, so a file planted next to a
//!   portable copy could run instead. If the system directory cannot be read,
//!   the lookup **fails**; there is no fallback to a bare name.
//! * Provider CLIs are found on `PATH`, using absolute `PATH` entries only and
//!   never the current directory.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// `CREATE_NO_WINDOW` process creation flag (`winbase.h`).
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Observe an owned child exiting without reaping its process-group leader.
#[cfg(target_os = "macos")]
pub async fn observe_macos_child_exit(child: &mut tokio::process::Child) -> std::io::Result<()> {
    let id = child
        .id()
        .ok_or_else(|| std::io::Error::from_raw_os_error(libc::ECHILD))?;
    while !macos_child_has_exited(id)? {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn macos_child_has_exited(id: u32) -> std::io::Result<bool> {
    loop {
        // SAFETY: the kernel writes a siginfo_t into the provided buffer.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid only observes our children, and info is writable.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                id,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // SAFETY: info is initialized. A zero PID means no exit is ready.
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Signal an owned group before reaping its leader. The command must have
/// been spawned with process_group(0), and no other code may wait on the child.
#[cfg(target_os = "macos")]
pub async fn finish_macos_process_group(
    child: &mut tokio::process::Child,
) -> std::io::Result<std::process::ExitStatus> {
    if let Some(id) = child.id() {
        let exited = macos_child_has_exited(id)?;
        // SAFETY: the unreaped child reserves this PID. Its dedicated group
        // was created at spawn, and nobody else can reap the leader here.
        let result = unsafe { libc::kill(-(id as libc::pid_t), libc::SIGKILL) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if !exited || error.raw_os_error() != Some(libc::ESRCH) {
                eprintln!("PROCESS: could not signal provider group {id}: {error}");
                child.start_kill()?;
            }
        }
    }
    child.wait().await
}

/// Terminates `child` and its spawned process tree without falling back to a
/// bare `taskkill.exe` lookup on Windows.
pub async fn terminate_child_tree(
    pid: Option<u32>,
    child: &mut tokio::process::Child,
) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let _ = pid;
        finish_macos_process_group(child).await?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        #[cfg(windows)]
        if let Some(pid) = pid {
            use std::os::windows::process::CommandExt;
            use std::process::Stdio;
            if let Ok(taskkill) = system_tool_path("taskkill.exe") {
                let mut command = tokio::process::Command::new(taskkill);
                command
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .as_std_mut()
                    .creation_flags(CREATE_NO_WINDOW);
                let _ = command.status().await;
            }
        }
        #[cfg(unix)]
        if let Some(pid) = pid {
            // SAFETY: signals the process group for an owned unreaped child.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = child.kill().await;
        child.wait().await?;
        Ok(())
    }
}

/// Absolute path of a Windows utility below the system directory (for example
/// `cmd.exe` or `WindowsPowerShell\v1.0\powershell.exe`). In a 64-bit process
/// this is the native `System32`. Errors when the system directory cannot be
/// determined or `relative` is not a plain relative path.
#[cfg(windows)]
pub fn system_tool_path(relative: &str) -> Result<PathBuf, String> {
    static SYSTEM_DIRECTORY: std::sync::OnceLock<Result<PathBuf, String>> =
        std::sync::OnceLock::new();
    let directory = SYSTEM_DIRECTORY.get_or_init(|| {
        read_system_directory(|buffer| {
            use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
            // SAFETY: the pointer and length describe `buffer` exactly (a
            // zero-length query with a dangling pointer only returns the size).
            unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) }
        })
    });
    join_tool(directory.as_ref().map_err(Clone::clone)?, relative)
}

#[cfg(not(windows))]
pub fn system_tool_path(relative: &str) -> Result<PathBuf, String> {
    Err(format!(
        "{relative}: Windows system utilities are unavailable"
    ))
}

#[cfg(any(windows, test))]
fn join_tool(directory: &Path, relative: &str) -> Result<PathBuf, String> {
    let tool = Path::new(relative);
    if relative.is_empty()
        || tool.is_absolute()
        || tool
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(format!("invalid system utility name: {relative}"));
    }
    Ok(directory.join(tool))
}

/// Reads a directory through a `GetSystemDirectoryW`-style call: it returns
/// the length without the terminating NUL when the buffer is large enough,
/// the required size including the NUL when it is too small, and 0 on error.
/// Grows the buffer as needed (long paths included) and requires an absolute
/// result.
#[cfg(any(windows, test))]
fn read_system_directory(mut query: impl FnMut(&mut [u16]) -> u32) -> Result<PathBuf, String> {
    let mut buffer: Vec<u16> = vec![0; 260];
    for _ in 0..4 {
        let length = query(&mut buffer) as usize;
        if length == 0 {
            return Err("GetSystemDirectoryW failed".into());
        }
        if length < buffer.len() {
            let path =
                PathBuf::from(String::from_utf16(&buffer[..length]).map_err(|_| {
                    "GetSystemDirectoryW returned an invalid UTF-16 path".to_string()
                })?);
            if !path.is_absolute() {
                return Err(format!("system directory is not absolute: {path:?}"));
            }
            return Ok(path);
        }
        if length > 32_768 {
            return Err("system directory path is too long".into());
        }
        buffer = vec![0; length];
    }
    Err("system directory length kept changing".into())
}

/// `cmd.exe` arguments that run one batch file (an npm `.cmd` shim) by its
/// absolute path: `/D` (no AutoRun), `/V:OFF` (no `!` expansion),
/// `/S /C ""<path>" <args>"`. Pass the result with `raw_arg`: Rust's argument
/// quoting is not cmd.exe's. With `/S` cmd strips only the outer quotes, so the
/// path stays quoted and `& | < > ^ ( )` in it are literal. `%` is still
/// expanded inside quotes and `"` cannot be quoted, so paths containing them
/// (or control characters) are refused. Arguments must be plain tokens
/// (letters, digits, `-`, `/`, `:`, `.`, `_`).
#[cfg(windows)]
pub fn cmd_shim_command_line(path: &Path, arguments: &[&str]) -> Result<String, String> {
    if !path.is_absolute() {
        return Err(format!("shim path is not absolute: {}", path.display()));
    }
    let text = path.to_str().ok_or("shim path is not valid Unicode")?;
    if text
        .chars()
        .any(|character| matches!(character, '%' | '"') || character.is_control())
    {
        return Err(format!(
            "shim path contains characters cmd.exe cannot pass safely: {text}"
        ));
    }
    if let Some(argument) = arguments.iter().find(|argument| {
        argument.is_empty()
            || !argument.chars().all(|character| {
                character.is_ascii_alphanumeric()
                    || matches!(character, '-' | '/' | ':' | '.' | '_')
            })
    }) {
        return Err(format!("unsafe shim argument: {argument:?}"));
    }
    Ok(format!(
        "/D /V:OFF /S /C \"\"{text}\" {}\"",
        arguments.join(" ")
    ))
}

/// Finds a CLI on the process `PATH`; see [`resolve_cli_in`].
pub fn resolve_cli_executable(name: &str) -> Option<PathBuf> {
    resolve_cli_in(&std::env::var_os("PATH")?, name)
}

/// Finds `<name>.exe`, then `<name>.cmd`, in each **absolute** directory of
/// `path_variable`, in order. Relative or empty entries (including `.`) are
/// skipped, so the current directory is never searched. Returns the absolute
/// path of the first regular file found.
pub fn resolve_cli_in(path_variable: &OsStr, name: &str) -> Option<PathBuf> {
    resolve_executable_in(Some(path_variable), name, false, false)
}

/// Resolves an explicit absolute executable path or searches absolute entries
/// of `path_variable` only (never CWD or relative entries).
pub(crate) fn resolve_executable_in(
    path_variable: Option<&OsStr>,
    name: &str,
    allow_ps1: bool,
    npm_codex_fallback: bool,
) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let candidate = Path::new(name);
    if candidate.components().count() > 1 {
        return (candidate.is_absolute() && candidate.is_file()).then(|| candidate.to_path_buf());
    }
    std::env::split_paths(path_variable?).find_map(|directory| {
        if !directory.is_absolute() {
            return None;
        }
        #[cfg(not(windows))]
        {
            let _ = (allow_ps1, npm_codex_fallback);
            let path = directory.join(name);
            path.is_file().then_some(path)
        }
        #[cfg(windows)]
        {
            let exe = directory.join(format!("{name}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
            let cmd = directory.join(format!("{name}.cmd"));
            if cmd.is_file() {
                if npm_codex_fallback && name == "codex" {
                    if let Some(native) = resolve_npm_codex_binary(&directory) {
                        return Some(native);
                    }
                }
                return Some(cmd);
            }
            if allow_ps1 {
                let ps1 = directory.join(format!("{name}.ps1"));
                if ps1.is_file() {
                    return Some(ps1);
                }
            }
            None
        }
    })
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn resolve_npm_codex_binary(npm_dir: &Path) -> Option<PathBuf> {
    let path = npm_dir.join(
        "node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe",
    );
    path.is_file().then_some(path)
}

#[cfg(all(windows, target_arch = "aarch64"))]
fn resolve_npm_codex_binary(npm_dir: &Path) -> Option<PathBuf> {
    let path = npm_dir.join(
        "node_modules/@openai/codex/node_modules/@openai/codex-win32-arm64/vendor/aarch64-pc-windows-msvc/bin/codex.exe",
    );
    path.is_file().then_some(path)
}

#[cfg(all(windows, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
fn resolve_npm_codex_binary(_npm_dir: &Path) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fake `GetSystemDirectoryW` backed by `value`.
    fn fake(value: &'static str) -> impl FnMut(&mut [u16]) -> u32 {
        move |buffer| {
            let units: Vec<u16> = value.encode_utf16().collect();
            if units.len() < buffer.len() {
                buffer[..units.len()].copy_from_slice(&units);
                buffer[units.len()] = 0;
                units.len() as u32
            } else {
                units.len() as u32 + 1
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn system_directory_is_read_and_long_paths_grow_the_buffer() {
        assert_eq!(
            read_system_directory(fake(r"C:\Windows\system32")).unwrap(),
            PathBuf::from(r"C:\Windows\system32")
        );
        // Exactly at and beyond the initial 260-unit buffer.
        let at_limit: &'static str = Box::leak(format!(r"C:\{}", "a".repeat(257)).into_boxed_str());
        assert_eq!(at_limit.len(), 260);
        assert_eq!(
            read_system_directory(fake(at_limit)).unwrap(),
            PathBuf::from(at_limit)
        );
        let long: &'static str = Box::leak(format!(r"C:\{}", "b".repeat(600)).into_boxed_str());
        assert_eq!(
            read_system_directory(fake(long)).unwrap(),
            PathBuf::from(long)
        );
    }

    #[test]
    fn system_directory_failures_never_fall_back_to_a_bare_name() {
        assert!(read_system_directory(|_| 0).is_err());
        assert!(read_system_directory(fake(r"system32")).is_err());
        // A size that keeps growing (or is absurd) is rejected, not looped on.
        let mut size = 300;
        assert!(
            read_system_directory(|_| {
                size += 100;
                size
            })
            .is_err()
        );
        assert!(read_system_directory(|_| 70_000).is_err());
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn system_tool_paths_require_plain_relative_components() {
        #[cfg(windows)]
        let (directory, tool, traversal, absolute) = (
            r"C:\Windows\System32",
            "cmd.exe",
            r"..\cmd.exe",
            r"C:\cmd.exe",
        );
        #[cfg(unix)]
        let (directory, tool, traversal, absolute) = ("/usr/bin", "sh", "../sh", "/bin/sh");

        let directory = Path::new(directory);
        assert_eq!(join_tool(directory, tool).unwrap(), directory.join(tool));
        for invalid in ["", traversal, absolute] {
            assert!(join_tool(directory, invalid).is_err(), "{invalid:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn windows_system_utilities_are_unavailable() {
        assert_eq!(
            system_tool_path("cmd.exe").unwrap_err(),
            "cmd.exe: Windows system utilities are unavailable"
        );
    }

    #[cfg(windows)]
    #[test]
    fn system_tools_resolve_to_absolute_paths_in_the_system_directory() {
        for tool in ["cmd.exe", "taskkill.exe"] {
            let path = system_tool_path(tool).unwrap();
            assert!(path.is_absolute(), "{path:?}");
            assert!(path.is_file(), "{path:?}");
            assert!(
                path.to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(&format!(r"\system32\{tool}")),
                "{path:?}"
            );
        }
        let powershell = system_tool_path(r"WindowsPowerShell\v1.0\powershell.exe").unwrap();
        assert!(powershell.is_absolute());
    }

    #[cfg(windows)]
    #[test]
    fn cmd_shim_command_line_quotes_paths_and_refuses_unsafe_input() {
        let args = ["app-server", "--listen", "stdio://"];
        assert_eq!(
            cmd_shim_command_line(Path::new(r"C:\npm (x86) & co ^ !\codex.cmd"), &args).unwrap(),
            r#"/D /V:OFF /S /C ""C:\npm (x86) & co ^ !\codex.cmd" app-server --listen stdio://""#
        );
        // Not absolute, `%` (expanded even inside quotes), `"`, control characters.
        for path in [
            r"npm\codex.cmd",
            r"C:\100%\codex.cmd",
            r"C:\%PATH%\codex.cmd",
            "C:\\a\"b\\codex.cmd",
            "C:\\a\nb\\codex.cmd",
        ] {
            assert!(
                cmd_shim_command_line(Path::new(path), &args).is_err(),
                "{path}"
            );
        }
        // Arguments must be plain tokens.
        for argument in ["", "a b", "a&b", "%x%", "a\"b", "a|b", "!x!", "a^b"] {
            assert!(
                cmd_shim_command_line(Path::new(r"C:\npm\codex.cmd"), &[argument]).is_err(),
                "{argument:?}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_cli_resolution_uses_the_plain_name_in_absolute_path_entries_only() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first bin ünï");
        let second = root.path().join("second (x86) & co");
        std::fs::create_dir_all(first.join("claude")).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("claude"), b"").unwrap();
        std::fs::write(second.join("claude.exe"), b"").unwrap();
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();

        // A directory of that name is skipped; Windows extensions mean nothing.
        assert_eq!(
            resolve_cli_in(&path(&[&first, &second]), "claude"),
            Some(second.join("claude"))
        );
        assert_eq!(resolve_cli_in(&path(&[&first]), "claude"), None);
        // Relative entries are never searched.
        assert_eq!(
            resolve_cli_in(&path(&[Path::new("."), Path::new("bin")]), "claude"),
            None
        );
        assert_eq!(resolve_cli_in(&path(&[&second]), ""), None);
    }

    #[cfg(windows)]
    #[test]
    fn cli_resolution_uses_absolute_path_entries_only() {
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("native bin ünï");
        let shim_dir = root.path().join("npm (x86) & co");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&shim_dir).unwrap();
        std::fs::write(shim_dir.join("claude.cmd"), b"@echo off").unwrap();
        std::fs::write(exe_dir.join("claude.exe"), b"").unwrap();
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();

        // PATH order decides; .exe before .cmd within one directory.
        assert_eq!(
            resolve_cli_in(&path(&[&shim_dir, &exe_dir]), "claude"),
            Some(shim_dir.join("claude.cmd"))
        );
        assert_eq!(
            resolve_cli_in(&path(&[&exe_dir, &shim_dir]), "claude"),
            Some(exe_dir.join("claude.exe"))
        );
        // Relative entries (the current directory) are never searched, even
        // when a same-named program would be found there.
        let relative = std::env::join_paths([".", "", "relative-bin"]).unwrap();
        assert_eq!(resolve_cli_in(&relative, "claude"), None);
        // Absent from PATH.
        let empty = root.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(resolve_cli_in(&path(&[&empty]), "claude"), None);
        // Directories with the right name are not programs; names with
        // separators are rejected.
        std::fs::create_dir_all(empty.join("claude.exe")).unwrap();
        assert_eq!(resolve_cli_in(&path(&[&empty]), "claude"), None);
        assert_eq!(resolve_cli_in(&path(&[&exe_dir]), r"..\claude"), None);
    }
}
