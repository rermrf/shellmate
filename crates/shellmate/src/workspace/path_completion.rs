//! Filesystem suggestions are independent of the visible terminal and file panel.
use super::*;
use crate::runtime;
use shellmate_term::suggestion::CompletionQuery;
use std::time::Duration;

impl Workspace {
    pub(super) fn complete_terminal_path(
        &self,
        id: usize,
        query: CompletionQuery,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.iter().find(|s| s.id == id) else {
            return;
        };
        let terminal = session.terminal.clone();
        let Some(runtime) = runtime::get(cx) else {
            return;
        };
        let request = query.request.clone();
        let cwd = query.cwd.clone();
        let join = if matches!(session.kind, SessionKind::Local) {
            runtime.spawn(async move {
                static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> =
                    std::sync::OnceLock::new();
                let Ok(slot) = SLOTS
                    .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2)))
                    .clone()
                    .try_acquire_owned()
                else {
                    return vec![];
                };
                let work = tokio::task::spawn_blocking(move || {
                    let _slot = slot;
                    shellmate_core::path_completion::local_entries(
                        &request,
                        cwd.as_deref(),
                        std::env::home_dir().as_deref().and_then(|p|p.to_str()),
                    )
                });
                tokio::time::timeout(Duration::from_secs(2), work)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
                    .unwrap_or_default()
            })
        } else {
            let Some(ssh) = session.ssh().filter(|s| s.mosh.is_none()) else {
                return;
            };
            let Some(group) = self.group(ssh.group) else {
                return;
            };
            let Some(link) = group.link.as_ref() else {
                return;
            };
            let ready = link.completion_session();
            runtime.spawn(async move {
                tokio::time::timeout(Duration::from_secs(2), async move {
                    let sftp = ready.await?;
                    sftp.completion_entries(&request, cwd.as_deref()).await
                })
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
            })
        };
        let weak = terminal.downgrade();
        let job = cx.spawn(async move |_, cx| {
            let _abort = super::group::AbortOnDrop::new(join.abort_handle());
            let entries = join.await.unwrap_or_default();
            weak.update(cx, |terminal, cx| {
                terminal.complete_path(query, entries, cx)
            })
            .ok();
        });
        terminal.update(cx, |terminal, _| terminal.set_completion_job(job));
    }
}
