use super::*;
use crate::ai::{
    terminal_recovery::{OpenRequest, Opened},
    terminal_resource::Source,
};

pub(super) fn open(request: OpenRequest, cx: &mut App) -> Result<Opened, String> {
    if !request.owner.active() {
        return Err("任务已停止".into());
    }
    let matches = Hub::windows(cx)
        .iter()
        .filter(|entry| {
            entry.workspace.upgrade().is_some_and(|ws| {
                ws.read(cx)
                    .sessions
                    .iter()
                    .any(|s| s.resource_id == request.resource.id)
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    if matches.len() > 1 {
        return Err("终端身份重复，请选择当前终端".into());
    }
    let window = matches
        .first()
        .cloned()
        .or_else(|| Hub::windows(cx).first().cloned())
        .ok_or("没有可用的应用窗口")?;
    window
        .update(cx, |ws, w, cx| ws.open_ai_terminal(request, w, cx))
        .ok_or_else(|| "终端窗口已关闭".to_owned())?
}

impl Workspace {
    fn open_ai_terminal(
        &mut self,
        request: OpenRequest,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Opened, String> {
        if !request.owner.active() {
            return Err("任务已停止".into());
        }
        let existing = self
            .sessions
            .iter()
            .find(|s| s.resource_id == request.resource.id)
            .map(|s| s.id);
        let host = match &request.resource.source {
            Source::Local => None,
            Source::Host { host_id, .. } => Some(
                self.hub
                    .store
                    .borrow()
                    .host(&HostId::from_raw(host_id))
                    .map_err(|e| e.to_string())?
                    .ok_or("原主机已删除，请选择其他终端")?,
            ),
            Source::Quick { spec, .. } => Some(
                existing
                    .and_then(|id| self.sessions.iter().find(|s| s.id == id)?.host().cloned())
                    .or_else(|| crate::productivity::model::quick_connect(spec))
                    .ok_or("原临时连接信息不完整，请选择其他终端")?,
            ),
        };
        if let Some(host) = &host {
            if !request.resource.matches_host(host) {
                return Err("原主机连接配置已变化，请选择当前目标后重试".into());
            }
            if host.protocol != shellmate_core::Protocol::Ssh {
                return Err("按需打开目前支持本机和 SSH 终端，请在应用中打开此类型连接".into());
            }
        }
        let permission_key = match &request.resource.source {
            Source::Local => "local",
            Source::Host { host_id, .. } => host_id,
            Source::Quick { .. } => "temporary",
        };
        if self
            .hub
            .store
            .borrow()
            .ai_permission(permission_key)
            .unwrap_or_default()
            != request.policy
        {
            return Err("目标权限已变化，请重新发起".into());
        }
        if let Some(id) = existing {
            let binding = self.ai_binding(Some(id), cx).ok_or("终端已关闭")?;
            if binding.resource.as_ref() != Some(&request.resource) {
                return Err("终端连接配置已变化，请选择当前目标".into());
            }
            if self.hub.catalog.session(id).is_some_and(|e| e.connected) {
                return self.opened_terminal(id, cx);
            }
            if host.is_some() {
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id)
                    && (session.pending.is_some()
                        || session.ssh().is_some_and(|s| {
                            matches!(s.status, ssh::SshStatus::Failed | ssh::SshStatus::Ended)
                        }))
                {
                    session.typed = ssh::duplicate_line(
                        Some(shellmate_core::Protocol::Ssh),
                        request.target.cwd.as_deref(),
                    );
                    session.restore_dir = request.target.cwd.clone();
                }
                if self
                    .sessions
                    .iter()
                    .any(|s| s.id == id && s.pending.is_some())
                {
                    self.connect_pending_ssh(id, w, cx);
                } else if self
                    .sessions
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.ssh())
                    .is_some_and(|s| {
                        matches!(s.status, ssh::SshStatus::Failed | ssh::SshStatus::Ended)
                    })
                {
                    self.retry_tab(id, w, cx);
                }
                return self.opened_terminal(id, cx);
            }
        }
        let id = if let Some(host) = host {
            if matches!(request.resource.source, Source::Quick { .. }) {
                self.hub
                    .temporary_hosts
                    .borrow_mut()
                    .insert(host.id.clone(), host.clone());
            }
            let title = self.unique_session_name(&host.name, cx);
            let id = self.push_ssh_session(title, ssh::SshSession::pending(host), w, cx);
            let session = self.sessions.last_mut().unwrap();
            session.pending = Some(crate::restore::Deferred {
                wait: crate::restore::Wait::Show,
                panel: Panel::Terminal,
            });
            session.typed = ssh::duplicate_line(
                Some(shellmate_core::Protocol::Ssh),
                request.target.cwd.as_deref(),
            );
            session.restore_dir = request.target.cwd;
            self.apply_terminal_preferences(id, cx);
            self.connect_pending_ssh(id, w, cx);
            id
        } else {
            let cwd = request
                .target
                .cwd
                .as_deref()
                .filter(|s| {
                    std::path::Path::new(s).is_absolute() && std::path::Path::new(s).is_dir()
                })
                .ok_or("本机目录不存在，请重新指定 cwd")?;
            self.push_local_in(Some(PathBuf::from(cwd)), false, w, cx)
        };
        self.opened_terminal(id, cx)
    }
    fn opened_terminal(&mut self, id: usize, cx: &mut Context<Self>) -> Result<Opened, String> {
        self.sync_ai_context(cx);
        self.hub.saver.borrow_mut().mark();
        cx.notify();
        let endpoint = self.hub.catalog.session(id).ok_or("终端未能创建")?;
        Ok(Opened {
            resource: endpoint.binding.resource.ok_or("终端身份缺失")?,
            target: endpoint.target,
        })
    }
}
