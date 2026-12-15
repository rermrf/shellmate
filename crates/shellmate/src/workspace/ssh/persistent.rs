use super::*;
use crate::dialogs::confirm::ConfirmDialog;
use crate::persistent::{Operation, PersistentTerminal};
use crate::workspace::Route;

pub(super) fn exit_notice(code: Option<u32>) -> &'static str {
    match code {
        Some(crate::persistent::GONE | crate::persistent::NEVER_CREATED) => {
            "远端终端已结束，可关闭此标签"
        }
        Some(0) => "已分离，按回车接回持久终端",
        _ => "未能接入持久终端，按回车重试",
    }
}

impl Workspace {
    fn persistent_index(&self, entry: &PersistentTerminal) -> Option<usize> {
        self.sessions.iter().position(|tab| {
            tab.ssh()
                .and_then(|ssh| ssh.persistent.as_ref())
                .is_some_and(|other| other.id == entry.id)
        })
    }

    fn show_persistent_tab(
        &mut self,
        index: usize,
        review: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.sessions[index];
        let retry = tab
            .ssh()
            .is_some_and(|ssh| matches!(ssh.status, SshStatus::Ended | SshStatus::Failed));
        let id = tab.id;
        if !review
            && let Some(ssh) = self.ssh_mut(id)
            && ssh.persistent_state == PersistentState::ReviewAfterAttach
        {
            ssh.persistent_state = PersistentState::Normal;
        }
        if review
            && let Some(ssh) = self.ssh_mut(id)
            && ssh.persistent_state == PersistentState::Normal
            && ssh.status != SshStatus::Connected
        {
            ssh.persistent_state = PersistentState::ReviewAfterAttach;
        }
        self.activate(index, window, cx);
        window.activate_window();
        if review
            && self.sessions[index]
                .ssh()
                .is_some_and(SshSession::can_end_persistent)
        {
            self.confirm_end_persistent(id, window, cx);
        } else if retry {
            self.retry_tab(id, window, cx);
        }
    }

    pub(in crate::workspace) fn open_persistent_terminal(
        &mut self,
        host_id: &HostId,
        resume: Option<PersistentTerminal>,
        review: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((host, chain)) = self.resolve_for_connect(host_id, window, cx) else {
            return;
        };
        if host.protocol != shellmate_core::Protocol::Ssh {
            return;
        }
        let user = connect::default_user();
        let create = resume.is_none();
        let entry = match resume {
            Some(entry) => {
                if !entry.matches(&host, &user) {
                    window.push_notification(
                        Notification::warning("主机或登录账户已更改，无法接回原终端"),
                        cx,
                    );
                    return;
                }
                if let Some(index) = self.persistent_index(&entry) {
                    self.show_persistent_tab(index, review, window, cx);
                    return;
                }
                for peer in self.peers(Route::All, cx) {
                    let index = peer
                        .workspace
                        .upgrade()
                        .and_then(|w| w.read(cx).persistent_index(&entry));
                    if let Some(index) = index {
                        peer.update(cx, |workspace, window, cx| {
                            workspace.show_persistent_tab(index, review, window, cx)
                        });
                        return;
                    }
                }
                entry
            }
            None => {
                match PersistentTerminal::create(&mut self.hub.store.borrow_mut(), &host, &user) {
                    Ok(entry) => entry,
                    Err(error) => {
                        window.push_notification(
                            Notification::error(error).title("无法保存持久终端"),
                            cx,
                        );
                        return;
                    }
                }
            }
        };
        let key = self.pool_key(&chain);
        let shared = self
            .hub
            .groups
            .borrow_mut()
            .iter_mut()
            .filter(|group| group.key == key)
            .find_map(|group| {
                group
                    .live_connection()
                    .map(|connection| (group.id, connection, group.next_channel()))
            });
        let group = shared
            .as_ref()
            .map(|s| s.0)
            .unwrap_or_else(|| self.new_group(&chain, Reconnect::initial(), AuthMemory::new(), cx));
        let title = format!("{} · {}", host.name, entry.label());
        let mut ssh = SshSession::new(host, chain, group);
        ssh.persistent = Some(entry);
        ssh.persistent_state = if create {
            PersistentState::Creating
        } else if review {
            PersistentState::ReviewAfterAttach
        } else {
            PersistentState::Normal
        };
        let id = self.push_ssh_session(title, ssh, window, cx);
        self.start_session_archives(id, window, cx);
        self.activate(self.sessions.len() - 1, window, cx);
        if let Some((_, connection, number)) = shared {
            self.open_channel(id, connection, number, window, cx);
        } else {
            self.launch_attempt(group, window, cx);
        }
    }

