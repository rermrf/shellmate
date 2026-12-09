//! Container mutations share busy state across every panel on the same engine.
use super::*;
use gpui::Task;
use shellmate_monitor::FollowEvent;
use shellmate_monitor::docker::resources::Action;
use shellmate_monitor::docker::{Container, ContainerState};
use std::collections::HashMap;

#[derive(Default)]
pub(in crate::workspace) struct ContainerJobs {
    pub busy: HashMap<String, &'static str>,
    tasks: HashMap<u64, Task<()>>,
    next: u64,
}
#[derive(Clone)]
struct Selection {
    generation: u64,
    runtime: ContainerRuntime,
    action: ContainerAction,
    targets: Vec<Container>,
    label: String,
}
pub(crate) fn applicable(action: ContainerAction, c: &Container) -> bool {
    match action {
        ContainerAction::Start => {
            matches!(c.state, ContainerState::Exited | ContainerState::Created)
        }
        ContainerAction::Restart => c.state == ContainerState::Running,
        ContainerAction::Stop => c.state.is_running(),
        ContainerAction::Remove => !matches!(c.state, ContainerState::Other(_)),
    }
}
fn busy_label(action: ContainerAction) -> &'static str {
    match action {
        ContainerAction::Start => "正在启动…",
        ContainerAction::Stop => "正在停止…",
        ContainerAction::Restart => "正在重启…",
        ContainerAction::Remove => "正在删除…",
    }
}
fn action_label(action: ContainerAction) -> &'static str {
    match action {
        ContainerAction::Start => "启动",
        ContainerAction::Stop => "停止",
        ContainerAction::Restart => "重启",
        ContainerAction::Remove => "删除",
    }
}
fn steps(action: ContainerAction, running: bool) -> Vec<ContainerAction> {
    if action == ContainerAction::Remove && running {
        vec![ContainerAction::Stop, ContainerAction::Remove]
    } else {
        vec![action]
    }
}
fn validate_selection(
    selection: &Selection,
    view: &shellmate_monitor::docker::DockerView,
    busy: &HashMap<String, &'static str>,
) -> Result<(), String> {
    if view.error.is_some() {
        return Err("容器列表读取失败，请刷新后重试".into());
    }
    for target in &selection.targets {
        let current = view
            .containers
            .iter()
            .find(|c| c.id == target.id)
            .ok_or_else(|| format!("容器 {} 已变化，请刷新后重试", target.name))?;
        if current.project != target.project || !applicable(selection.action, current) {
            return Err(format!(
                "容器 {} 状态或分组已变化，请刷新后重试",
                target.name
            ));
        }
        if busy.contains_key(&target.id) {
            return Err(format!("容器 {} 正在执行操作", target.name));
        }
    }
    Ok(())
}

