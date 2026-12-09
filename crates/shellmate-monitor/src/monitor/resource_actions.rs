//! Resource actions capture the displayed engine and use their own command stream.
use super::*;
use crate::ContainerRuntime;
use crate::commands::{self, Plan};
use crate::docker::resources::Action;

impl Monitor {
    /// Identifies the connection shown when an operation or confirmation was opened.
    pub fn resource_generation(&self) -> u64 {
        lock(&self.inner.state).generation
    }

    /// Start a resource operation without a terminal or the short action timeout.
    /// The caller owns the returned stream and must keep it alive until completion.
    pub fn follow_resource_action(
        &self,
        generation: u64,
        runtime: &ContainerRuntime,
        action: &Action,
    ) -> Result<Follow, String> {
        let probe = self.probe().ok_or("Docker 连接不可用")?;
        if lock(&self.inner.state).closed
            || self.resource_generation() != generation
            || probe.usable_container_runtime() != Some(runtime)
        {
            return Err("Docker 连接已变化，请刷新后重试".into());
        }
        let tool = if self.inner.local {
            &runtime.path
        } else {
            runtime.kind.command()
        };
        let words = action
            .command(tool)
            .map_err(|_| "资源名称、地址或选项无效".to_string())?;
        let preflight = match action {
            Action::RemoveImage { id, reference } => Some((
                commands::Command::new([
                    tool, "image", "inspect", "--format", "{{.Id}}", reference,
                ])
                .map_err(|e| e.to_string())?,
                id.clone(),
            )),
            _ => None,
        };
        #[cfg(windows)]
        if self.inner.local {
            let runtime = runtime.clone();
            let timeout = self.inner.options.action_timeout;
            let (tx, events) = async_channel::bounded(1024);
            let task = self.inner.runtime.spawn(async move {
                if let Some((inspect, expected)) = preflight {
                    let valid =
                        crate::local_windows::docker::exec(&runtime, &inspect, timeout, 4096)
                            .await
                            .is_ok_and(|out| {
                                out.status.success()
                                    && !out.truncated
                                    && out.stdout_text().trim() == expected
                            });
                    if !valid {
                        let _ = tx
                            .send(FollowEvent::Ended("无法确认镜像引用，请刷新后重试".into()))
                            .await;
                        return;
                    }
                }
                let why = match crate::local_windows::docker::Stream::open(&runtime, &words, true) {
                    Ok(mut stream) => {
                        while let Some(line) = stream.next_line().await {
                            if tx.send(FollowEvent::Line(line)).await.is_err() {
                                return;
                            }
                        }
                        stream.finish().await
                    }
                    Err(err) => err.to_string(),
                };
                let _ = tx.send(FollowEvent::Ended(why)).await;
            });
            return Ok(Follow {
                events,
                _task: AbortOnDrop(task),
            });
        }
        let line = match commands::plan(&words, commands::container_privilege(runtime), &probe) {
            Plan::Exec { line } => line,
            Plan::Terminal { .. } => {
                return Err("当前连接需要交互式提权，请先为容器引擎配置可用权限".into());
            }
        };
        let command = if let Some((inspect, id)) = preflight {
            let inspect = if runtime.access == crate::ContainerAccess::Sudo {
                inspect.sudo_n()
            } else {
                inspect
            };
            format!(
                "actual=$({}); [ \"$actual\" = {} ] || {{ printf '%s\\n' '镜像引用已变化或无法读取，请刷新后重试'; exit 1; }}; {line}",
                inspect.line(),
                crate::quote::quote(&id).map_err(|e| e.to_string())?
            )
        } else {
            line
        };
        // SSH can end without an exit status. Only a unique completion marker proves success.
        let marker = format!("SHELLMATE_RESOURCE_DONE_{}", uuid::Uuid::new_v4().simple());
        let script = crate::script::sh_command(&format!(
            "( {command} ) 2>&1; result=$?; printf '\\n{marker}:%s\\n' \"$result\"; exit \"$result\""
        ));
        let source = pollers::follow(&self.inner, script);
        let (tx, events) = async_channel::bounded(1024);
        let task = self.inner.runtime.spawn(async move {
            // Capture the whole Follow so its abort guard lives as long as the receiver.
            let source = source;
            let mut status = None;
            while let Ok(event) = source.events.recv().await {
                match event {
                    FollowEvent::Line(line) => {
                        if let Some(code) = line.strip_prefix(&format!("{marker}:")) {
                            status = code.parse::<u32>().ok();
                        } else if tx.send(FollowEvent::Line(line)).await.is_err() {
                            return;
                        }
                    }
                    FollowEvent::Ended(why) => {
                        let _ = tx.send(FollowEvent::Ended(completion(status, why))).await;
                        return;
                    }
                }
            }
            let _ = tx
                .send(FollowEvent::Ended(
                    "执行通道已关闭，操作结果未知；请刷新确认".into(),
                ))
                .await;
        });
        Ok(Follow {
            events,
            _task: AbortOnDrop(task),
        })
    }
}

