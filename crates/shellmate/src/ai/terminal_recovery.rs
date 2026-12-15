//! Opening a historical environment is an explicit tool operation, never a side
//! effect of loading a conversation or resolving an expired execution reference.
use super::{
    exec::AppExecutor,
    host::{Approval, Ui},
    terminal_resource::{Resource, Source},
};
use shellmate_ai::{
    PermissionMode,
    agent::{ExecLimits, LocalResult, Target, ToolCall},
    session_tools::{Destination, Open},
};
use shellmate_core::terminal_interaction::Controller;
use std::{sync::Arc, time::Duration};

pub struct OpenRequest {
    pub resource: Resource,
    pub target: Destination,
    pub owner: Arc<Controller>,
    pub policy: PermissionMode,
}
pub struct Opened {
    pub resource: Resource,
    pub target: Destination,
}

struct ApprovalGuard {
    ui: async_channel::Sender<Ui>,
    key: String,
}
impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        let _ = self.ui.try_send(Ui::CancelApproval(self.key.clone()));
    }
}

pub async fn execute(
    executor: &AppExecutor,
    spec: Open,
    limits: ExecLimits,
    source: Option<shellmate_ai::SubagentRef>,
    call_id: &str,
) -> LocalResult {
    let control = executor.tasks.control();
    let owner = executor.tasks.interaction_owner(
        source
            .as_ref()
            .map(|s| s.description.clone())
            .unwrap_or_else(|| "Agent".into()),
    );
    tokio::select! {biased;()=control.urgent()=>{owner.release();LocalResult::error("打开终端已取消")},result=run(executor,spec,limits,source,call_id,owner.clone())=>match result{Ok(r)=>r,Err(e)=>LocalResult::error(e)}}
}