impl Workspace {
    pub(super) fn request_container_actions(
        &mut self,
        session_id: usize,
        action: ContainerAction,
        name: &str,
        project: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((owner, monitor)) = self.monitor_of(session_id) else {
            return;
        };
        let Some(runtime) = monitor
            .probe()
            .and_then(|p| p.usable_container_runtime().cloned())
        else {
            return;
        };
        let Some(view) = monitor.docker() else {
            return;
        };
        if !matches!(
            monitor.phase(),
            shellmate_monitor::Phase::Idle
                | shellmate_monitor::Phase::Starting
                | shellmate_monitor::Phase::Collecting
        ) {
            return self.toast(
                Notification::warning("监控连接不可用，请刷新后重试"),
                window,
                cx,
            );
        }
        if view.error.is_some() {
            return self.toast(
                Notification::warning("容器列表读取失败，请刷新后重试"),
                window,
                cx,
            );
        }
        // Preserve single-container terminal escalation for engines needing a password.
        // Batch mutations require a noninteractive channel so their results remain attributable.
        if let Some(probe) = monitor.probe() {
            let words =
                shellmate_monitor::commands::container(runtime.kind.command(), action, "container")
                    .expect("literal arguments");
            if matches!(
                shellmate_monitor::commands::plan(
                    &words,
                    shellmate_monitor::commands::container_privilege(&runtime),
                    &probe
                ),
                shellmate_monitor::commands::Plan::Terminal { .. }
            ) {
                if project {
                    return self.toast(
                        Notification::warning(
                            "批量操作需要非交互权限；可使用单个容器操作进行密码提权",
                        ),
                        window,
                        cx,
                    );
                }
                let Some(container) = view.containers.iter().find(|c| c.name == name) else {
                    return;
                };
                if let Some(mut planned) = containers::plan(action, container, &runtime, &probe) {
                    if let Run::Terminal { line, .. } = &mut planned.run {
                        let Ok(words) = shellmate_monitor::commands::container(
                            runtime.kind.command(),
                            action,
                            &container.id,
                        ) else {
                            return self.toast(
                                Notification::warning("容器身份无效，请刷新后重试"),
                                window,
                                cx,
                            );
                        };
                        if let shellmate_monitor::commands::Plan::Terminal { line: literal } =
                            shellmate_monitor::commands::plan(
                                &words,
                                shellmate_monitor::commands::container_privilege(&runtime),
                                &probe,
                            )
                        {
                            *line = literal;
                        }
                    }
                    self.run_planned(session_id, planned, Some(Topic::Docker), window, cx);
                } else {
                    self.toast(Notification::warning("请先停止容器再删除"), window, cx);
                }
                return;
            }
        }
        let targets = view
            .containers
            .iter()
            .filter(|c| {
                if project {
                    c.project.as_deref() == Some(name) && applicable(action, c)
                } else {
                    c.name == name
                }
            })
            .cloned()
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return self.toast(Notification::info("没有可执行此操作的容器"), window, cx);
        }
        let label = if project {
            format!("项目 {name}")
        } else {
            format!("容器 {name}")
        };
        let selection = Selection {
            generation: monitor.resource_generation(),
            runtime,
            action,
            targets,
            label,
        };
        let Some(backend) = self.backend(owner) else {
            return;
        };
        let valid = validate_selection(&selection, &view, &backend.containers.busy);
        drop(backend);
        if let Err(e) = valid {
            return self.toast(Notification::warning(e), window, cx);
        }
        // Batch actions and destructive single actions show their captured targets explicitly.
        if project || matches!(action, ContainerAction::Stop | ContainerAction::Remove) {
            let names = selection
                .targets
                .iter()
                .map(|c| {
                    format!(
                        "{}（{}）",
                        c.name,
                        c.project.as_deref().unwrap_or("独立容器")
                    )
                })
                .collect::<Vec<_>>()
                .join("、");
            let consequence = if action == ContainerAction::Remove {
                "运行中的容器会先停止，再逐个删除；停止失败的容器不会删除。镜像与数据卷保留，容器可写层数据会丢失。"
            } else {
                "仅操作以上容器；运行中的请求可能中断。"
            };
            let this = cx.entity().downgrade();
            ConfirmDialog::open(
                format!("{}{}？", action_label(action), selection.label),
                format!("共 {} 个：{names}\n{consequence}", selection.targets.len()),
                action_label(action),
                matches!(action, ContainerAction::Stop | ContainerAction::Remove),
                move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.start_container_actions(owner, selection.clone(), cx)
                    })
                    .map_err(|_| "窗口已关闭".to_string())?
                },
                window,
                cx,
            );
        } else if let Err(error) = self.start_container_actions(owner, selection, cx) {
            self.toast(Notification::error(error), window, cx);
        }
    }

    fn start_container_actions(
        &mut self,
        owner: Owner,
        selection: Selection,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let backend = self.backend(owner).ok_or("监控连接已关闭")?;
        let monitor = backend.monitor.clone();
        if !matches!(
            monitor.phase(),
            shellmate_monitor::Phase::Idle
                | shellmate_monitor::Phase::Starting
                | shellmate_monitor::Phase::Collecting
        ) {
            return Err("监控连接不可用，请刷新后重试".into());
        }
        if monitor.resource_generation() != selection.generation
            || monitor
                .probe()
                .and_then(|p| p.usable_container_runtime().cloned())
                .as_ref()
                != Some(&selection.runtime)
        {
            return Err("Docker 连接已变化，请刷新后重试".into());
        }
        let view = monitor.docker().ok_or("容器列表不可用")?;
        validate_selection(&selection, &view, &backend.containers.busy)?;
        let probe = monitor.probe().ok_or("Docker 连接不可用")?;
        for target in &selection.targets {
            if selection.action != ContainerAction::Remove
                && containers::plan(selection.action, target, &selection.runtime, &probe).is_none()
            {
                return Err("此容器不支持当前操作".into());
            }
        }
        drop(backend);
        let mut targets = selection.targets.clone();
        // Re-evaluate stop-before-delete from the newest state after the confirmation.
        for target in &mut targets {
            *target = view
                .containers
                .iter()
                .find(|c| c.id == target.id)
                .unwrap()
                .clone();
        }
        let mut backend = self.backend_mut(owner).ok_or("监控连接已关闭")?;
        backend.containers.next += 1;
        let job_id = backend.containers.next;
        for c in &targets {
            backend
                .containers
                .busy
                .insert(c.id.clone(), busy_label(selection.action));
        }
        drop(backend);
        self.sync_monitor_owner(owner, cx);
        let task = cx.spawn(async move |_, cx| {
            let mut failures = Vec::new();
            let mut succeeded = 0;
            for target in &targets {
                let result = run_steps(selection.action, target.state.is_running(), |action| {
                    let follow = monitor.follow_resource_action(
                        selection.generation,
                        &selection.runtime,
                        &Action::Container {
                            action,
                            id: target.id.clone(),
                        },
                    );
                    async move { collect_result(follow?).await }
                })
                .await;
                let mut failure = result.err();
                let revision = monitor.docker().map(|v| v.container_revision);
                monitor.refresh(Topic::Docker);
                // Stats packets are not inventory confirmations. Keep controls disabled until
                // the requested inventory refresh returns, even if the final state is unchanged.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    if monitor.resource_generation() != selection.generation {
                        if failure.is_none() {
                            failure = Some("Docker 连接已变化，操作结果待确认".into());
                        }
                        break;
                    }
                    let view = monitor.docker();
                    if view
                        .as_ref()
                        .is_some_and(|v| Some(v.container_revision) != revision)
                    {
                        if failure.is_none() && view.as_ref().is_some_and(|v| v.error.is_some()) {
                            failure = Some("命令已执行，但状态读取失败，请刷新确认".into());
                        }
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        if failure.is_none() {
                            failure = Some("命令已执行，状态尚未确认，请刷新查看".into());
                        }
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(100))
                        .await;
                }
                if let Some(error) = failure {
                    failures.push(format!("{}：{error}", target.name));
                } else {
                    succeeded += 1;
                }
                owner.route().deliver(cx, |this, _, cx| {
                    if let Some(mut backend) = this.backend_mut(owner) {
                        backend.containers.busy.remove(&target.id);
                    }
                    this.sync_monitor_owner(owner, cx);
                });
                if monitor.resource_generation() != selection.generation {
                    let remaining = targets.iter().skip_while(|c| c.id != target.id).skip(1);
                    for pending in remaining {
                        failures.push(format!("{}：连接已变化，未执行", pending.name));
                        owner.route().deliver(cx, |this, _, cx| {
                            if let Some(mut backend) = this.backend_mut(owner) {
                                backend.containers.busy.remove(&pending.id);
                            }
                            this.sync_monitor_owner(owner, cx);
                        });
                    }
                    break;
                }
            }
            owner.route().deliver(cx, |this, window, cx| {
                if let Some(mut backend) = this.backend_mut(owner) {
                    backend.containers.tasks.remove(&job_id);
                }
                let title = format!(
                    "{}{}：{} 个完成",
                    action_label(selection.action),
                    selection.label,
                    succeeded
                );
                let notification = if failures.is_empty() {
                    Notification::success(title)
                } else {
                    Notification::error(format!(
                        "{title}，{} 个未完成\n{}",
                        failures.len(),
                        failures.into_iter().take(3).collect::<Vec<_>>().join("\n")
                    ))
                };
                this.toast(notification, window, cx);
                this.sync_monitor_owner(owner, cx);
            });
        });
        if let Some(mut backend) = self.backend_mut(owner) {
            backend.containers.tasks.insert(job_id, task);
        }
        Ok(())
    }
}
async fn run_steps<F, Fut>(action: ContainerAction, running: bool, mut run: F) -> Result<(), String>
where
    F: FnMut(ContainerAction) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    for step in steps(action, running) {
        run(step).await?;
    }
    Ok(())
}
async fn collect_result(follow: shellmate_monitor::Follow) -> Result<(), String> {
    let mut output = std::collections::VecDeque::new();
    while let Ok(event) = follow.events.recv().await {
        match event {
            FollowEvent::Line(line) => {
                if output.len() == 3 {
                    output.pop_front();
                }
                output.push_back(line.chars().take(300).collect::<String>());
            }
            FollowEvent::Ended(why) if why.is_empty() => return Ok(()),
            FollowEvent::Ended(why) => {
                return Err(format!(
                    "{why} {}",
                    output.into_iter().collect::<Vec<_>>().join(" ")
                ));
            }
        }
    }
    Err("执行通道已关闭，结果未知，请刷新确认".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_targets_are_ids_and_confirmation_rechecks_state_and_busy() {
        let mut view = crate::monitor::demo::containers();
        let target = view
            .containers
            .iter()
            .find(|c| c.name == "app")
            .unwrap()
            .clone();
        let runtime = crate::monitor::demo::probe(shellmate_monitor::Sudo::Passwordless)
            .usable_container_runtime()
            .unwrap()
            .clone();
        let selection = Selection {
            generation: 1,
            runtime,
            action: ContainerAction::Remove,
            targets: vec![target.clone()],
            label: "app".into(),
        };
        assert_eq!(
            steps(ContainerAction::Remove, true),
            [ContainerAction::Stop, ContainerAction::Remove]
        );
        assert_eq!(
            steps(ContainerAction::Remove, false),
            [ContainerAction::Remove]
        );
        assert!(validate_selection(&selection, &view, &HashMap::new()).is_ok());
        let busy = [(target.id.clone(), "正在删除…")].into();
        assert!(validate_selection(&selection, &view, &busy).is_err());
        view.containers
            .iter_mut()
            .find(|c| c.name == "app")
            .unwrap()
            .id = "replacement".into();
        assert!(validate_selection(&selection, &view, &HashMap::new()).is_err());
    }
    #[tokio::test]
    async fn failed_stop_never_reaches_delete_and_success_preserves_order() {
        let mut calls = Vec::new();
        let result = run_steps(ContainerAction::Remove, true, |action| {
            calls.push(action);
            std::future::ready(Err("stop failed".into()))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls, [ContainerAction::Stop]);
        calls.clear();
        run_steps(ContainerAction::Remove, true, |action| {
            calls.push(action);
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
        assert_eq!(calls, [ContainerAction::Stop, ContainerAction::Remove]);
    }
}