fn completion(status: Option<u32>, why: String) -> String {
    match status {
        Some(0) if why.is_empty() => String::new(),
        Some(code) if why.is_empty() => format!("操作失败，退出码 {code}"),
        _ if !why.is_empty() => why,
        _ => "连接已中断，操作结果未知；请刷新确认".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContainerRuntime;
    #[test]
    fn disconnected_stream_cannot_claim_success() {
        assert!(!completion(None, String::new()).is_empty());
        assert!(completion(Some(0), String::new()).is_empty());
        assert!(completion(Some(1), String::new()).contains("退出码 1"));
        assert_eq!(completion(Some(0), "断开".into()), "断开");
    }
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn local_resource_stream_checks_reference_and_preserves_output_and_status() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("engine with spaces");
        let calls = dir.path().join("calls");
        let script = format!(
            r##"#!/bin/sh
printf '%s\n' "$*" >> {}
case "$1 $2" in
  'image inspect') printf '%s\n' 'sha256:current' ;;
  'image pull') printf '%s\n' 'downloading'; printf '%s\n' 'progress on stderr' >&2 ;;
  'image rm') printf '%s\n' 'deleted' ;;
  'volume rm') printf '%s\n' 'volume is in use' >&2; exit 9 ;;
  'network create'|'network connect'|'network disconnect') printf '%s\n' 'network updated' ;;
  'network rm') printf '%s\n' 'network has active endpoints' >&2; exit 1 ;;
  'start container-id'|'stop container-id'|'restart container-id'|'rm container-id') printf '%s\n' 'container updated' ;;
esac
"##,
            crate::quote::quote(calls.to_str().unwrap()).unwrap()
        );
        std::fs::write(&cli, script).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let runtime = ContainerRuntime {
            local: None,
            path: cli.to_string_lossy().into(),
            kind: crate::RuntimeKind::Docker,
            access: crate::ContainerAccess::User,
            version: None,
        };
        let (tx, _) = async_channel::unbounded();
        let monitor = Monitor::local(Handle::current(), tx);
        let mut probe = Probe::unknown();
        probe.containers = vec![runtime.clone()];
        lock(&monitor.inner.state).probe = Some(Arc::new(probe));
        let generation = monitor.resource_generation();
        async fn collect(follow: Follow) -> (Vec<String>, String) {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut lines = Vec::new();
                loop {
                    match follow.events.recv().await.unwrap() {
                        FollowEvent::Line(line) => lines.push(line),
                        FollowEvent::Ended(why) => return (lines, why),
                    }
                }
            })
            .await
            .unwrap()
        }
        let (lines, why) = collect(
            monitor
                .follow_resource_action(generation, &runtime, &Action::Pull("app:latest".into()))
                .unwrap(),
        )
        .await;
        assert!(why.is_empty(), "{why}");
        assert!(lines.iter().any(|l| l == "downloading"));
        assert!(lines.iter().any(|l| l == "progress on stderr"));
        assert!(
            !lines
                .iter()
                .any(|l| l.starts_with("SHELLMATE_RESOURCE_DONE_"))
        );
        let (lines, why) = collect(
            monitor
                .follow_resource_action(
                    generation,
                    &runtime,
                    &Action::RemoveImage {
                        id: "sha256:old".into(),
                        reference: "app:latest".into(),
                    },
                )
                .unwrap(),
        )
        .await;
        assert!(!why.is_empty());
        assert!(lines.iter().any(|l| l.contains("镜像引用已变化")));
        assert!(
            !std::fs::read_to_string(&calls)
                .unwrap()
                .contains("image rm")
        );
        let (_, why) = collect(
            monitor
                .follow_resource_action(
                    generation,
                    &runtime,
                    &Action::RemoveImage {
                        id: "sha256:current".into(),
                        reference: "app:latest".into(),
                    },
                )
                .unwrap(),
        )
        .await;
        assert!(why.is_empty());
        let (lines, why) = collect(
            monitor
                .follow_resource_action(generation, &runtime, &Action::RemoveVolume("db".into()))
                .unwrap(),
        )
        .await;
        assert!(!why.is_empty());
        assert!(lines.iter().any(|l| l.contains("volume is in use")));
        for action in [
            Action::CreateNetwork(crate::docker::resources::NetworkCreate {
                name: "app-net".into(),
                ..Default::default()
            }),
            Action::ConnectNetwork {
                network: "net-id".into(),
                container: "container-id".into(),
            },
            Action::DisconnectNetwork {
                network: "net-id".into(),
                container: "container-id".into(),
            },
        ] {
            let (lines, why) = collect(
                monitor
                    .follow_resource_action(generation, &runtime, &action)
                    .unwrap(),
            )
            .await;
            assert!(why.is_empty(), "{why}");
            assert!(lines.iter().any(|l| l == "network updated"));
        }
        let (lines, why) = collect(
            monitor
                .follow_resource_action(
                    generation,
                    &runtime,
                    &Action::RemoveNetwork("net-id".into()),
                )
                .unwrap(),
        )
        .await;
        assert!(!why.is_empty());
        assert!(lines.iter().any(|l| l.contains("active endpoints")));
        for action in [
            commands::ContainerAction::Start,
            commands::ContainerAction::Stop,
            commands::ContainerAction::Restart,
            commands::ContainerAction::Remove,
        ] {
            let (lines, why) = collect(
                monitor
                    .follow_resource_action(
                        generation,
                        &runtime,
                        &Action::Container {
                            action,
                            id: "container-id".into(),
                        },
                    )
                    .unwrap(),
            )
            .await;
            assert!(why.is_empty(), "{why}");
            assert!(lines.iter().any(|l| l == "container updated"));
        }
        let calls = std::fs::read_to_string(calls).unwrap();
        assert!(calls.contains("network connect net-id container-id"));
        assert!(calls.contains("network disconnect net-id container-id"));
        assert!(!calls.contains("--force"));
        monitor.shutdown();
    }
}
