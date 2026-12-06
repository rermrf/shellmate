//! Captured Windows Docker endpoints and their literal command arguments.
use crate::{ContainerAccess, ContainerRuntime, commands::Command};

/// Only a named pipe on this machine belongs in the local monitor.
pub fn local_pipe(host: &str) -> bool {
    host.strip_prefix("npipe:////./pipe/").is_some_and(|name| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    })
}

/// Pin a command to the endpoint that supplied the displayed containers.
pub fn command(runtime: &ContainerRuntime, words: &Command) -> Result<Command, String> {
    let local = runtime.local.as_ref().ok_or("尚未确认本机 Docker 连接")?;
    if !local_pipe(&local.host)
        || runtime.access != ContainerAccess::User
        || words.argv()[0] != runtime.path
    {
        return Err("Docker 连接不可用，请刷新后重试".into());
    }
    Command::new(
        [runtime.path.clone(), "--host".into(), local.host.clone()]
            .into_iter()
            .chain(words.argv()[1..].iter().cloned()),
    )
    .map_err(|err| err.to_string())
}

/// The new local terminal is PowerShell. Quote every argument literally, including the executable.
/// The container-side command uses cmd for Windows containers and sh/bash for Linux containers.
pub fn terminal(runtime: &ContainerRuntime, id: &str) -> Option<String> {
    let local = runtime.local.as_ref()?;
    let mut words = super::exec_shell(&runtime.path, id).ok()?;
    match local.os.as_str() {
        "linux" => {}
        "windows" => {
            words = Command::new([runtime.path.as_str(), "exec", "-it", id, "cmd.exe"]).ok()?
        }
        _ => return None,
    }
    let words = command(runtime, &words).ok()?;
    let line = words
        .argv()
        .iter()
        .map(|word| format!("'{}'", word.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(" ");
    // This is a new terminal; clearing context overrides cannot affect the user's source terminal.
    Some(format!(
        "$env:DOCKER_CONTEXT=$null; $env:DOCKER_HOST=$null; $env:DOCKER_TLS=$null; $env:DOCKER_TLS_VERIFY=$null; & {line}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RuntimeKind, probe::LocalDocker};

    pub fn runtime() -> ContainerRuntime {
        ContainerRuntime {
            kind: RuntimeKind::Docker,
            path: r"C:\Program Files\Docker's 工具\docker.exe".into(),
            access: ContainerAccess::User,
            version: Some("29.1.0".into()),
            local: Some(LocalDocker {
                host: "npipe:////./pipe/dockerDesktopLinuxEngine".into(),
                os: "linux".into(),
                error: None,
            }),
        }
    }

    #[test]
    fn only_local_named_pipes_are_accepted() {
        for host in [
            "tcp://localhost:2375",
            "ssh://server",
            "npipe:////server/pipe/docker_engine",
            "npipe:////./pipe/",
            "npipe:////./pipe/a/b",
            "npipe:////./pipe/a\n",
            "npipe:////./pipe/a\0b",
        ] {
            assert!(!local_pipe(host), "{host:?}");
        }
        assert!(local_pipe("npipe:////./pipe/docker_engine"));
    }

    #[test]
    fn words_pin_the_endpoint_without_shell_quoting() {
        let runtime = runtime();
        let words = super::super::logs(&runtime.path, "web", true).unwrap();
        let result = command(&runtime, &words).unwrap();
        assert_eq!(
            &result.argv()[1..4],
            [
                "--host",
                "npipe:////./pipe/dockerDesktopLinuxEngine",
                "logs"
            ]
        );
        assert_eq!(result.argv()[0], runtime.path);
        let wrong = super::super::logs("docker", "web", true).unwrap();
        assert!(command(&runtime, &wrong).is_err());
    }

    #[test]
    fn interactive_shell_matches_container_os_and_quotes_windows_path() {
        let mut runtime = runtime();
        let linux = terminal(&runtime, "abc123").unwrap();
        assert!(linux.contains("& 'C:\\Program Files\\Docker''s 工具\\docker.exe' '--host'"));
        assert!(linux.contains("'abc123' 'sh' '-c'"));
        runtime.local.as_mut().unwrap().os = "windows".into();
        assert!(
            terminal(&runtime, "abc123")
                .unwrap()
                .ends_with("'abc123' 'cmd.exe'")
        );
        runtime.local.as_mut().unwrap().host = "ssh://remote".into();
        assert!(terminal(&runtime, "abc123").is_none());
    }
}