    pub(super) fn persistent_target_changed(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(ssh) = self.ssh_mut(id) {
            ssh.status = SshStatus::Ended;
            if ssh.persistent_state == PersistentState::ReviewAfterAttach {
                ssh.persistent_state = PersistentState::Normal;
            }
        }
        if let Some(tab) = self.sessions.iter().find(|tab| tab.id == id) {
            tab.terminal.update(cx, |term, cx| {
                term.notice("主机或登录账户已更改，无法接回原终端。", cx)
            });
        }
        self.sync_sidebar(cx);
    }

    pub(in crate::workspace) fn confirm_end_persistent(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.sessions.iter().find(|s| s.id == id) else {
            return;
        };
        let Some(ssh) = tab.ssh() else {
            return;
        };
        if ssh.can_resume_to_end() {
            let host_id = ssh.host.id.clone();
            let entry = ssh.persistent.clone();
            self.open_persistent_terminal(&host_id, entry, true, window, cx);
            return;
        }
        if !ssh.can_end_persistent() {
            return;
        }
        let Some(entry) = &ssh.persistent else {
            return;
        };
        let title = format!("{} · {}", ssh.host.name, entry.label());
        let endpoint = entry.destination();
        let workspace = cx.entity().downgrade();
        ConfirmDialog::open(
            "结束远端会话？",
            format!(
                "{title}\n{endpoint}\n\n将结束这个终端中的程序，未保存的内容可能丢失。只想稍后接回，请取消并关闭标签。"
            ),
            "结束远端会话",
            true,
            move |window, cx| {
                workspace
                    .update(cx, |w, cx| w.end_persistent(id, window, cx))
                    .map_err(|e| e.to_string())?
            },
            window,
            cx,
        );
    }

    fn end_persistent(
        &mut self,
        id: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let ssh = self
            .sessions
            .iter()
            .find(|tab| tab.id == id)
            .and_then(Session::ssh)
            .ok_or("终端已关闭")?;
        let entry = ssh.persistent.clone().ok_or("没有持久终端")?;
        if !ssh.can_end_persistent() {
            return Err("请先接回该终端，再结束远端会话".into());
        }
        if !entry.matches(&ssh.host, &connect::default_user()) {
            return Err("主机或登录账户已更改".into());
        }
        let connection = self
            .group(ssh.group)
            .and_then(|g| g.live_connection())
            .ok_or("请先接回该终端，再结束远端会话")?;
        let runtime = runtime::get(cx).ok_or("SSH 运行时未能启动")?;
        let cmd = entry.command(Operation::End);
        if let Some(ssh) = self.ssh_mut(id) {
            ssh.persistent_state = PersistentState::Ending;
        }
        cx.notify();
        let join = runtime.spawn(async move {
            let options = shellmate_ssh::ExecOptions {
                timeout: Duration::from_secs(10),
                max_output: 4096,
            };
            let output = connection
                .exec_with(&cmd, options)
                .await
                .map_err(|e| e.to_string())?;
            if output.status.success() || output.status.code() == Some(crate::persistent::GONE) {
                Ok(())
            } else {
                Err(format!("结束持久终端失败：{}", output.stderr_text().trim()))
            }
        });
        let store = self.hub.store.clone();
        cx.spawn(async move |_, cx| {
            let result = join
                .await
                .map_err(|e| e.to_string())
                .and_then(|result| result);
            // An exit notification can arrive before the separate end request completes.
            let cleanup = result
                .is_ok()
                .then(|| entry.forget(&mut store.borrow_mut()));
            let delivered = Route::Session(id).deliver(cx, |ws, window, cx| {
                let Some(ssh) = ws.ssh_mut(id) else { return };
                if ssh.persistent.as_ref().is_none_or(|p| p.id != entry.id) {
                    return;
                }
                if result.is_ok() || ssh.persistent_state == PersistentState::Gone {
                    ssh.persistent_state = PersistentState::Gone;
                    ssh.status = SshStatus::Ended;
                    ws.hub.saver.borrow_mut().mark();
                    window.push_notification(
                        Notification::success(format!("持久终端 {} 已结束", entry.number)),
                        cx,
                    );
                    if let Some(Err(error)) = cleanup.as_ref() {
                        window.push_notification(
                            Notification::error(format!("清理本地记录失败：{error}")),
                            cx,
                        );
                    }
                    // Respect the existing editor, transfer, forwarding and AI guards.
                    if let Some(index) = ws.sessions.iter().position(|s| s.id == id) {
                        ws.close(index, window, cx);
                    }
                } else if let Err(error) = &result {
                    ssh.persistent_state = PersistentState::Normal;
                    window.push_notification(
                        Notification::error(format!("无法确认远端已结束：{error}")),
                        cx,
                    );
                }
                cx.notify();
            });
            if delivered.is_none()
                && let Err(error) = result.and(cleanup.unwrap_or(Ok(())))
            {
                Route::All.deliver(cx, |_, window, cx| {
                    window.push_notification(Notification::error(error), cx);
                });
            }
        })
        .detach();
        Ok(())
    }
}
