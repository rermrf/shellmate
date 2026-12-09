//! Session-scoped shell startup files shared by local PTYs and SSH sessions.
//! User startup files are sourced, never rewritten. Scripts contain no user data.

pub const ZSH: &str = include_str!("shell_integration/zsh.zsh");
pub const BASH: &str = include_str!("shell_integration/bash.bash");
pub const ZSH_ENV: &str = include_str!("shell_integration/zshenv.zsh");
pub const BASH_RC: &str = include_str!("shell_integration/bashrc.bash");

/// Private startup directory, removed after startup or when its owner drops.
pub struct StartupFiles(std::path::PathBuf);
impl StartupFiles {
    pub fn create() -> std::io::Result<Self> {
        use std::io::Write;
        #[cfg(unix)]
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        let path = std::env::temp_dir().join(format!("shellmate-shell-{}", uuid::Uuid::new_v4()));
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(false);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&path)?;
        let files = Self(path);
        for (name, contents) in self::files() {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600);
            options
                .open(files.0.join(name))?
                .write_all(contents.as_bytes())?;
        }
        Ok(files)
    }
    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for StartupFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn files() -> Vec<(&'static str, String)> {
    let mut files = vec![
        (".zshenv", ZSH_ENV.into()),
        ("bashrc", BASH_RC.into()),
        ("powershell.ps1", include_str!("shell_integration/powershell.ps1").into()),
        ("zsh-integration", ZSH.into()),
        ("bash-integration", BASH.into()),
    ];
    for name in [".zprofile", ".zshrc", ".zlogin"] {
        let last = if name == ".zlogin" {
            "true"
        } else if name == ".zshrc" {
            "[[ ! -o login ]]"
        } else {
            "false"
        };
        // macOS /etc/zshrc runs before this overlay's .zshrc and derives
        // HISTFILE from the temporary ZDOTDIR. Repair only that derived default,
        // before the user's .zshrc can inspect or override it and before zsh
        // loads history. Custom files and disabled history remain user-owned.
        let history = if name == ".zshrc" {
            r#"if [[ ${HISTFILE-} == "$__sm_init_dir/.zsh_history" ]]; then
    HISTFILE="${ZDOTDIR:-$HOME}/.zsh_history"
fi
"#
        } else {
            ""
        };
        files.push((
            name,
            format!(
                r#"__sm_restore_zdotdir
{history}[[ -r "${{ZDOTDIR:-$HOME}}/{name}" ]] && source "${{ZDOTDIR:-$HOME}}/{name}"
__sm_save_zdotdir
if {last}; then
    source "$__sm_init_dir/zsh-integration"
    command rm -rf -- "$__sm_init_dir"
    unset __sm_init_dir
    unfunction __sm_restore_zdotdir __sm_save_zdotdir
else
    export ZDOTDIR="$__sm_init_dir"
fi
"#
            ),
        ));
    }
    files
}

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Read-only capability probe. Unsupported or restricted servers use normal shells.
pub const PROBE: &str =
    "/bin/sh -c 'case ${SHELL##*/} in zsh|bash) printf \"SHELLMATE_SHELL_V1\\n\";; esac'";

