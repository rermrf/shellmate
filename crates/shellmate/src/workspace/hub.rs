//! Application-owned services and routing to the current owner of a tab.
use super::*;
use gpui::{AnyWindowHandle, Global, WeakEntity};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::time::Duration;

#[derive(Default)]
pub(super) struct Ids(Cell<usize>);

impl Ids {
    pub(super) fn allocate(&self) -> usize {
        let id = self.0.get().checked_add(1).expect("id space exhausted");
        self.0.set(id);
        id
    }
}

pub(super) struct Services {
    pub store: shellmate_store::SharedStore,
    pub secrets: Arc<shellmate_store::CredentialStore>,
    pub catalog:crate::ai::session_catalog::Catalog,
    pub conversations:crate::ai::conversation_manager::Manager,
    pub book: RefCell<Rc<HostBook>>,
    pub preferences: RefCell<shellmate_store::Preferences>,
    pub data_root: RefCell<PathBuf>,
    _memory_fixture: Option<tempfile::TempDir>,
    pub log_root: RefCell<PathBuf>,
    pub library_is_temporary: bool,
    pub user_host: RefCell<SharedString>,
    pub pending_forms: RefCell<HashMap<HostId, (connect::Endpoint, connect::FormCredential)>>,
    pub temporary_hosts: RefCell<HashMap<HostId, shellmate_core::Host>>,
    pub groups: RefCell<Vec<group::ConnGroup>>,
    pub local_monitor: RefCell<Option<group::GroupMonitor>>,
    pub forward_grants: shellmate_forward::GrantMemory,
    pub session_ids: Ids,
    pub group_ids: Ids,
    pub recent_sessions: RefCell<Vec<usize>>,
    pub running_recordings: RefCell<HashMap<usize, archive::RunningRecording>>,
    pub records_window: RefCell<Option<crate::records::panel::OpenRecords>>,
    pub quit_dialog: RefCell<Option<WeakEntity<crate::dialogs::quit::QuitDialog>>>,
    /// The workspace windows that are the active window now. Shellmate is in front while it is not empty.
    pub active_windows: RefCell<HashSet<gpui::WindowId>>,
    /// When the record of the session is written (`restore.rs`).
    pub saver: RefCell<crate::restore::Saver>,
    /// The count the Dock icon shows.
    #[cfg(target_os = "macos")]
    pub dock_badge: Cell<usize>,
    #[cfg(any(target_os = "macos", windows))]
    pub status_bar: RefCell<status_item::StatusBar>,
}

#[derive(Clone)]
pub(crate) struct Entry {
    pub handle: AnyWindowHandle,
    pub(super) number: usize,
    pub workspace: WeakEntity<Workspace>,
}

impl Entry {
    pub(super) fn update<R>(
        &self,
        cx: &mut App,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> Option<R> {
        let workspace = self.workspace.upgrade()?;
        self.handle
            .update(cx, |_, window, cx| {
                workspace.update(cx, |s, cx| run(s, window, cx))
            })
            .ok()
    }
}

#[derive(Clone, Copy)]
pub(super) enum Route {
    All,
    Group(usize),
    Session(usize),
    Local,
}

impl Route {
    fn matches(self, workspace: &Workspace) -> bool {
        matches!(self, Self::All)
            || workspace.sessions.iter().any(|s| {
                self.includes(
                    s.id,
                    s.ssh().map(|ssh| ssh.group),
                    matches!(s.kind, SessionKind::Local),
                )
            })
    }
    fn includes(self, session: usize, group: Option<usize>, local: bool) -> bool {
        match self {
            Self::All => true,
            Self::Group(id) => group == Some(id),
            Self::Session(id) => session == id,
            Self::Local => local,
        }
    }

    pub(super) fn target(self, cx: &App) -> Option<Entry> {
        Hub::windows(cx)
            .iter()
            .find(|e| {
                e.workspace
                    .upgrade()
                    .is_some_and(|w| self.matches(w.read(cx)))
            })
            .cloned()
    }

