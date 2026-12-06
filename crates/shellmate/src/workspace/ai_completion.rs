//! Automatic inline suggestions use an independent, tool-free model request.
use super::*;
use shellmate_store::{SharedStore, ai::Settings};
use shellmate_term::suggestion::AiCompletionQuery;
use std::time::{Duration, Instant};

fn allowed(db: &SharedStore, expected: &Settings) -> bool {
    let db = db.borrow();
    db.ai_completion_settings().ok().is_some_and(|current| {
        current.provider == expected.provider && current.model == expected.model
    }) && db
        .preferences()
        .is_ok_and(|p| p.get(shellmate_store::Preference::GhostSuggestions))
        && db.ai_completion_allowed(expected).unwrap_or(false)
}
struct Rate {
    busy: bool,
    last: Option<Instant>,
}
static RATE: std::sync::Mutex<Rate> = std::sync::Mutex::new(Rate {
    busy: false,
    last: None,
});
struct Permit;
impl Permit {
    fn acquire() -> Option<Self> {
        let mut rate = RATE.lock().ok()?;
        if rate.busy
            || rate
                .last
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            return None;
        }
        rate.busy = true;
        rate.last = Some(Instant::now());
        Some(Self)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut rate) = RATE.lock() {
            rate.busy = false;
        }
    }
}

impl Workspace {
    pub(crate) fn ai_completion_configuration_changed(&mut self, cx: &mut Context<Self>) {
        let key = shellmate_store::Preference::AiGhostSuggestions;
        let enabled = self
            .hub
            .store
            .borrow()
            .preferences()
            .is_ok_and(|p| p.get(key));
        self.hub.preferences.borrow_mut().set(key, enabled);
        self.project(super::Route::All, cx, move |w, cx| {
            w.refresh_all_terminal_suggestions(cx);
            cx.emit(super::PreferenceChanged(key, enabled));
        });
    }
    pub(super) fn complete_terminal_ai(
        &self,
        id: usize,
        query: AiCompletionQuery,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.iter().find(|s| s.id == id) else {
            return;
        };
        let kind = match &session.kind {
            SessionKind::Local => match session.terminal.read(cx).options().map(|o| shellmate_core::platform::shell_kind(&o.shell_path())) {
                Some(shellmate_core::platform::Shell::PowerShell) => "powershell",
                Some(shellmate_core::platform::Shell::Cmd) => "cmd",
                _ => "local",
            },
            SessionKind::Ssh(ssh) if ssh.mosh.is_none() => "ssh",
            _ => return,
        };
        let terminal = session.terminal.clone();
        if !terminal.read(cx).ai_completion_current(&query) || self.hub.secrets.is_locked() {
            return;
        }
        let db = self.hub.store.clone();
        let Ok(settings) = db.borrow().ai_completion_settings() else {
            return;
        };
        if !allowed(&db, &settings) {
            return;
        }
        let Some(runtime) = crate::runtime::get(cx) else {
            return;
        };
        let secrets = self.hub.secrets.clone();
        let weak = terminal.downgrade();
        let job = cx.spawn(async move |_, cx| {
            let manager = secrets.clone();
            let mut completion_settings = settings.clone();
            completion_settings.reasoning = shellmate_ai::ReasoningLevel::Default;
            let config = cx
                .background_executor()
                .spawn(async move {
                    crate::ai::model::load_config(&completion_settings, manager.as_ref())
                })
                .await;
            let Ok(config) = config else { return };
            if !allowed(&db, &settings)
                || secrets.is_locked()
                || !weak
                    .update(cx, |t, _| t.ai_completion_current(&query))
                    .unwrap_or(false)
            {
                return;
            }
            let Some(permit) = Permit::acquire() else {
                return;
            };
            let request = query.clone();
            let join = runtime.spawn(async move {
                let _permit = permit;
                let client = shellmate_ai::RigClient::new(&config).ok()?;
                client
                    .inline_completion(&request.prefix, request.cwd.as_deref(), kind)
                    .await
                    .ok()
                    .flatten()
            });
            let _abort = super::group::AbortOnDrop::new(join.abort_handle());
            let Some(suffix) = join.await.ok().flatten() else {
                return;
            };
            if !allowed(&db, &settings) || secrets.is_locked() {
                return;
            }
            weak.update(cx, |t, cx| t.complete_ai(query, suffix, cx))
                .ok();
        });
        terminal.update(cx, |t, _| t.set_ai_completion_job(job));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changed_provider_model_or_disabled_settings_reject_pending_results() {
        let db = SharedStore::new(shellmate_store::HostStore::open_in_memory().unwrap());
        let settings = Settings {
            model: "fixture".into(),
            ..Default::default()
        };
        db.borrow_mut().save_ai_settings(&settings).unwrap();
        assert!(!allowed(&db, &settings));
        db.borrow_mut().set_ai_completion(true).unwrap();
        assert!(allowed(&db, &settings));
        db.borrow_mut().set_ai_completion_model(&settings.provider,Some("quick-model")).unwrap();
        assert!(!allowed(&db,&settings),"pending main-model response is obsolete");
        let inline=db.borrow().ai_completion_settings().unwrap();assert!(allowed(&db,&inline));assert_eq!(inline.model,"quick-model");
        db.borrow_mut().set_ai_completion_model(&settings.provider,None).unwrap();
        let mut other = settings.clone();
        other.model = "other".into();
        db.borrow_mut().save_ai_settings(&other).unwrap();
        assert!(!allowed(&db, &settings));
        db.borrow_mut().save_ai_settings(&settings).unwrap();
        db.borrow_mut()
            .set_preference(shellmate_store::Preference::GhostSuggestions, false)
            .unwrap();
        assert!(!allowed(&db, &settings));
    }
}
