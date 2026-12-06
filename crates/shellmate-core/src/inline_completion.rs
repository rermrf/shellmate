//! Bounds for opt-in AI suggestions. This is not a command execution policy.
use crate::platform::Shell;

pub const MAX_PREFIX: usize = 1024;
pub const MAX_COMMAND: usize = 2048;

/// Avoid automatically sending common credential-bearing inputs. Deliberately
/// conservative; this cannot recognize every secret a user could type.
pub fn eligible(prefix: &str) -> bool {
    eligible_for_shell(prefix, Shell::Posix)
}
pub fn eligible_for_shell(prefix: &str, shell: Shell) -> bool {
    if prefix.len() > MAX_PREFIX
        || prefix.chars().count() < 3
        || prefix.starts_with(char::is_whitespace)
        || prefix.chars().any(char::is_control)
        || !prefix.contains(' ')
    {
        return false;
    }
    let lower = prefix.to_ascii_lowercase();
    if [
        "password",
        "passwd",
        "token",
        "secret",
        "api_key",
        "api-key",
        "authorization",
        "bearer ",
        "private key",
        "sshpass",
        "sk-",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return false;
    }
    let first = prefix.split_whitespace().next().unwrap_or_default();
    if first.contains('=')
        || matches!(
            first,
            "mysql" | "mariadb" | "redis-cli" | "ssh-add" | "export" | "env"
        )
    {
        return false;
    }
    simple(prefix, false, shell)
}

/// Append-only, one shell command; reject control bytes, interpolation and
/// compound commands. Complete output is checked before any ghost is shown.
pub fn suffix(prefix: &str, command: &str) -> Option<String> {
    suffix_for_shell(prefix, command, Shell::Posix)
}
pub fn suffix_for_shell(prefix: &str, command: &str, shell: Shell) -> Option<String> {
    if !eligible_for_shell(prefix, shell)
        || command.len() > MAX_COMMAND
        || !command.starts_with(prefix)
        || !simple(command, true, shell)
    {
        return None;
    }
    let suffix = command.get(prefix.len()..)?;
    (!suffix.is_empty() && !suffix.trim().is_empty()).then(|| suffix.to_string())
}
fn simple(command: &str, closed: bool, shell: Shell) -> bool {
    let mut quote = None;
    let mut escaped = false;
    for c in command.chars() {
        if c.is_control() {
            return false;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if shell != Shell::Cmd && quote == Some('\'') {
            if c == '\'' {
                quote = None;
            }
            continue;
        }
        if shell == Shell::Posix && c == '\\' {
            escaped = true;
            continue;
        }
        if c == '"' {
            quote = if quote == Some('"') { None } else { Some('"') };
            continue;
        }
        if shell != Shell::Cmd && c == '\'' && quote.is_none() {
            quote = Some('\'');
            continue;
        }
        if matches!(c, '$' | '`' | '!') || (shell == Shell::Cmd && matches!(c, '%' | '^')) {
            return false;
        }
        if quote.is_none() && matches!(c, ';' | '|' | '&' | '<' | '>' | '(' | ')' | '{' | '}' | '#')
        {
            return false;
        }
    }
    !escaped && (!closed || quote.is_none())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn credentials_and_non_shell_input_never_become_automatic_context() {
        for input in [
            "git",
            " ls -l",
            "curl -H 'Authorization: abc'",
            "TOKEN=abc cmd",
            "export X=hidden",
            "mysql -pabc",
            "echo $(pwd)",
            "echo ok; ls",
            "echo `pwd`",
            "echo x\n",
            "curl --api-key abc",
            "sshpass -p abc",
        ] {
            assert!(!eligible(input), "{input}");
        }
        assert!(eligible("git log --"));
        assert!(eligible("find . -name 'REA"));
    }
    #[test]
    fn result_must_preserve_prefix_and_be_one_complete_command() {
        assert_eq!(
            suffix("git log --", "git log --oneline -5").as_deref(),
            Some("oneline -5")
        );
        for result in [
            "git status",
            "git log --oneline\n",
            "git log --oneline; rm x",
            "git log --oneline | head",
            "git log --format='unterminated",
            "git log --format=$(id)",
            "git log --\x1b[A",
        ] {
            assert!(suffix("git log --", result).is_none(), "{result}");
        }
        assert!(suffix("cat \"REA", "cat \"README 文档.md\"").is_some());
    }
}

#[cfg(test)]
mod windows_tests {
    use super::*;
    #[test]
    fn windows_paths_do_not_use_posix_escape_rules() {
        assert!(eligible_for_shell(r"Get-Item C:\", Shell::PowerShell));
        assert_eq!(suffix_for_shell(r"Get-Item C:\", r"Get-Item C:\Windows", Shell::PowerShell).as_deref(), Some("Windows"));
        assert!(suffix_for_shell("echo ok", r"echo ok\; Remove-Item x", Shell::PowerShell).is_none());
        assert!(suffix_for_shell("echo abc", "echo abc'&whoami'", Shell::Cmd).is_none());
        assert!(suffix_for_shell("echo abc", "echo abc%SECRET%", Shell::Cmd).is_none());
        assert!(suffix_for_shell("Get-Item ", "Get-Item 'it''s a file'", Shell::PowerShell).is_some());
    }
}