    /// Resolve after an await, when the tab or its sibling may be in a different window.
    pub(super) fn deliver<R>(
        self,
        cx: &mut gpui::AsyncApp,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> Option<R> {
        cx.update(|cx| self.target(cx)?.update(cx, run))
    }
}

pub(crate) struct Hub {
    pub(super) services: Rc<Services>,
    windows: Vec<Entry>,
    pub(super) tab_drag: tab_drag::TabDrag,
    window_ids: Ids,
    _timer: gpui::Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Global for Hub {}

fn make_recent<T>(entries: &mut [T], matches: impl Fn(&T) -> bool) {
    if let Some(index) = entries.iter().position(matches) {
        entries[..=index].rotate_right(1);
    }
}

fn first_other<T, K: PartialEq>(entries: &[T], source: K, key: impl Fn(&T) -> K) -> Option<&T> {
    entries.iter().find(|entry| key(entry) != source)
}

impl Hub {
    pub(crate) fn ai_services(cx:&App)->(crate::ai::session_catalog::Catalog,crate::ai::conversation_manager::Manager){let s=&cx.global::<Self>().services;(s.catalog.clone(),s.conversations.clone())}
    pub fn init(store: HostStore, temporary: bool, cx: &mut App) {
        let preferences = store.preferences().unwrap_or_default();
        cx.set_global(theme::DefaultFontSize(f32::from(preferences.terminal_font_size)));
        let saver = crate::restore::Saver::new(preferences.get(shellmate_store::Preference::RestoreOnLaunch) && !restore::demo_run());
        let store = shellmate_store::SharedStore::new(store);
        let secrets = crate::security::coordinator(store.clone());
        let catalog=super::ai::session_catalog(cx);
        crate::updater::init(store.clone(), cx);
        let activity = secrets.clone();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            activity.activity();
            if event.keystroke.key == "escape" {
                tab_drag::escape(window, cx);
            }
        });
        let closed = cx.on_window_closed(|cx, id| {
            crate::dialogs::modal::forget_window(id, cx);
            tab_drag::window_closed(id, cx);
            cx.global::<Self>().services.set_window_active(id, false);
            cx.global::<Self>().services.saver.borrow_mut().mark();
            let windows = &mut cx.global_mut::<Self>().windows;
            if let Some(ix) = windows.iter().position(|e| e.handle.window_id() == id) {
                windows.remove(ix);
                log::info!("window closed {}", id.as_u64());
                Self::update(cx, |s, _, cx| {
                    s.last_menu_state = None;
                    s.sync_menus(cx);
                    cx.notify();
                });
            }
        });
        let timer = cx.spawn(async |cx| {
            let mut swept = None::<std::time::Instant>;
            let mut ai_attention=(0,0);
            let mut ai_status=std::collections::BTreeMap::<String,(bool,usize)>::new();
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                cx.update(|cx| {
                    let hub = cx.global::<Self>();
                    super::ai::refresh_catalog(cx);
                    if swept.is_none_or(|last| last.elapsed() >= Duration::from_secs(86400)) {
                        let root = hub.services.data_root.borrow().clone();
                        // Demo/temp libraries never inspect the production app directory.
                        if !hub.services.library_is_temporary
                            && let Some(runtime) = crate::runtime::get(cx)
                        {
                            runtime.spawn(async move {
                                if let Err(e) = shellmate_core::ai_output::sweep(
                                    &root,
                                    std::time::SystemTime::now(),
                                ) {
                                    log::warn!("AI output retention: {e}");
                                }
                            });
                        }
                        swept = Some(std::time::Instant::now());
                    }
                    let locked = hub.services.secrets.tick();
                    let mut ai_notices=Vec::new();
                    let live=hub.services.conversations.list();
                    ai_status.retain(|id,_|live.iter().any(|r|&r.id==id));
                    for runtime in live {
                        let data=runtime.data.lock().unwrap();
                        let approvals=data.approvals.values().filter(|a|a.reply.as_ref().is_some_and(|r|!r.is_closed())).count();
                        let active=data.model.busy||runtime.tasks.has_running();
                        let previous=ai_status.insert(runtime.id.clone(),(active,approvals));
                        let title=data.model.conversation.turns().first().map(|t|t.user.question.chars().take(28).collect::<String>()).unwrap_or_else(||"AI 对话".into());
                        if approvals>previous.map_or(0,|s|s.1) {
                            let target=data.approvals.values().find_map(|a|a.call.destination.as_ref()).map(|t|t.label.as_str()).unwrap_or("任务目标");
                            ai_notices.push((runtime.id.clone(),format!("{title} · {target} 等待批准")));
                        }else if previous.is_some_and(|s|s.0)&&!active&&!data.paused&&data.error.is_none(){
                            ai_notices.push((runtime.id.clone(),format!("{title} · {}",if data.model.error.is_some(){"需要处理"}else{"任务已结束"})));
                        }
                    }
                    let current_attention=hub.services.conversations.attention();
                    let ai_changed=ai_attention!=current_attention;
                    ai_attention=current_attention;
                    for (ix, entry) in hub.windows.clone().into_iter().enumerate() {
                        entry.update(cx, |s, w, cx| {
                            if ix == 0 && locked {
                                w.push_notification(Notification::info("凭据库已锁定"), cx);
                            }
                            s.tick_archives(w, cx);
                            if ix==0 {for(id,message)in &ai_notices{
                                if s.ai_open && s.ai_drawer.as_ref().is_some_and(|d|d.read(cx).conversation_id()==id){continue;}
                                let id=id.clone();let workspace=cx.entity().downgrade();
                                w.push_notification(Notification::info(message.clone()).on_click(move|_,w,cx|{let id=id.clone();let workspace=workspace.clone();w.defer(cx,move|_,cx|open_ai_conversation(workspace,id,cx));}),cx);
                            }}
                            if ai_changed { cx.notify(); }
                        });
                    }
                    // A change that was marked since the last look is written (at most every few seconds).
                    Self::flush_snapshot(cx);
                });
            }
        });
        // A click on a system notification brings its session forward. Registering this also lets a
        // click that launched the app reach it; outside an app bundle the platform logs that there
        // are no system notifications and nothing else happens.
        cx.on_system_notification_response(|response, cx| Self::notification_clicked(&response.tag, cx));
        // The record of the session is written once more as the app quits.
        cx.on_app_quit(|cx| {
            #[cfg(any(target_os = "macos", windows))]
            cx.global::<Self>().services.status_bar.borrow_mut().shutdown();
            cx.global::<Self>().services.conversations.stop_all();
            Self::save_snapshot_at_quit(cx);
            Self::update(cx, |s, _, cx| {
                if let Some(drawer) = &s.ai_drawer {
                    drawer.update(cx, |d, cx| d.stop(cx));
                }
            });
            // Let runtime cancellation reap local process groups and close channels.
            cx.background_executor().timer(Duration::from_millis(100))
        })
        .detach();
        #[cfg(any(target_os = "macos", windows))]
        let status_bar = status_item::StatusBar::new(cx).into();
        let memory_fixture = crate::prototype_fixture().then(|| tempfile::tempdir().expect("prototype memory root"));
        let data_root = memory_fixture.as_ref().map_or_else(shellmate_term::archive::data_root, |d| d.path().to_path_buf());
        cx.set_global(Self {
            services: Rc::new(Services {
                store,
                secrets,
                catalog,
                conversations:Default::default(),
                preferences: preferences.into(),
                book: Default::default(),
                library_is_temporary: temporary,
                user_host: RefCell::new(user_at_host().into()),
                data_root: data_root.into(),
                _memory_fixture: memory_fixture,
                log_root: shellmate_term::archive::log_root().into(),
                groups: Default::default(),
                pending_forms: Default::default(),
                temporary_hosts: Default::default(),
                local_monitor: Default::default(),
                forward_grants: shellmate_forward::GrantMemory::new(),
                session_ids: Default::default(),
                group_ids: Default::default(),
                recent_sessions: Default::default(),
                running_recordings: Default::default(),
                records_window: Default::default(),
                quit_dialog: Default::default(),
                active_windows: Default::default(),
                saver: RefCell::new(saver),
                #[cfg(target_os = "macos")]
                dock_badge: Cell::new(0),
                #[cfg(any(target_os = "macos", windows))]
                status_bar,
            }),
            windows: Vec::new(),
            tab_drag: Default::default(),
            window_ids: Ids::default(),
            _timer: timer,
            _subscriptions: vec![closed, keys],
        });
    }

