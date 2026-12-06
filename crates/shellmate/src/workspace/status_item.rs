//! One application status item and its foreground action receiver.
mod model;
#[cfg(target_os = "macos")]
mod native;
#[cfg(windows)]
#[path = "status_item/windows.rs"]
mod native;

use super::streams::StreamSession;
use super::{Session, SessionKind, Workspace, group::Prompt, Hub};
use crate::updater;
use async_channel::Sender;
use gpui::App;
use model::{Action, Icon, Snapshot, Status};
use native::NativeItem;
use shellmate_store::Preference;
use shellmate_term::SessionEnd;
use std::rc::Rc;

enum MenuRequest {
    Pop,
    #[cfg(debug_assertions)]
    Dump,
}

enum Message {
    Run(Action),
    Menu(MenuRequest),
    #[cfg(windows)]
    Unavailable,
}

pub(super) struct StatusBar {
    sender: Sender<Message>,
    item: Option<Rc<NativeItem>>,
    last: Option<Icon>,
    stopped: bool,
}

impl StatusBar {
    pub(super) fn new(cx: &mut App) -> Self {
        let (sender, receiver) = async_channel::unbounded();
        cx.spawn(async move |cx| {
            while let Ok(message) = receiver.recv().await {
                if cx.update(|cx| cx.global::<Hub>().services.status_bar.borrow().stopped) { break; }
                match message {
                    Message::Run(action) => cx.update(|cx| run(action, cx)),
                    #[cfg(windows)]
                    Message::Unavailable => cx.update(|cx| {
                        if cx.global::<Hub>().services.status_bar.borrow().available() { return; }
                        // A missing Explorer icon must never leave a workspace inaccessible.
                        for entry in Hub::windows(cx).to_vec() {
                            entry.update(cx, |workspace, window, cx| {
                                if workspace.hidden { workspace.show_window(window, cx); }
                            });
                        }
                    }),
                    Message::Menu(request) => {
                        let prepared = cx.update(|cx| {
                            let hub = cx.global::<Hub>();
                            let item = hub.services.status_bar.borrow().item.clone()?;
                            let sessions = Hub::windows(cx).iter().filter_map(|e| e.workspace.upgrade())
                                .flat_map(|w| w.read(cx).status_rows(cx)).collect::<Vec<_>>();
                            let snapshots = sessions.iter().map(|(id,title,status,alert)| Snapshot { id:*id, title, status:*status, alert:*alert }).collect::<Vec<_>>();
                            Some((item, model::menu(&snapshots, cx.global::<updater::Updater>().available_version())))
                        });
                        if let Some((item, rows)) = prepared {
                            // Native menus can spin a nested event loop. Release all GPUI borrows first.
                            item.menu(rows, request);
                        }
                    }
                }
            }
        })
        .detach();
        Self {
            sender,
            item: None,
            last: None,
            stopped: false,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.item.as_ref().is_some_and(|item| item.available())
    }

    pub(super) fn prepare_hide(&self) -> bool {
        #[cfg(windows)]
        if let Some(item) = &self.item { item.refresh(); }
        self.available()
    }

    pub(super) fn shutdown(&mut self) {
        self.stopped = true;
        self.remove();
    }

    pub(super) fn remove(&mut self) {
        self.item = None;
        self.last = None;
    }

    #[cfg(debug_assertions)]
    pub(super) fn debug_click(&self) {
        if let Some(item) = &self.item {
            item.debug_click();
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn debug_menu(&self) {
        let _ = self.sender.try_send(Message::Menu(MenuRequest::Dump));
    }
}

impl Workspace {
    fn status_of(&self, s: &Session, cx: &App) -> Status {
        if s.pending.is_some() {
            return Status::Pending;
        }
        match &s.kind {
            SessionKind::Local if s.exited => Status::Ended,
            SessionKind::Local => Status::Local,
            SessionKind::Ssh(ssh) => {
                let group = if ssh.status.wants_channel() {
                    self.group(ssh.group)
                } else {
                    None
                };
                Status::ssh(
                    ssh.status,
                    group.as_ref().map_or(Prompt::None, |g| g.prompt),
                    group.is_some_and(|g| {
                        g.machine.has_connected()
                            && g.machine.phase() == crate::reconnect::Phase::Failed
                    }),
                )
            }
            SessionKind::Stream(stream) => stream_status(stream, s.terminal.read(cx).session_end()),
        }
    }

    pub(super) fn sync_status_item(&mut self, cx: &App) {
        if self.hub.status_bar.borrow().stopped { return; }
        if !self.hub.preferences.borrow().get(Preference::ShowStatusIcon) {
            self.hub.status_bar.borrow_mut().remove();
            return;
        }
        let mut statuses = self.sessions.iter().map(|s| (self.status_of(s, cx), s.alerts.marked())).collect::<Vec<_>>();
        for entry in self.peers(super::Route::All, cx) {
            if let Some(w) = entry.workspace.upgrade() {
                let peer = w.read(cx);
                statuses.extend(peer.sessions.iter().map(|s| (peer.status_of(s,cx), s.alerts.marked())));
            }
        }
        let icon = Icon::from_sessions(statuses.into_iter());
        let bar = &mut *self.hub.status_bar.borrow_mut();
        if bar.item.is_none() {
            bar.item = NativeItem::new(&bar.sender).map(Rc::new);
        }
        if bar.last != Some(icon) && let Some(item) = &bar.item {
            item.update(bar.last, icon);
            bar.last = Some(icon);
        }
    }

    fn status_rows(&self, cx: &App) -> Vec<(usize, gpui::SharedString, Status, bool)> {
        self.sessions.iter().map(|s| (s.id, s.display_title(cx), self.status_of(s, cx), s.alerts.marked())).collect()
    }

}

fn stream_status(stream: &StreamSession, end: Option<&SessionEnd>) -> Status {
    match end {
        Some(_) if stream.retry_in_flight() => Status::Reconnecting(None),
        Some(SessionEnd::Exited(Some(0))) => Status::Ended,
        Some(_) => Status::Failed,
        None if stream.connected() => Status::Connected,
        None => match &stream.snapshot {
            Some(state) if state.retrying => Status::Reconnecting(None),
            Some(_) => Status::Closed,
            None => Status::Connecting,
        },
    }
}

fn run(action: Action, cx: &mut App) {
    match action {
        Action::Show => Hub::reopen(cx),
        Action::Quit => Hub::update(cx, Workspace::request_quit),
        Action::CheckUpdate => Hub::with_restored_window(cx, updater::manual),
        Action::OpenUpdate => Hub::with_restored_window(cx, updater::open),
        Action::Tab(id) => {
            Hub::show_session(id, false, cx);
        }
        Action::Local => Hub::with_restored_workspace(cx, Workspace::open_local),
        Action::Connect => Hub::with_restored_workspace(cx, Workspace::new_host),
        Action::Settings => {
            Hub::with_restored_workspace(cx, |s, w, cx| s.open_settings(0, w, cx))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellmate_core::{Host, Protocol};

    #[test]
    fn streams_distinguish_closed_retrying_and_terminal_errors() {
        let mut host = Host::new("fixture", "fixture.invalid");
        for protocol in [Protocol::Serial, Protocol::Telnet] {
            host.protocol = protocol;
            let mut stream = StreamSession::new(host.clone());
            let error = SessionEnd::Disconnected("fixture".into());
            assert_eq!(stream_status(&stream, Some(&error)), Status::Failed);
            assert_eq!(
                stream_status(&stream, Some(&SessionEnd::Exited(Some(0)))),
                Status::Ended
            );
            if protocol == Protocol::Serial {
                assert_eq!(stream_status(&stream, None), Status::Closed);
                stream.snapshot.as_mut().unwrap().retrying = true;
                assert_eq!(stream_status(&stream, None), Status::Reconnecting(None));
                stream.snapshot.as_mut().unwrap().open = true;
            } else {
                assert_eq!(stream_status(&stream, None), Status::Connecting);
                stream.connected = true;
            }
            assert_eq!(stream_status(&stream, None), Status::Connected);
        }
    }
}
