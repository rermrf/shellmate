//! Local OS conventions. Remote SSH paths and shells deliberately do not use these helpers.
use std::path::{Path, PathBuf};

pub fn data_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SHELLMATE_DATA_DIR") {
        return Some(path.into());
    }
    #[cfg(windows)]
    {
        Some(
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|p| p.join("AppData/Local")))?
                .join("Shellmate"),
        )
    }
    #[cfg(not(windows))]
    {
        Some(std::env::home_dir()?.join("Library/Application Support/Shellmate"))
    }
}
pub fn log_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SHELLMATE_LOG_DIR") {
        return Some(path.into());
    }
    #[cfg(windows)]
    {
        Some(data_dir()?.join("Logs"))
    }
    #[cfg(not(windows))]
    {
        Some(std::env::home_dir()?.join("Library/Logs/Shellmate"))
    }
}
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SHELLMATE_CACHE_DIR") {
        return Some(path.into());
    }
    #[cfg(windows)]
    {
        Some(data_dir()?.join("Cache/Updates"))
    }
    #[cfg(not(windows))]
    {
        Some(std::env::home_dir()?.join("Library/Caches/Shellmate/Updates"))
    }
}

/// # Safety
/// Both pointers must be valid and `out` writable for one `libc::tm`.
pub unsafe fn localtime_r(time: *const libc::time_t, out: *mut libc::tm) -> *mut libc::tm {
    #[cfg(unix)]
    {
        unsafe { libc::localtime_r(time, out) }
    }
    #[cfg(windows)]
    {
        if unsafe { libc::localtime_s(out, time) } == 0 {
            out
        } else {
            std::ptr::null_mut()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Posix,
    PowerShell,
    Cmd,
}
pub fn shell_kind(shell: &str) -> Shell {
    match shell
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(shell)
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
    {
        "pwsh" | "powershell" => Shell::PowerShell,
        "cmd" => Shell::Cmd,
        _ => Shell::Posix,
    }
}
pub fn default_shell() -> String {
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("PATH").and_then(|p| {
            std::env::split_paths(&p)
                .map(|p| p.join("pwsh.exe"))
                .find(|p| p.is_file())
        }) {
            return path.to_string_lossy().into_owned();
        }
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| "C:\\Windows".into());
        system
            .join("System32/WindowsPowerShell/v1.0/powershell.exe")
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/zsh".into())
    }
}
pub fn command_args(shell: &str, command: &str) -> Vec<String> {
    match shell_kind(shell) {
        Shell::PowerShell => vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            format!(
                "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $ErrorActionPreference='Stop'; {command}; if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }}"
            ),
        ],
        Shell::Cmd => vec!["/D".into(), "/S".into(), "/C".into(), command.into()],
        Shell::Posix => vec!["-c".into(), command.into()],
    }
}
pub fn shell_login(shell: &str, login: bool) -> bool {
    login && shell_kind(shell) == Shell::Posix
}

