use super::*;
use crate::dialogs::confirm::ConfirmDialog;
use crate::persistent::{Operation, PersistentTerminal};
use crate::workspace::Route;

impl Workspace {
    fn persistent_index(&self, entry: &PersistentTerminal) -> Option<usize> {
        self.sessions.iter().position(|tab| {
            tab.ssh()
                .and_then(|ssh| ssh.persistent.as_ref())
                .is_some_and(|other| other.id == entry.id)
        })
    }

    fn show_persistent_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.sessions[index];
        let retry = tab
            .ssh()
            .is_some_and(|ssh| matches!(ssh.status, SshStatus::Ended | SshStatus::Failed));
        let id = tab.id;
        self.activate(index, window, cx);
        window.activate_window();
        if retry {
            self.retry_tab(id, window, cx);
        }
    }

    pub(in crate::workspace) fn open_persistent_terminal(
        &mut self,
        host_id: &HostId,
        resume: Option<PersistentTerminal>,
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
                    self.show_persistent_tab(index, window, cx);
                    return;
                }
                for peer in self.peers(Route::All, cx) {
                    let index = peer
                        .workspace
                        .upgrade()
                        .and_then(|w| w.read(cx).persistent_index(&entry));
                    if let Some(index) = index {
                        peer.update(cx, |workspace, window, cx| {
                            workspace.show_persistent_tab(index, window, cx)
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
        let title = format!("{} · 持久终端 {}", host.name, entry.number);
        let mut ssh = SshSession::new(host, chain, group);
        ssh.persistent = Some(entry);
        ssh.create_persistent = create;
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
        let title = tab.title.to_string();
        let workspace = cx.entity().downgrade();
        ConfirmDialog::open(
            "结束远端会话？",
            format!("将关闭「{title}」的远端终端及其中运行的程序。"),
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
        if ssh.status != SshStatus::Connected {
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
                .and_then(|result| result)
                .and_then(|()| entry.forget(&mut store.borrow_mut()));
            Route::Session(id).deliver(cx, move |_, window, cx| match result {
                Ok(()) => {
                    window.push_notification(Notification::success("远端会话已结束"), cx);
                }
                Err(error) => {
                    window.push_notification(Notification::error(error), cx);
                }
            });
        })
        .detach();
        Ok(())
    }
}
