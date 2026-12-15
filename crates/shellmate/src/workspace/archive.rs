//! Session lifecycle, recording catalog, and immediate preferences application.
use super::*;
use shellmate_store::{Preference as P, Recording};
use shellmate_term::{archive, cast::Header};
use std::time::Instant;
pub(super) struct RunningRecording {
    pub row: Recording,
    pub start: Instant,
    #[cfg(debug_assertions)]
    pub demo_elapsed: Option<f64>,
}
impl RunningRecording {
    pub fn display_seconds(&self) -> f64 {
        #[cfg(debug_assertions)]
        if let Some(seconds) = self.demo_elapsed {
            return seconds;
        }
        self.start.elapsed().as_secs_f64()
    }
}
impl Workspace {
    pub(super) fn watch_archive_shutdown(&mut self, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.on_release(|w, cx| {
            for session in &w.sessions {
                if let Some(r) = w.hub.running_recordings.borrow_mut().remove(&session.id) {
                    let result = session.terminal.update(cx, |t, _| t.stop_recording());
                    let (duration, size) = match result {
                        Ok(Some(r)) => (r.duration, r.size),
                        _ => (
                            r.row.duration,
                            std::fs::metadata(&r.row.path).map_or(0, |m| m.len()),
                        ),
                    };
                    let _ = w.hub.store.borrow_mut().finish_recording(r.row.id, duration, size);
                }
                session.terminal.update(cx, |t, _| {
                    t.finalize_log();
                    t.flush_archives();
                });
            }
        }));
    }

    pub(super) fn finish_archives(&mut self, cx: &mut Context<Self>) {
        for id in self.sessions.iter().map(|s| s.id).collect::<Vec<_>>() {
            self.finalize_archives(id,cx);
        }
    }

    pub(super) fn start_session_archives(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_terminal_preferences(id, cx);
        if self.hub.preferences.borrow().get(P::SessionLog) {
            self.set_session_logging(id, true, cx);
        }
        if self.hub.preferences.borrow().get(P::AutoRecord)
            && let Err(e) = self.start_recording(id, cx)
        {
            push_notification_later(window, cx, Notification::error(e));
        }
    }
    pub(super) fn apply_terminal_preferences(&self, id: usize, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            s.view.update(cx, |v, cx| {
                v.copy_on_select = self.hub.preferences.borrow().get(P::CopySelection);
                v.right_click_paste = self.hub.preferences.borrow().get(P::RightPaste);
                cx.notify();
            });
            s.terminal.update(cx, |t, cx| {
                t.set_bracketed_paste(self.hub.preferences.borrow().get(P::BracketedPaste));
                t.set_prompt_highlighting(self.hub.preferences.borrow().get(P::PromptHighlight), cx);
            });
            self.refresh_terminal_suggestions(id,cx);
        }
    }
    pub(super) fn refresh_terminal_suggestions(&self,id:usize,cx:&mut Context<Self>){
        let Some(session)=self.sessions.iter().find(|s|s.id==id)else{return};
        let supported=matches!(&session.kind,SessionKind::Local)||session.host().is_some_and(|h|h.protocol==shellmate_core::Protocol::Ssh);
        let on=supported&&self.hub.preferences.borrow().get(P::GhostSuggestions)&&!self.broadcast.enabled;
        let host=session.host().map_or("local",|h|h.id.as_str());
        let rows=if on&&self.hub.preferences.borrow().get(P::History){self.hub.store.borrow().suggestion_history(host).unwrap_or_default()}else{vec![]};
        session.terminal.update(cx,|t,cx|t.set_suggestions(on,rows.into_iter().map(|r|shellmate_term::suggestion::Candidate{command:r.command,cwd:r.cwd,time:r.time,uses:r.uses}).collect(),cx));
        let ai=on&&self.hub.preferences.borrow().get(P::AiGhostSuggestions);
        session.terminal.update(cx,|t,_|t.set_ai_completion_enabled(ai));
    }
    pub(super) fn refresh_all_terminal_suggestions(&self,cx:&mut Context<Self>){for s in &self.sessions{self.refresh_terminal_suggestions(s.id,cx);}}
    fn set_session_logging(&self, id: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            let label = s.host().map_or("本机", |h| h.name.as_str());
            s.terminal
                .update(cx, |t, _| t.set_logging(on.then(|| self.hub.log_root.borrow().clone()), label));
        }
    }
    pub(super) fn start_recording(&mut self, id: usize, cx: &mut Context<Self>) -> Result<(), String> {
        if self.hub.running_recordings.borrow().contains_key(&id) {
            return Ok(());
        }
        let session = self.sessions.iter().find(|s| s.id == id).ok_or("会话已关闭")?;
        let (host, label) = session.host().map_or_else(
            || ("local".into(), "本机".into()),
            |h| (h.id.to_string(), h.name.clone()),
        );
        let now = archive::now();
        let size = session.terminal.read(cx).size();
        let (path, file) = archive::recording_file(&self.hub.data_root.borrow(), &label, now)
            .map_err(|e| format!("无法创建录制：{e}"))?;
        let title = format!("{label} · {}", archive::local_time(now, "%m-%d %H:%M"));
        let mut header = Header::new(size.cols, size.rows);
        header.timestamp = Some(now);
        header.title = Some(title.clone());
        header.env.insert("TERM".into(), "xterm-256color".into());
        if session.host().is_none() {
            let shell = session
                .terminal
                .read(cx)
                .options()
                .map_or_else(|| PtyOptions::default().shell_path(), |o| o.shell_path());
            header.env.insert("SHELL".into(), shell);
        }
        session
            .terminal
            .update(cx, |t, _| t.start_recording(path.clone(), file, &header))
            .map_err(|e| format!("无法开始录制：{e}"))?;
        let mut row = Recording {
            id: 0,
            title,
            host,
            label,
            path: path.to_string_lossy().into_owned(),
            started_at: now,
            duration: 0.,
            size: 0,
            cols: size.cols,
            rows: size.rows,
        };
        match self.hub.store.borrow_mut().add_recording(&row) {
            Ok(id) => row.id = id,
            Err(e) => {
                let _ = session.terminal.update(cx, |t, _| t.stop_recording());
                let _ = std::fs::remove_file(path);
                return Err(format!("无法保存录制索引：{e}"));
            }
        }
        self.hub.running_recordings.borrow_mut().insert(
            id,
            RunningRecording {
                row,
                start: Instant::now(),
                #[cfg(debug_assertions)]
                demo_elapsed: None,
            },
        );
        cx.notify();
        Ok(())
    }
    pub(super) fn stop_recording(
        &mut self,
        id: usize,
        cx: &mut Context<Self>,
    ) -> Result<Option<i64>, String> {
        let Some(running) = self.hub.running_recordings.borrow_mut().remove(&id) else {
            return Ok(None);
        };
        let mut duration = running.row.duration;
        let mut size = std::fs::metadata(&running.row.path).map_or(0, |m| m.len());
        let mut error = None;
        if let Some(session) = self.sessions.iter().find(|s| s.id == id) {
            match session.terminal.update(cx, |t, _| t.stop_recording()) {
                Ok(Some(result)) => {
                    duration = result.duration;
                    size = result.size;
                }
                Ok(None) => {}
                Err(e) => error = Some(format!("录制保存失败：{e}")),
            }
        }
        self.hub.store
            .borrow_mut()
            .finish_recording(running.row.id, duration, size)
            .map_err(|e| e.to_string())?;
        cx.notify();
        if let Some(e) = error {
            Err(e)
        } else {
            Ok(Some(running.row.id))
        }
    }
    pub(super) fn toggle_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.focused_session().map(|s| s.id) else {
            return;
        };
        if self.hub.running_recordings.borrow().contains_key(&id) {
            match self.stop_recording(id, cx) {
                Ok(_) => {
                    window.push_notification(Notification::success("已保存 .cast · 可在「记录」中回放"), cx)
                }
                Err(e) => window.push_notification(Notification::error(e), cx),
            }
        } else if let Err(e) = self.start_recording(id, cx) {
            window.push_notification(Notification::error(e), cx);
        }
    }
    pub(super) fn finalize_archives(&mut self, id: usize, cx: &mut Context<Self>) -> Option<String> {
        let mut error = self.stop_recording(id, cx).err();
        if let Some(s) = self.sessions.iter().find(|s| s.id == id) {
            let log_error = s.terminal.update(cx, |t, _| {
                t.finalize_log();
                t.flush_archives()
            });
            error = error.or(log_error);
        }
        error
    }
    pub(super) fn tick_archives(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_titles(window, cx);
        self.tick_attention(window, cx);
        self.poll_streams(window,cx);
        self.poll_mosh_connections(window,cx);
        let mut stopped = vec![];
        for s in &self.sessions {
            let error = s.terminal.update(cx, |t, _| t.flush_archives());
            if let Some(e) = error {
                window.push_notification(Notification::error(e), cx);
            }
            if let Some(r) = self.hub.running_recordings.borrow_mut().get_mut(&s.id) {
                if s.terminal.read(cx).recording_seconds().is_none() {
                    stopped.push(s.id);
                } else {
                    let size = std::fs::metadata(&r.row.path).map_or(0, |m| m.len());
                    r.row.duration = s.terminal.read(cx).recording_duration().unwrap_or(r.row.duration);
                    let _ = self.hub
                        .store
                        .borrow_mut()
                        .finish_recording(r.row.id, r.row.duration, size);
                }
            }
        }
        for id in stopped {
            let _ = self.stop_recording(id, cx);
        }
        if !crate::prototype_fixture() && let Some(panel) = self.hub.records_window.borrow().as_ref().filter(|r| r.owner == self.handle).and_then(|r| r.panel()) {
            let active = self.hub.running_recordings.borrow().values().map(|r| r.row.id).collect();
            panel.update(cx, |p, cx| p.sync_recordings(active, self.hub.preferences.borrow().get(P::PromptHighlight), cx));
        }
        if !self.hidden && !self.hub.running_recordings.borrow().is_empty() {
            cx.notify();
        }
    }
    pub(crate) fn set_preference(
        &mut self,
        key: P,
        value: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if key==P::AiGhostSuggestions{self.hub.store.borrow_mut().set_ai_completion(value).map_err(|e|e.to_string())?;}
        else{self.hub.store.borrow_mut().set_preference(key,value).map_err(|e|e.to_string())?;}
        self.hub.preferences.borrow_mut().set(key, value);
        if key == P::RestoreOnLaunch {
            self.restore_preference_changed(value);
        }
        for entry in self.peers(Route::All,cx) {
            cx.defer(move |cx| { entry.update(cx, |w,window,cx| w.apply_preference(key,value,window,cx)); });
        }
        self.apply_preference(key,value,window,cx);
        Ok(())
    }
    fn apply_preference(&mut self, key: P, value: bool, window: &mut Window,cx: &mut Context<Self>) {
        cx.emit(super::PreferenceChanged(key, value));
        if matches!(key, P::TabAlerts | P::SystemNotifications | P::LongCommandAlert) {
            self.alert_settings_changed(cx);
            return;
        }
        if key == P::ShowStatusIcon {
            // Restore before removing the only entry point for a hidden Windows window.
            #[cfg(windows)]
            if !value && self.hidden { self.show_window(window, cx); }
            #[cfg(any(target_os = "macos", windows))]
            self.sync_status_item(cx);
            #[cfg(target_os = "macos")]
            if self.hidden { self.sync_hidden_activation_policy(cx); }
            return;
        }
        if matches!(key, P::QuitOnWindowClose | P::ConfirmQuit | P::RestoreOnLaunch) { return; }
        if key == P::PreloadPanels && !value {
            for group in &mut *self.hub.groups.borrow_mut() {
                group.preload = None;
                group.preload_after = None;
            }
        }
        let ids = self.sessions.iter().map(|s| s.id).collect::<Vec<_>>();
        for id in ids {
            self.apply_terminal_preferences(id, cx);
            if key == P::SessionLog {
                self.set_session_logging(id, value, cx);
            }
        }
        if key == P::FollowDirectory {
            for session in &self.sessions {
                if let Some(files) = &session.files {
                    files.panel.update(cx, |p, cx| p.set_follow(value, cx));
                }
            }
        }
        if key == P::History {
            self.refresh_suggestions(cx);
        }
        self.tick_archives(window, cx);
        cx.notify();
    }
    pub(crate) fn clear_history(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        self.hub.store
            .borrow_mut()
            .clear_history()
            .map_err(|e| e.to_string())?;
        self.picker = None;
        self.refresh_suggestions(cx);
        self.refresh_all_terminal_suggestions(cx);
        for entry in self.peers(Route::All,cx){cx.defer(move|cx|{entry.update(cx,|w,_,cx|w.refresh_all_terminal_suggestions(cx));});}
        cx.notify();
        Ok(())
    }
    pub(crate) fn credentials(&self)->std::sync::Arc<shellmate_store::CredentialStore>{self.hub.secrets.clone()}
    pub(crate) fn refresh_bundle(&mut self,w:&mut Window,cx:&mut Context<Self>){self.reload_book(w,cx);self.refresh_snippets(cx);}
    pub(crate) fn export_bundle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::security::PasswordDialog::open(self.hub.secrets.clone(), crate::security::Purpose::Export,
            None, Box::new(|_, _, _| {}), window, cx);
    }

    pub(crate) fn import_bundle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        crate::security::open_import(self.hub.secrets.clone(), move |ok, window, cx| {
            if ok { workspace.update(cx, |workspace, cx| workspace.refresh_bundle(window, cx)).ok(); }
        }, window, cx);
    }
    pub(super) fn open_settings(&mut self, section: usize, window: &mut Window, cx: &mut Context<Self>) {
        crate::settings::SettingsWindow::open(
            cx.entity().downgrade(),
            self.hub.preferences.borrow().clone(),
            self.hub.secrets.clone(),
            section,
            self.hub.store.clone(),
            window,
            cx,
        );
    }
    /// Resolve at click time so moving a tab between windows cannot redirect the action.
    pub(crate) fn locate_recording(recording: i64, cx: &mut gpui::App) -> bool {
        let session = cx.global::<Hub>().services.running_recordings.borrow().iter()
            .find_map(|(&session, item)| (item.row.id == recording).then_some(session));
        let Some(session) = session else { return false };
        cx.defer(move |cx| {
            if let Some(owner) = Route::Session(session).target(cx) {
                owner.update(cx, move |ws, w, cx| {
                    if let Some(ix) = ws.sessions.iter().position(|s| s.id == session) {
                        ws.show_window(w, cx);
                        ws.activate_tab(ix, false, w, cx);
                        ws.show_panel(Panel::Terminal, w, cx);
                    }
                });
            }
        });
        true
    }

    pub(super) fn open_records(
        &mut self,
        selected: Option<i64>,
        logs: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self.hub.records_window.borrow().as_ref()
            .and_then(|records| Some((records.owner, records.panel()?)));
        if let Some((owner, panel)) = existing {
            panel.update(cx, |records, cx| records.reveal(selected, logs, cx));
            if owner != self.handle {
                cx.defer(move |cx| {
                    if let Some(entry) = Hub::entry(owner, cx) {
                        entry.update(cx, Workspace::show_window);
                    }
                });
            }
            return;
        }
        let active = self.hub.running_recordings.borrow().values().map(|r| r.row.id).collect();
        let view = crate::records::panel::RecordsWindow::open(
            self.hub.store.clone(),
            self.hub.log_root.borrow().clone(),
            selected,
            logs,
            active,
            window,
            cx,
        );
        *self.hub.records_window.borrow_mut() = Some(view);
    }
}