/// Bootstrap runs on an exec PTY, never through an already interactive prompt.
pub fn remote_command() -> String {
    let mut script = String::from(
        r#"case ${SHELL##*/} in zsh|bash) ;; *) exec "${SHELL:-/bin/sh}" -l;; esac
__sm_dir=$(umask 077; mktemp -d "${TMPDIR:-/tmp}/shellmate-shell.XXXXXXXX") || exec "$SHELL" -l
"#,
    );
    for (name, contents) in files() {
        script.push_str(&format!("printf '%s' {} > \"$__sm_dir/{name}\" || {{ rm -rf -- \"$__sm_dir\"; exec \"$SHELL\" -l; }}\n", quote(&contents)));
    }
    script.push_str(
        r#"export SHELLMATE_INIT_DIR="$__sm_dir"
export TERM_PROGRAM=Shellmate
case ${SHELL##*/} in
zsh)
    export SHELLMATE_ORIGINAL_ZDOTDIR_SET="${ZDOTDIR+x}" SHELLMATE_ORIGINAL_ZDOTDIR="${ZDOTDIR-}"
    export ZDOTDIR="$__sm_dir"
    exec "$SHELL" -l;;
bash)
    export SHELLMATE_LOGIN_SHELL=1
    exec "$SHELL" --rcfile "$__sm_dir/bashrc" -i;;
esac
"#,
    );
    format!("exec /bin/sh -c {}", quote(&script))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    #[test]
    fn startup_preserves_config_login_status_and_user_environment() {
        for shell in ["/bin/zsh", "/bin/bash"] {
            for login in [false, true] {
                let home = tempfile::tempdir().unwrap();
                let files = StartupFiles::create().unwrap();
                for name in [
                    ".zshenv",
                    ".zprofile",
                    ".zshrc",
                    ".zlogin",
                    ".bashrc",
                    ".bash_profile",
                    ".profile",
                ] {
                    std::fs::write(
                        home.path().join(name),
                        format!(
                            "printf '%s\\n' {name} >> \"$HOME/loaded\"\nPS1='custom prompt ❯ '\n"
                        ),
                    )
                    .unwrap();
                }
                // Prompt themes commonly use callbacks and overwrite PS1/PROMPT.
                if shell.ends_with("zsh") {
                    let mut rc = std::fs::OpenOptions::new()
                        .append(true)
                        .open(home.path().join(".zshrc"))
                        .unwrap();
                    writeln!(rc,"theme_prompt() {{ printf 'HOOK=%s\\n' \"$?\"; PROMPT='theme ❯ '; }}\nprecmd_functions=(theme_prompt)").unwrap();
                } else {
                    let name = if login { ".bash_profile" } else { ".bashrc" };
                    let mut rc = std::fs::OpenOptions::new()
                        .append(true)
                        .open(home.path().join(name))
                        .unwrap();
                    rc.write_all(
                        br#"theme_prompt() { printf 'HOOK=%s\n' "$?"; }
PROMPT_COMMAND=(theme_prompt 'PS1="theme prompt "')
"#,
                    )
                    .unwrap();
                }
                let mut command = Command::new(shell);
                command
                    .env_clear()
                    .env("HOME", home.path())
                    .env("PATH", "/usr/bin:/bin")
                    .env("TERM", "xterm-256color")
                    .env("LANG", "en_US.UTF-8")
                    .env("SHELLMATE_INIT_DIR", files.path())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                if shell.ends_with("zsh") {
                    command
                        .env("ZDOTDIR", files.path())
                        .env("SHELLMATE_ORIGINAL_ZDOTDIR_SET", "x")
                        .env("SHELLMATE_ORIGINAL_ZDOTDIR", home.path());
                    if login {
                        command.arg("-l");
                    }
                    command.arg("-i");
                } else {
                    command
                        .env("ENV", "original-env")
                        .env("SHELLMATE_LOGIN_SHELL", if login { "1" } else { "0" });
                    command
                        .arg("--rcfile")
                        .arg(files.path().join("bashrc"))
                        .arg("-i");
                }
                let mut child = command.spawn().unwrap();
                let input = if shell.ends_with("zsh") {
                    "printf 'ENV=%s\\n' \"$ZDOTDIR\"\nfalse\nprintf 'STATUS=%s\\n' \"$?\"\nexit\n"
                } else {
                    "printf 'ENV=%s\\n' \"$ENV\"\nshopt -q login_shell; printf 'LOGIN=%s\\n' \"$?\"\nfalse\nprintf 'STATUS=%s\\n' \"$?\"\nexit\n"
                };
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(input.as_bytes())
                    .unwrap();
                let output = child.wait_with_output().unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                let loaded =
                    std::fs::read_to_string(home.path().join("loaded")).unwrap_or_default();
                let expected = if shell.ends_with("zsh") {
                    if login {
                        ".zshenv\n.zprofile\n.zshrc\n.zlogin\n"
                    } else {
                        ".zshenv\n.zshrc\n"
                    }
                } else if login {
                    ".bash_profile\n"
                } else {
                    ".bashrc\n"
                };
                assert_eq!(loaded, expected, "{shell} login={login}: {stderr}");
                assert!(
                    stdout.contains("STATUS=1"),
                    "{shell} login={login}: {stdout} {stderr}"
                );
                if shell.ends_with("bash") {
                    assert!(stdout.contains("ENV=original-env"), "{stdout}");
                } else {
                    assert!(
                        stdout.contains(&format!("ENV={}", home.path().display())),
                        "{stdout}"
                    );
                }
                assert!(
                    stdout.contains("\x1b]133;C\x07"),
                    "preexec absent: {stdout} {stderr}"
                );
                assert!(
                    stdout.contains("\x1b]133;D;1\x07"),
                    "status marker absent: {stdout} {stderr}"
                );
                assert!(!files.path().exists(), "startup files must be cleaned");
            }
        }
    }
}