    pub(crate) fn windows(cx: &App) -> &[Entry] {
        cx.try_global::<Self>()
            .map_or(&[], |hub| hub.windows.as_slice())
    }

    pub(super) fn entry(handle: AnyWindowHandle, cx: &App) -> Option<Entry> {
        Self::windows(cx).iter().find(|entry| entry.handle == handle).cloned()
    }

    pub(super) fn most_recent_other(source: AnyWindowHandle, cx: &App) -> Option<Entry> {
        first_other(Self::windows(cx), source, |entry| entry.handle).cloned()
    }

    pub fn install(handle: AnyWindowHandle, workspace: &Entity<Workspace>, focus: bool, cx: &mut App) {
        let workspace = workspace.downgrade();
        let hub = cx.global_mut::<Self>();
        hub.windows.push(Entry {
            handle,
            number: hub.window_ids.allocate(),
            workspace: workspace.clone(),
        });
        hub.services.saver.borrow_mut().mark();
        if focus {
            Self::activated(handle, cx);
        }
        log::info!("window opened {}", handle.window_id().as_u64());
        handle
            .update(cx, |_, w, cx| {
                w.on_window_should_close(cx, move |w, cx| {
                    workspace.update(cx, |s, cx| s.close_window(w, cx)).ok();
                    false
                })
            })
            .expect("newly opened workspace window");
    }

    pub(super) fn activated(handle: AnyWindowHandle, cx: &mut App) {
        make_recent(&mut cx.global_mut::<Self>().windows, |e| e.handle == handle);
    }