async fn run(
    executor: &AppExecutor,
    spec: Open,
    limits: ExecLimits,
    source: Option<shellmate_ai::SubagentRef>,
    call_id: &str,
    owner: Arc<Controller>,
) -> Result<LocalResult, String> {
    let router = executor.router.as_ref().ok_or("终端目录不可用")?;
    router.reconcile();
    if let Ok(id) = router.resumed_reference(&spec.session_id) {
        let e = router.catalog.resolve(&id)?;
        return Ok(LocalResult::text(serde_json::json!({"target":e.target,"connected":true,"created":false,"note":"终端已连接；重新读取画面后操作。"}).to_string()));
    }
    let endpoint = router.catalog.lookup(&spec.session_id).ok();
    let (mut target, resource) = {
        let scope = router.scope.lock().unwrap();
        let target = endpoint
            .as_ref()
            .map(|e| e.target.clone())
            .or_else(|| scope.targets.get(&spec.session_id).cloned())
            .ok_or("未找到此终端记录，请先调用 list_sessions")?;
        if spec.session_id.starts_with("pty-") {
            return Err(
                "原独立程序已结束；请选择本机或 SSH 来源环境，再用 create_terminal 启动新程序"
                    .into(),
            );
        }
        let resource = endpoint
            .as_ref()
            .and_then(|e| e.binding.resource.clone())
            .or_else(|| scope.resources.get(&spec.session_id).cloned());
        (target, resource)
    };
    target.cwd = spec.cwd.or(target.cwd);
    let resource = match resource {
        Some(r) => r,
        None if target.protocol == "本机终端" => {
            Resource::local(shellmate_core::HostId::generate().to_string())
        }
        None => {
            let id = target
                .host_id
                .as_ref()
                .ok_or("原连接信息不完整，请选择一个当前可用终端")?;
            let host = router
                .db
                .borrow()
                .host(&shellmate_core::HostId::from_raw(id))
                .map_err(|e| e.to_string())?
                .ok_or("原主机已删除，请选择其他终端")?;
            Resource::remote(shellmate_core::HostId::generate().to_string(), &host, true)
        }
    };
    if resource.local_source()
        && target
            .cwd
            .as_ref()
            .is_none_or(|cwd| !std::path::Path::new(cwd).is_dir())
    {
        return Err("原本机目录不存在或未知，请通过 cwd 指定存在的绝对目录".into());
    }
    let permission_key = match &resource.source {
        Source::Local => "local",
        Source::Host { host_id, .. } => host_id,
        Source::Quick { .. } => "temporary",
    };
    let policy = router
        .db
        .borrow()
        .ai_permission(permission_key)
        .unwrap_or_default();
    let summary = format!(
        "打开终端：{}\n目录：{}",
        target.label,
        target.cwd.as_deref().unwrap_or("登录目录")
    );
    if policy != PermissionMode::Full {
        executor
            .tasks
            .control()
            .set_phase(shellmate_ai::interaction::Phase::Approval);
        let (reply, rx) = tokio::sync::oneshot::channel();
        let _guard = ApprovalGuard {
            ui: router.ui.clone(),
            key: super::host::approval_key(source.as_ref(), call_id),
        };
        router
            .ui
            .send(Ui::TuiApproval {
                action: super::host::TerminalAction::Open,
                source,
                call: ToolCall {
                    service: None,
                    cwd: target.cwd.clone(),
                    session_id: Some(spec.session_id.clone()),
                    destination: Some(target.clone()),
                    id: call_id.into(),
                    command: summary.clone(),
                    purpose: spec.purpose,
                    target: Target::Terminal,
                    timeout: Duration::from_secs(10),
                    run_in_background: false,
                    exec_limits: limits,
                    class: shellmate_ai::policy::Class::Other,
                },
                reply,
            })
            .await
            .map_err(|_| "审批界面已关闭")?;
        match rx.await {
            Ok(Approval::Approve { command, target, run_in_background: false })
                if command == summary && target == Target::Terminal => {}
            Ok(Approval::Deny { .. }) => return Err("用户拒绝了打开终端".into()),
            _ => return Err("审批取消或请求已变化".into()),
        }
    }
    executor
        .tasks
        .control()
        .set_phase(shellmate_ai::interaction::Phase::Executing);
    if !owner.active() {
        return Err("任务已停止".into());
    }
    let (reply, rx) = tokio::sync::oneshot::channel();
    router
        .catalog
        .bridge
        .send(Ui::OpenTerminal {
            request: Box::new(OpenRequest {
                resource,
                target,
                owner,
                policy,
            }),
            reply,
        })
        .await
        .map_err(|_| "终端界面已关闭")?;
    let opened = rx.await.map_err(|_| "打开终端已取消")??;
    {
        let mut scope = router.scope.lock().unwrap();
        if scope.targets.contains_key(&spec.session_id) {
            scope
                .resources
                .insert(spec.session_id.clone(), opened.resource.clone());
        } else {
            scope
                .targets
                .insert(opened.target.session_id.clone(), opened.target.clone());
            scope
                .resources
                .insert(opened.target.session_id.clone(), opened.resource.clone());
        }
    }
    // A newly started connection may need authentication. Return its actual state
    // instead of blocking the conversation or claiming the shell is ready.
    for _ in 0..10 {
        if let Some(e) = router
            .catalog
            .list()
            .into_iter()
            .find(|e| e.connected && e.binding.resource.as_ref() == Some(&opened.resource))
        {
            router.reconcile();
            return Ok(LocalResult::text(serde_json::json!({"target":e.target,"connected":true,"note":"执行环境已就绪；旧程序和临时环境未恢复，请重新读取目录与画面。"}).to_string()));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(LocalResult::text(serde_json::json!({"target":opened.target,"connected":false,"status":"connecting","note":"已发起连接，可能需要完成认证。用 list_sessions 检查连接状态并获取当前 session_id，未连接前不要执行命令。"}).to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::terminal_interaction::tests::fixture;
    fn spec(id: &str) -> Open {
        Open {
            session_id: id.into(),
            purpose: "继续检查原目录".into(),
            cwd: None,
        }
    }
    #[tokio::test]
    async fn reading_history_does_not_reopen_and_denial_preserves_closed_resource() {
        let (_dir, executor, rx, id) = fixture();
        let router = executor.router.as_ref().unwrap();
        router.add(&id, true).unwrap();
        router.catalog.update(vec![]);
        router.context();
        assert!(rx.try_recv().is_err());
        let answer = tokio::spawn(async move {
            let Ui::TuiApproval { reply, .. } = rx.recv().await.unwrap() else {
                panic!("expected approval")
            };
            reply.send(Approval::Deny { reason: None }).ok();
            while let Ok(event) = rx.recv().await {
                assert!(!matches!(event, Ui::OpenTerminal { .. }));
            }
        });
        assert!(
            execute(&executor, spec(&id), Default::default(), None, "open")
                .await
                .is_error
        );
        assert!(router.resolve(None).is_err());
        assert_eq!(router.target_status(&id), "已关闭");
        answer.abort();
    }
    #[tokio::test]
    async fn explicit_open_uses_saved_directory_and_returns_a_new_reference_for_children() {
        let (dir, executor, rx, id) = fixture();
        let router = executor.router.as_ref().unwrap();
        router.add(&id, true).unwrap();
        router.catalog.update(vec![]);
        let catalog = router.catalog.clone();
        let mut binding = executor.binding.clone();
        let expected = dir.path().to_string_lossy().to_string();
        let answer = tokio::spawn(async move {
            loop {
                match rx.recv().await.unwrap() {
                    Ui::TuiApproval {
                        action: crate::ai::host::TerminalAction::Open,
                        source,
                        call,
                        reply,
                    } => {
                        assert_eq!(source.unwrap().id, "agent-1");
                        assert_eq!(call.cwd.as_deref(), Some(expected.as_str()));
                        reply
                            .send(Approval::Approve {
                                run_in_background: false,
                                command: call.command,
                                target: Target::Terminal,
                            })
                            .ok();
                    }
                    Ui::OpenTerminal { request, reply } => {
                        assert_eq!(request.target.cwd.as_deref(), Some(expected.as_str()));
                        assert!(request.owner.active());
                        let resource = Resource::local("new-tab".into());
                        binding.resource = Some(resource.clone());
                        binding.alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
                        binding.session = 2;
                        catalog.update(vec![(
                            binding,
                            "new shell".into(),
                            "本机终端".into(),
                            None,
                            "window".into(),
                        )]);
                        reply
                            .send(Ok(Opened {
                                resource,
                                target: catalog.session(2).unwrap().target,
                            }))
                            .ok();
                        break;
                    }
                    Ui::CancelApproval(_) => {}
                    _ => panic!("unexpected bridge operation"),
                }
            }
        });
        let source = shellmate_ai::SubagentRef {
            id: "agent-1".into(),
            kind: shellmate_ai::SubagentKind::General,
            description: "检查".into(),
        };
        let result = execute(
            &executor,
            spec(&id),
            Default::default(),
            Some(source),
            "open",
        )
        .await;
        assert!(!result.is_error, "{}", result.inline);
        assert_eq!(router.resolve(None).unwrap().binding.session, 2);
        assert!(router.resolve(Some(&id)).is_err());
        answer.await.unwrap();
    }
    #[tokio::test]
    async fn connected_target_is_reused_without_opening_or_changing_directory() {
        let (_dir, executor, rx, id) = fixture();
        let mut args = spec(&id);
        args.cwd = Some("/unused".into());
        let result = execute(&executor, args, Default::default(), None, "open").await;
        assert!(!result.is_error);
        assert!(rx.try_recv().is_err());
        assert!(!result.inline.contains("/unused"));
    }
    #[tokio::test]
    async fn stopping_during_approval_does_not_open_a_terminal() {
        let (_dir, executor, rx, id) = fixture();
        let router = executor.router.as_ref().unwrap();
        router.add(&id, true).unwrap();
        router.catalog.update(vec![]);
        let control = executor.tasks.control();
        let answer = tokio::spawn(async move {
            let Ui::TuiApproval { reply, .. } = rx.recv().await.unwrap() else {
                panic!("expected approval")
            };
            control.request(shellmate_ai::interaction::Intent::StopReply);
            while !reply.is_closed() {
                tokio::task::yield_now().await;
            }
            while let Ok(event) = rx.try_recv() {
                assert!(!matches!(event, Ui::OpenTerminal { .. }));
            }
        });
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            execute(&executor, spec(&id), Default::default(), None, "cancel"),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        answer.await.unwrap();
        assert!(router.resolve(None).is_err());
    }
}