/// POSIX attributes for remote uploads; Windows permissions are not POSIX mode bits.
pub fn mode(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.mode()
    }
    #[cfg(windows)]
    {
        (if meta.is_dir() {
            0o040755
        } else if meta.is_symlink() {
            0o120777
        } else {
            0o100644
        }) & if meta.permissions().readonly() {
            !0o222
        } else {
            u32::MAX
        }
    }
}
pub fn mtime(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}
pub fn native_path(path: &Path) -> String {
    #[cfg(windows)]
    {
        path.to_string_lossy()
            .strip_prefix(r"\\?\UNC\")
            .map(|p| format!("//{p}"))
            .unwrap_or_else(|| {
                path.to_string_lossy()
                    .trim_start_matches(r"\\?\")
                    .to_owned()
            })
            .replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().into_owned()
    }
}

#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub use libc::{mktime, strftime, timegm};
#[cfg(windows)]
unsafe extern "C" {
    pub fn strftime(
        buffer: *mut libc::c_char,
        size: usize,
        format: *const libc::c_char,
        time: *const libc::tm,
    ) -> usize;
    #[link_name = "_mkgmtime64"]
    pub fn timegm(time: *mut libc::tm) -> i64;
    #[link_name = "_mktime64"]
    pub fn mktime(time: *mut libc::tm) -> i64;
}

/// Text/editor shortcuts follow the native modifier; terminal shortcuts preserve Ctrl+C/R.
pub fn shortcut(key: &'static str) -> &'static str {
    #[cfg(windows)]
    {
        match key {
            "cmd-a" => "ctrl-a",
            "cmd-c" => "ctrl-c",
            "cmd-down" => "ctrl-down",
            "cmd-enter" => "ctrl-enter",
            "cmd-h" => "ctrl-h",
            "cmd-left" => "ctrl-left",
            "cmd-right" => "ctrl-right",
            "cmd-s" => "ctrl-s",
            "cmd-shift-z" => "ctrl-shift-z",
            "cmd-up" => "ctrl-up",
            "cmd-v" => "ctrl-v",
            "cmd-x" => "ctrl-x",
            "cmd-z" => "ctrl-z",
            _ => key,
        }
    }
    #[cfg(not(windows))]
    {
        key
    }
}
pub fn terminal_shortcut(key: &'static str) -> &'static str {
    #[cfg(windows)]
    {
        match key {
            "alt-cmd-1" => "ctrl-alt-shift-1",
            "alt-cmd-2" => "ctrl-alt-shift-2",
            "alt-cmd-3" => "ctrl-alt-shift-3",
            "alt-cmd-4" => "ctrl-alt-shift-4",
            "alt-cmd-h" => "ctrl-alt-h",
            "cmd-+" => "ctrl-shift-+",
            "cmd-," => "ctrl-shift-,",
            "cmd--" => "ctrl-shift--",
            "cmd-/" => "ctrl-shift-/",
            "cmd-0" => "ctrl-shift-0",
            "cmd-=" => "ctrl-shift-=",
            "cmd-a" => "ctrl-shift-a",
            "cmd-c" => "ctrl-shift-c",
            "cmd-ctrl-s" => "ctrl-shift-s",
            "cmd-d" => "ctrl-shift-d",
            "cmd-end" => "ctrl-shift-end",
            "cmd-f" => "ctrl-shift-f",
            "cmd-g" => "ctrl-shift-g",
            "cmd-h" => "ctrl-shift-h",
            "cmd-home" => "ctrl-shift-home",
            "cmd-k" => "ctrl-shift-k",
            "cmd-m" => "ctrl-shift-m",
            "cmd-n" => "ctrl-shift-n",
            "cmd-q" => "ctrl-shift-q",
            "cmd-shift-[" => "ctrl-alt-shift-[",
            "cmd-shift-]" => "ctrl-alt-shift-]",
            "cmd-shift-g" => "ctrl-alt-shift-g",
            "cmd-shift-n" => "ctrl-alt-n",
            "cmd-shift-space" => "ctrl-alt-shift-space",
            "cmd-shift-t" => "ctrl-alt-t",
            "cmd-shift-w" => "alt-f4",
            "cmd-shift-z" => "ctrl-alt-shift-z",
            "cmd-t" => "ctrl-shift-t",
            "cmd-v" => "ctrl-shift-v",
            "cmd-w" => "ctrl-shift-w",
            "cmd-x" => "ctrl-shift-x",
            "cmd-y" => "ctrl-shift-y",
            "cmd-z" => "ctrl-shift-z",
            "ctrl-cmd-f" => "f11",
            _ => key,
        }
    }
    #[cfg(not(windows))]
    {
        key
    }
}
/// Whether a filename is an ordinary, portable Windows component (not a device or stream).
pub fn windows_name_supported(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_shell_commands_preserve_the_selected_dialect() {
        assert_eq!(
            shell_kind(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            Shell::PowerShell
        );
        assert!(!shell_login("powershell.exe", true));
        assert_eq!(
            command_args("cmd.exe", "echo hello"),
            ["/D", "/S", "/C", "echo hello"]
        );
        assert_eq!(
            command_args("/bin/zsh", "printf test"),
            ["-c", "printf test"]
        );
        assert!(
            command_args("pwsh.exe", "Get-Location")
                .last()
                .unwrap()
                .contains("Get-Location")
        );
    }
}