    /// Finalize each window's archives before a confirmed quit or updater restart.
    pub(crate) fn quit(cx: &mut App) {
        cx.defer(|cx| {
            for entry in Self::windows(cx).to_vec() {
                if let Some(workspace) = entry.workspace.upgrade() {
                    workspace.update(cx, Workspace::finish_archives);
                }
            }
            cx.quit();
        });
    }

    pub(crate) fn update(
        cx: &mut App,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        cx.defer(move |cx| {
            if let Some(entry) = Self::windows(cx).first().cloned() {
                entry.update(cx, run);
            }
        });
    }

    pub(super) fn with_restored_workspace(
        cx: &mut App,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        Self::update(cx, move |s, w, cx| {
            s.show_window(w, cx);
            run(s, w, cx);
        });
    }
    pub(crate) fn with_restored_window(
        cx: &mut App,
        run: impl FnOnce(&mut Window, &mut App) + 'static,
    ) {
        Self::with_restored_workspace(cx, move |_, w, cx| run(w, cx));
    }
    /// Where session logs are written.
    pub(crate) fn log_root(cx: &App) -> PathBuf {
        cx.try_global::<Self>()
            .map_or_else(shellmate_term::archive::log_root, |hub| hub.services.log_root.borrow().clone())
    }

    pub(crate) fn reopen(cx: &mut App) {
        Self::update(cx, Workspace::show_window);
    }
}

impl Workspace {
    /// Apply a projection to each owning workspace once. The callback only updates local views.
    pub(super) fn project(
        &mut self,
        route: Route,
        cx: &mut Context<Self>,
        mut apply: impl FnMut(&mut Workspace, &mut Context<Workspace>),
    ) {
        for entry in self.peers(route, cx) {
            if let Some(w) = entry.workspace.upgrade() {
                w.update(cx, &mut apply);
            }
        }
        apply(self, cx);
    }

    /// The caller already holds its own entity. Only inspect peers here.
    pub(super) fn peers(&self, route: Route, cx: &App) -> Vec<Entry> {
        Hub::windows(cx)
            .iter()
            .filter(|e| {
                e.handle != self.handle
                    && e.workspace
                        .upgrade()
                        .is_some_and(|w| route.matches(w.read(cx)))
            })
            .cloned()
            .collect()
    }
}

pub(crate) fn open_ai_conversation(workspace:WeakEntity<Workspace>,id:String,cx:&mut App){if let Some(workspace)=workspace.upgrade(){let handle=workspace.read(cx).handle;let _=handle.update(cx,|_,w,cx|workspace.update(cx,|s,cx|s.select_ai_conversation(&id,w,cx)));}}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocators_are_shared_across_window_handles() {
        let sessions = Rc::new(Ids::default());
        let groups = Rc::new(Ids::default());
        let first = (sessions.clone(), groups.clone());
        let second = (sessions, groups);
        assert_eq!(
            (first.0.allocate(), second.0.allocate(), first.0.allocate()),
            (1, 2, 3)
        );
        assert_eq!((second.1.allocate(), first.1.allocate()), (1, 2));
    }

    #[test]
    fn activation_promotes_once_and_preserves_the_order_of_peers() {
        let mut entries = [3, 2, 1];
        for key in [1, 3, 3, 4] {
            make_recent(&mut entries, |id| *id == key);
        }
        assert_eq!(entries, [3, 1, 2]);
    }

    #[test]
    fn moving_all_tabs_uses_the_most_recent_other_window() {
        let windows = [3, 1, 2];
        assert_eq!(first_other(&windows, 3, |id| *id), Some(&1));
        assert_eq!(first_other(&windows, 1, |id| *id), Some(&3));
        assert_eq!(first_other(&[3], 3, |id| *id), None);
    }

    #[test]
    fn group_targets_follow_membership_in_activation_order() {
        let mut windows = [
            vec![(1, Some(4)), (2, Some(4))],
            vec![(3, Some(9))],
            vec![(4, Some(4))],
        ];
        let targets = |windows: &[Vec<(usize, Option<usize>)>]| {
            windows
                .iter()
                .enumerate()
                .filter(|(_, tabs)| {
                    tabs.iter()
                        .any(|(id, g)| Route::Group(4).includes(*id, *g, false))
                })
                .map(|(ix, _)| ix)
                .collect::<Vec<_>>()
        };
        assert_eq!(targets(&windows), [0, 2]);
        let tab = windows[0].remove(0);
        windows[1].push(tab);
        assert_eq!(targets(&windows), [0, 1, 2]);
        windows[0].clear();
        assert_eq!(targets(&windows), [1, 2]);
    }
}
