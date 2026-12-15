//! Root view: sidebar + session tabs + active session panel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::assets::IconName as Lucide;
use crate::icons::AppIcon;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::component::tooltip::Tooltip;
use gpui::component::{Icon, WindowExt as _};
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, KeyBinding, KeyDownEvent,
    MouseButton, MouseUpEvent, SharedString, Subscription, Window, actions, div, px,
};
use shellmate_core::{HostBook, HostId};
use shellmate_store::{HostStore, SecretStore};
use shellmate_term::colors::to_hsla;
use shellmate_term::view::ToggleSearch;
use shellmate_term::{PtyOptions, Terminal, TerminalEvent, TerminalView};

use crate::connect;
use crate::editor::view::FileEditor;
use crate::sidebar::{Active, LiveStatus, Sidebar, SidebarEvent, SidebarMotion};
use crate::theme::{self, ActivePalette, CARD_RADIUS};
use crate::ui::{SegmentItem, card_shadow, dot, item_shadow, toolbar_button, window_drag_area};

mod attention;
pub(crate) mod caption;
mod window_controls;
mod files;
pub(crate) mod hub;
mod transfer;
mod tab_drag;
mod tab_menu;
mod titles;
mod zoom;
#[cfg(target_os = "macos")]
pub(crate) mod window_scale;
pub(crate) use hub::Hub;
use hub::{Services, Route};
mod forward;
mod group;
mod latency;
mod hosts;
mod monitor;
mod productivity;
mod multi;
mod archive;
mod command_records;
mod path_completion;
mod ai_completion;
#[cfg(debug_assertions)]
mod proto;
#[cfg(debug_assertions)]
mod archive_demo;
mod ssh;
mod streams;
#[cfg(any(target_os = "macos", windows))]
mod status_item;
mod mosh;
mod ai;
mod ai_recovery;
mod drawer_resize;
mod drawer_motion;
mod menu_actions;
pub(crate) mod lifecycle;
pub(crate) mod close_guard;
pub(crate) mod open_urls;
pub(crate) mod restore;

actions!(
    shellmate,
    [
        NewLocalTerminal,
        NewWindow,
        DuplicateSession,
        CloseTab,
        NextTab,
        PreviousTab,
        ToggleSidebar,
        ToggleTheme,
        FocusHostSearch,
        OpenPalette,
        Quit
    ]
);

const CONTEXT: &str = "Workspace";

/// The setting that remembers the sidebar collapsed to its rail (`1`) across restarts.
const SIDEBAR_COLLAPSED: &str = "sidebar_collapsed";

pub fn init(cx: &mut App) {
    crate::productivity::panel::init(cx);
    crate::productivity::broadcast::init(cx);
    crate::productivity::session_menu::init(cx);
    tab_menu::init(cx);
    cx.bind_keys(bindings());
}

pub(crate) fn bindings() -> Vec<KeyBinding> {
    use crate::menus::*;
    vec![
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-t"), NewLocalTerminal, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-shift-n"), NewWindow, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-shift-t"), DuplicateSession, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-w"), CloseTab, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-shift-]"), NextTab, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-shift-["), PreviousTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-tab", NextTab, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-ctrl-s"), ToggleSidebar, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-k"), OpenPalette, Some(CONTEXT)),
        // ⌃R stays with the shell's reverse search; the app's history has its own key.
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-y"), History, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-,"), Settings, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-n"), NewConnection, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-d"), ToggleSplit, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("alt-cmd-1"), ShowTerminal, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("alt-cmd-2"), ShowFiles, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("alt-cmd-3"), ShowForward, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("alt-cmd-4"), ShowMonitor, Some(CONTEXT)),
        // The menu shows the first key of an action: ⌘= is the one without Shift, ⌘+ is the same key with it.
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-="), IncreaseFontSize, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-+"), IncreaseFontSize, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd--"), DecreaseFontSize, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-0"), ResetFontSize, Some(CONTEXT)),
        KeyBinding::new(shellmate_core::platform::terminal_shortcut("cmd-/"), ShowShortcuts, Some(CONTEXT)),
    ]
}

/// The panels a session can show. Only SSH sessions get more than the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Panel {
    Terminal,
    Files,
    Forward,
    Monitor,
}

impl Panel {
    pub(crate) fn supported(self, protocol: Option<shellmate_core::Protocol>) -> bool {
        self == Panel::Terminal || (protocol.is_none() && (self == Panel::Files || (cfg!(any(target_os = "macos", windows)) && self == Panel::Monitor))) || matches!(protocol, Some(shellmate_core::Protocol::Ssh | shellmate_core::Protocol::Mosh))
    }
    const ALL: [Panel; 4] = [Panel::Terminal, Panel::Files, Panel::Forward, Panel::Monitor];

    fn label(self) -> &'static str {
        match self {
            Panel::Terminal => "终端",
            Panel::Files => "文件",
            Panel::Forward => "端口转发",
            Panel::Monitor => "监控",
        }
    }

    /// Why the panel is unavailable for a local session (prototype wording).
    fn local_hint(self) -> &'static str {
        match self {
            Panel::Terminal | Panel::Files => "",
            Panel::Forward => "本机会话没有 SSH 连接，端口转发请在 SSH 会话中设置",
            Panel::Monitor => "此会话不支持监控",
        }
    }
}

/// What a session is connected to.
enum SessionKind {
    Local,
    Stream(Box<streams::StreamSession>),
    Ssh(Box<ssh::SshSession>),
}

struct Session {
    resource_id: String,
    ai_alive: Arc<std::sync::atomic::AtomicBool>,
    id: usize,
    title: SharedString,
    local_title: Option<SharedString>,
    view: Entity<TerminalView>,
    terminal: Entity<Terminal>,
    /// The local shell exited (SSH sessions track their state in [`ssh::SshSession`]).
    exited: bool,
    panel: Panel,
    /// The file panel, made the first time the tab shows it.
    files: Option<files::FilesTab>,
    /// The port forwarding panel, made the first time the tab shows it (SSH tabs only).
    forward: Option<forward::ForwardTab>,
    /// The monitor panel, made the first time the tab shows it (SSH tabs only).
    monitor: Option<monitor::MonitorTab>,
    /// A command line to type into the shell as soon as it is there (a tab opened for a command: strace, du,
    /// or a `sudo` command the user has to type the password for).
    typed: Option<ssh::TypedLine>,
    typing: Option<gpui::Task<()>>,
    kind: SessionKind,
    /// What happened in the background since somebody last looked: the tab dot and system notification.
    alerts: attention::Alerts,
    /// A local session's foreground command, followed to notice one that ran long and ended.
    long: attention::LongCommand,
    /// A restored remote tab that has not connected yet, and what it waits for.
    pending: Option<crate::restore::Deferred>,
    /// The directory a restored remote tab was saved with, until its `cd` line (`typed`) has been typed
    /// into a connected shell. The record of the session keeps it until then, whether the tab has been
    /// shown or not and whether its first connection worked or not.
    restore_dir: Option<String>,
    _subscription: Option<Subscription>,
}

impl Drop for Session {
    fn drop(&mut self) { self.ai_alive.store(false, std::sync::atomic::Ordering::Release); }
}

impl Session {
    fn supports_panel(&self, panel: Panel) -> bool {
        panel.supported(self.host().map(|host| host.protocol))
    }

    fn duplicable(protocol: Option<shellmate_core::Protocol>) -> bool {
        protocol != Some(shellmate_core::Protocol::Serial)
    }

    fn host(&self) -> Option<&shellmate_core::Host> { match &self.kind {SessionKind::Ssh(s)=>Some(&s.host),SessionKind::Stream(s)=>Some(&s.host),SessionKind::Local=>None} }
    fn stream_connected(&self)->bool { match &self.kind {SessionKind::Stream(s)=>s.connected(),_=>true} }
    fn ssh(&self) -> Option<&ssh::SshSession> {
        match &self.kind {
            SessionKind::Ssh(ssh) => Some(ssh),
            SessionKind::Local | SessionKind::Stream(_) => None,
        }
    }
}

pub struct Workspace {
    hub: Rc<Services>,
    handle: gpui::AnyWindowHandle,
    hidden: bool,
    close_dialog: Option<crate::dialogs::modal::Handle>,
    last_menu_state: Option<(crate::menus::MenuState, Option<menu_actions::Available>)>,
    hidden_focus_actions: Vec<&'static str>,
    sidebar: Entity<Sidebar>,
    sessions: Vec<Session>,
    connection_prompts: HashMap<usize, ssh::OpenConnectionPrompt>,
    clash_dialogs: HashMap<usize, (usize, shellmate_sftp::transfer::ItemId, crate::dialogs::modal::Handle)>,
    commands: Entity<crate::productivity::panel::Drawer>,
    commands_open: bool,
    ai_drawer: Option<Entity<crate::ai::panel::Drawer>>,
    ai_views:HashMap<String,Entity<crate::ai::panel::Drawer>>,
    ai_open: bool,
    ai_drawer_width: f32,
    ai_drawer_drag: drawer_resize::Drag,
    drawer_motion: drawer_motion::DrawerMotion,
    broadcast: crate::productivity::multi::Broadcast,
    broadcast_bar: Entity<crate::productivity::broadcast::BroadcastBar>,
    split: crate::productivity::multi::Split,
    session_menu: Option<multi::OpenSessionMenu>,
    tab_menu: Option<tab_menu::TabMenu>,
    tab_strip: tab_drag::TabStrip,
    /// Tab width held while the pointer is over the tab bar.
    tab_hold: crate::tabs::Hold,
    /// This window's terminal font size in points while it is zoomed (⌘= ⌘− ⌘0); `None` follows the
    /// default size of the settings. Never saved.
    font_size: Option<f32>,
    /// Where this window is (kept up to date as it moves, for the record of the session).
    located: Option<crate::restore::Located>,
    /// What the record of the session looked at last time the window changed; see `restore.rs`.
    snapshot_sig: u64,
    #[cfg(debug_assertions)]
    review_confirmation: Option<gpui::WeakEntity<crate::productivity::panel::Confirmation>>,
    #[cfg(debug_assertions)]
    live_review: bool,
    picker: Option<Entity<crate::productivity::panel::Picker>>,
    picker_subscription: Option<Subscription>,
    monitor_frozen: bool,
    active: Option<usize>,
    sidebar_open: bool,
    sidebar_motion: SidebarMotion,
    focus_handle: FocusHandle,
    /// The editor modal, if one is open (one at a time per window).
    editor: Option<(usize, Entity<FileEditor>)>,
    _editor_subscription: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

pub(crate) struct PreferenceChanged(pub shellmate_store::Preference, pub bool);

impl gpui::EventEmitter<PreferenceChanged> for Workspace {}
pub(crate) use zoom::TerminalFontSizeChanged;
pub(crate) struct CloseWindowPreferenceChanged(pub shellmate_store::CloseWindowWithSessions);
impl gpui::EventEmitter<CloseWindowPreferenceChanged> for Workspace {}

/// Shows a notification once the window's root view exists: notifications cannot be pushed
/// while the root view is still being built (`Workspace::new`).
fn push_notification_later(window: &mut Window, cx: &mut App, notification: Notification) {
    window.defer(cx, move |window, cx| window.push_notification(notification, cx));
}

impl Workspace {
    /// `store_notice` is shown once when the host library could not be opened and
    /// `store` is a temporary in-memory fallback.
    pub fn new(store_notice: Option<String>, first: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<Hub>().services.clone();
        let book = hub.book.borrow().clone();
        let store = hub.store.borrow();
        // The sidebar comes back the way it was left.
        let collapsed = match store.setting(SIDEBAR_COLLAPSED) {
            Ok(value) => value.as_deref() == Some("1"),
            Err(err) => {
                log::warn!("could not read the sidebar setting: {err}");
                false
            }
        };
        let ai_drawer_width = drawer_resize::stored_width(store.setting(drawer_resize::SETTING).ok().flatten().as_deref());
        let sidebar = cx.new(|cx| Sidebar::new(book.clone(), hub.store.clone(), window, cx));
        sidebar.update(cx, |sidebar, cx| sidebar.set_collapsed(collapsed, cx));
        let commands = cx.new(|_| crate::productivity::panel::Drawer {
            groups: store.snippets().unwrap_or_default(),
            scroll: gpui::ScrollHandle::new(),
            broadcast: Default::default(),
        });
        let broadcast_bar=cx.new(|cx|crate::productivity::broadcast::BroadcastBar::new(window,cx));
        let subscriptions = vec![
            cx.subscribe_in(&sidebar, window, Self::on_sidebar_event),
            cx.observe_window_activation(window, |s, w, cx| {
                s.hub.set_window_active(w.window_handle().window_id(), w.is_window_active());
                if w.is_window_active() {
                    Hub::activated(s.handle, cx);
                    s.last_menu_state = None;
                    s.sync_menus(cx);
                    // Whatever waited in the tabs in view has been seen now.
                    s.clear_watched_alerts(w, cx);
                } else {
                    s.end_drawer_drag(cx);
                    // A pointer that left while the window was away may never report it.
                    s.release_tab_hold(cx);
                }
                s.sync_terminal_focus(w, cx);
            }),
            cx.subscribe_in(&commands, window, Self::on_command_event),
            cx.subscribe_in(&broadcast_bar,window,Self::on_broadcast_submit),
        ];
        drop(store);
        let mut subscriptions=subscriptions;
        subscriptions.push(cx.observe_window_bounds(window, |s, window, cx| s.window_moved(window, cx)));
        // Background session changes can affect menu validation while AppKit has stopped drawing.
        subscriptions.push(cx.observe_self(|s, cx| {
            s.note_snapshot_change();
            #[cfg(any(target_os = "macos", windows))]
            s.sync_status_item(cx);
            #[cfg(target_os = "macos")]
            s.sync_dock_badge(cx);
            if s.hidden { s.sync_menus(cx); }
        }));
        let mut this = Self {
            hub,
            handle: window.window_handle(),
            hidden: false,
            close_dialog: None,
            last_menu_state: None,
            hidden_focus_actions: Vec::new(),
            sidebar,
            sessions: Vec::new(),
            connection_prompts: HashMap::new(),
            clash_dialogs: HashMap::new(),
            commands,
            commands_open: false, ai_drawer:None,ai_open:false,ai_views:Default::default(),
            ai_drawer_width, ai_drawer_drag: Default::default(),
            drawer_motion: Default::default(),
            broadcast: Default::default(), broadcast_bar, split: Default::default(),session_menu:None,tab_menu:None,
            tab_strip: Default::default(),
            tab_hold: Default::default(),
            font_size: None,
            located: None,
            snapshot_sig: 0,
            #[cfg(debug_assertions)] review_confirmation:None,
            #[cfg(debug_assertions)] live_review:false,
            picker: None,
            picker_subscription: None,
            monitor_frozen: false,
            active: None,
            sidebar_open: !collapsed,
            sidebar_motion: SidebarMotion::settled(!collapsed),
            focus_handle: cx.focus_handle(),
            editor: None,
            _editor_subscription: None,
            _subscriptions: subscriptions,
        };
        if let Some(message) = store_notice {
            push_notification_later(window, cx, Notification::warning(message).title("主机库无法打开"));
        }
        this.hub.set_window_active(window.window_handle().window_id(), window.is_window_active());
        if first { this.reload_book(window, cx); }
        else { window.focus(&this.focus_handle, cx); }
        // A launch that restores the last session opens its own tabs instead.
        let open_local=first && !crate::prototype_fixture() && !this.hub.saver.borrow().restoring();
        #[cfg(windows)]
        let open_local = open_local && !crate::startup_windows::has_initial_directory(cx);
        if open_local {this.open_local(window, cx);}
        this.remember_place(window, cx);
        #[cfg(any(target_os = "macos", windows))]
        this.sync_status_item(cx);
        this.watch_archive_shutdown(cx);
        this
    }

    /// Debug review hook: one step of a rail scenario (see `demo::run`, `rail:`).
    #[cfg(debug_assertions)]
    pub(crate) fn demo_rail_step(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        match step {
            "collapse" => self.set_sidebar_open(false, cx),
            "expand" => self.set_sidebar_open(true, cx),
            "search" => self.open_palette(&OpenPalette, window, cx),
            "local" => self.focus_or_open_local(window, cx),
            other if other.starts_with("log:") => {
                // The size every terminal has just now (the status bar of a tab shows the same).
                let sizes: Vec<String> = self
                    .sessions
                    .iter()
                    .map(|s| {
                        let size = s.terminal.read(cx).size();
                        format!("{}={}×{}", s.title, size.cols, size.rows)
                    })
                    .collect();
                log::info!("终端尺寸 [{}] {}", &other[4..], sizes.join(" "));
            }
            other => log::warn!("unknown rail step {other:?}"),
        }
    }

    /// Re-reads hosts and groups from the store into the sidebar.
    fn reload_book(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = self.hub.store.borrow().book();
        match loaded {
            Ok(book) => {
                *self.hub.book.borrow_mut() = Rc::new(book);
                self.project(Route::All, cx, |w, cx| { w.sidebar.update(cx, |sidebar, cx| sidebar.set_book(w.hub.book.borrow().clone(), cx)); });
            }
            Err(err) => {
                log::error!("failed to load hosts: {err}");
                push_notification_later(window, cx, Notification::error(err.to_string()).title("无法读取主机列表"));
            }
        }
    }

    fn on_sidebar_event(
        &mut self,
        _: &Entity<Sidebar>,
        event: &SidebarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SidebarEvent::OpenLocal => self.focus_or_open_local(window, cx),
            SidebarEvent::ToggleSidebar => self.toggle_sidebar(&ToggleSidebar, window, cx),
            SidebarEvent::Connect(id) => self.connect_host(id, window, cx),
            SidebarEvent::NamePersistent(id, entry) => self.name_persistent(id, entry, window, cx),
            SidebarEvent::CheckPersistent(id, entry) => self.check_persistent(id, entry, window, cx),
            SidebarEvent::ForgetPersistent(id, entry) => self.forget_persistent(id, entry, window, cx),
            SidebarEvent::NewPersistent(id) => self.open_persistent_terminal(id, None, false, window, cx),
            SidebarEvent::ResumePersistent(id, entry) => self.open_persistent_terminal(id, Some(entry.clone()), false, window, cx),
            SidebarEvent::ReviewEndPersistent(id, entry) => self.open_persistent_terminal(id, Some(entry.clone()), true, window, cx),
            SidebarEvent::ActivateHost(id) => self.activate_host(id, window, cx),
            SidebarEvent::SearchHosts => self.open_palette(&OpenPalette, window, cx),
            SidebarEvent::Settings => self.open_settings(0,window,cx),
            SidebarEvent::NewHost => self.new_host(window, cx),
            SidebarEvent::EditHost(id) => self.edit_host(id, false, window, cx),
            SidebarEvent::DuplicateHost(id) => self.edit_host(id, true, window, cx),
            SidebarEvent::DeleteHost(id) => self.confirm_delete_host(id, window, cx),
            SidebarEvent::ImportConfig => self.open_import(window, cx),
        }
    }

    /// The loaded host book (debug review hook).
    #[cfg(debug_assertions)]
    pub(crate) fn book(&self) -> Rc<HostBook> {
        self.hub.book.borrow().clone()
    }

    // ---- sessions ------------------------------------------------------

    fn open_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_local_in(None, window, cx);
    }

    /// Opens a local shell tab, starting in `cwd` (the home directory if `None`).
    fn open_local_in(&mut self, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.push_local_in(cwd,true,window,cx);
    }
    fn push_local_in(&mut self, cwd: Option<PathBuf>, activate: bool, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let style = self.terminal_style(cx);
        let palette = style.palette.clone();
        let options = PtyOptions { cwd, login:self.hub.preferences.borrow().get(shellmate_store::Preference::LoginShell), ..PtyOptions::default() };
        let terminal = cx.new(|cx| Terminal::new(palette, cx));
        let view = cx.new(|cx| {
            let mut view = TerminalView::new(terminal.clone(), style, cx).with_search_icon(crate::icons::AppIcon::Search.at(14.));
            view.top_radius = CARD_RADIUS;
            view
        });

        let id = self.hub.session_ids.allocate();
        let subscription = self.watch_terminal(id, &terminal, window, cx);

        let title = self.unique_session_name("本机", cx);
        self.sessions.push(Session {
            resource_id: shellmate_core::HostId::generate().to_string(),
            ai_alive: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            id,
            title: title.into(),
            local_title: None,
            view,
            terminal,
            exited: false,
            panel: Panel::Terminal,
            files: None,
            forward: None,
            monitor: None,
            typed: None, typing: None,
            kind: SessionKind::Local,
            alerts: Default::default(),
            long: Default::default(),
            pending: None,
            restore_dir: None,
            _subscription: Some(subscription),
        });
        self.start_session_archives(id,window,cx);
        self.sessions.last().unwrap().terminal.update(cx,|t,cx|t.start_local(options,cx));
        if activate {self.activate(self.sessions.len() - 1, window, cx);} else {self.sync_sidebar(cx);self.sync_ai_context(cx);cx.notify();}
        id
    }

    /// Follows a session's terminal: exits and disconnects update the session state. For an SSH
    /// session a disconnect starts the reconnect loop of its connection and Enter on an ended
    /// session retries.
    fn watch_terminal(
        &mut self,
        id: usize,
        terminal: &Entity<Terminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(terminal, window, move |this: &mut Self, _, event: &TerminalEvent, window, cx| {
            if matches!(event, TerminalEvent::Output) {
                this.preload_on_output(id, cx);
                if this.hidden { return; }
            }
            if let TerminalEvent::Command { command, cwd, time } = event {
                this.save_command_history(id, command, cwd.clone(), *time, cx);
                return;
            }
            if let TerminalEvent::CompletePath(query)=event{this.complete_terminal_path(id,query.clone(),cx);return;}
            if let TerminalEvent::CompleteAi(query)=event{this.complete_terminal_ai(id,query.clone(),cx);return;}
            if matches!(event, TerminalEvent::Focused) {this.refresh_terminal_suggestions(id,cx);this.note_terminal_focus(id,cx);return;}
            // Background alerts: a bell, or a program asking for a notification.
            match event {
                TerminalEvent::Bell => return this.raise_alert(id, attention::AlertKind::Bell, window, cx),
                TerminalEvent::Notify { title, body } => {
                    let kind = attention::AlertKind::Notify { title: title.clone(), body: body.clone() };
                    return this.raise_alert(id, kind, window, cx);
                }
                TerminalEvent::FocusReport(_focused) => {
                    #[cfg(debug_assertions)]
                    if let Some(session) = this.sessions.iter().find(|s| s.id == id) {
                        attention::log_focus_report(id, &session.display_title(cx), *_focused);
                    }
                    return;
                }
                _ => {}
            }
            let Some(session) = this.sessions.iter_mut().find(|s| s.id == id) else { return };
            match (&mut session.kind, event) {
                (SessionKind::Local, TerminalEvent::Exited(_) | TerminalEvent::Disconnected(_)) => session.exited = true,
                (SessionKind::Local, TerminalEvent::Restarted) => session.exited = false,
                (SessionKind::Stream(s), TerminalEvent::Disconnected(_) | TerminalEvent::Exited(_)) => {s.connected=false;session.exited=true;},
                (SessionKind::Stream(_), TerminalEvent::RestartRequested) => this.restart_stream(id,window,cx),
                (SessionKind::Ssh(_), TerminalEvent::Exited(code)) => this.on_tab_exited(id, *code, window, cx),
                (SessionKind::Ssh(_), TerminalEvent::Disconnected(_)) => this.on_tab_disconnected(id, window, cx),
                (SessionKind::Ssh(_), TerminalEvent::RestartRequested) => this.retry_tab(id, window, cx),
                _ => {}
            }
            if matches!(event, TerminalEvent::CwdChanged(_)) {
                // A remote shell told where it is: the record of the session keeps that.
                this.hub.saver.borrow_mut().mark();
            }
            if matches!(event, TerminalEvent::TitleChanged | TerminalEvent::CwdChanged(_) | TerminalEvent::Restarted | TerminalEvent::Exited(_) | TerminalEvent::Disconnected(_)) {
                if let Some(session) = this.sessions.iter_mut().find(|s| s.id == id) {
                    session.refresh_local_title(cx);
                }
                this.update_window_title(window, cx);
            }
            this.sync_sidebar(cx);
            this.sync_ai_context(cx);
            cx.notify();
        })
    }

    /// 本机终端 in the sidebar or on the rail: the local tab comes to the front (the first one, if there
    /// are several), or one is opened when there is none.
    fn focus_or_open_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.sessions.iter().position(|s| matches!(s.kind, SessionKind::Local)) {
            Some(ix) => self.activate(ix, window, cx),
            None => self.open_local(window, cx),
        }
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.activate_tab(ix,true,window,cx);
    }
    fn activate_tab(&mut self, ix: usize, connect_pending:bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.sessions.get(ix) else { return };
        let new_id=session.id;
        let selected = session.host().map_or_else(|| "local".to_string(), |host| host.id.to_string());
        self.split.select_tab(self.main_id(),new_id);
        self.session_menu=None;
        self.tab_menu=None;
        self.picker = None;
        self.picker_subscription = None;
        self.active = Some(ix);
        // The first time a restored remote tab is shown, it connects.
        let restored_panel = if connect_pending {self.resume_pending(new_id, crate::restore::Event::Shown, window, cx)}else{None};
        self.sessions[ix].refresh_local_title(cx);
        self.update_window_title(window, cx);
        self.sync_local_files_activity(cx);
        self.sync_ai_context(cx);
        self.sidebar.update(cx, |s, cx| s.select(Some(selected), cx));
        self.touch_session(new_id);
        self.update_pane_radii(cx);
        self.focus_active(window, cx);
        self.pump_active_clash(window, cx);
        self.sync_sidebar(cx);
        self.sync_monitor_activity(cx);
        // Switching to a tab is looking at it.
        self.clear_watched_alerts(window, cx);
        if let Some(panel) = restored_panel {
            self.show_panel(panel, window, cx);
        }
        cx.notify();
    }

    fn active_tab_title(&self, cx: &App) -> Option<SharedString> {
        self.active.and_then(|ix| self.sessions.get(ix)).map(|session| session.display_title(cx))
    }

    fn update_window_title(&self, window: &mut Window, cx: &App) {
        window.set_window_title(&transfer::window_title(self.active_tab_title(cx).as_deref()));
    }

    /// Closes the tab at `ix` right away (see [`Workspace::close`] for the confirmation).
    fn close_now(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.sessions.len() {
            return;
        }
        // Dropping the session ends its channel; the connection closes with its last tab, and a
        // connection that is still being made is cancelled together with the dialog it asked.
        let group = self.sessions[ix].ssh().map(|ssh| ssh.group);
        if let Some(entry) = self.sessions[ix].ssh().and_then(ssh::SshSession::unsubmitted_persistent)
            && let Err(error) = entry.forget(&mut self.hub.store.borrow_mut())
        {
            window.push_notification(Notification::error(error), cx);
        }
        let closed=self.sessions[ix].id;
        self.detach_clash_dialog(closed, window, cx);
        if let Some(question) = self.take_connection_prompt(closed, window, cx)
            && let Some(group) = group
        {
            cx.defer(move |cx| {
                if let Some(entry) = Route::Group(group).target(cx) {
                    entry.update(cx, |workspace, window, cx| workspace.show_group_question(group, question, window, cx));
                }
            });
        }
        if let Some(mut group) = group.and_then(|id| self.group_mut(id)) && group.preload.as_ref().is_some_and(|(owner, _)| *owner == closed) { group.preload = None; }
        let was_recording=self.hub.running_recordings.borrow().contains_key(&closed);
        if let Some(error)=self.finalize_archives(closed,cx){window.push_notification(Notification::error(error),cx);}
        else if was_recording{window.push_notification(Notification::success("已保存 .cast · 可在「记录」中回放"),cx);}
        self.clear_alerts(closed, cx);
        self.split.close_session(self.main_id(),closed);
        self.broadcast.checked.remove(&closed);
        self.hub.recent_sessions.borrow_mut().retain(|id|*id!=closed);
        self.session_menu=None;
        self.tab_menu=None;
        self.sessions[ix].terminal.read(cx).agent_liveness().store(false, std::sync::atomic::Ordering::Release);
        self.sessions.remove(ix);
        self.update_pane_radii(cx);
        if let Some(group) = group {
            self.release_group(group, cx);
        }
        match self.active {
            _ if self.sessions.is_empty() => {
                self.active = None;
                self.update_window_title(window, cx);
                self.sync_ai_context(cx);
                window.focus(&self.focus_handle, cx);
                self.sidebar.update(cx, |s, cx| s.select(None, cx));
            }
            Some(active) if active >= ix => self.activate(active.saturating_sub(1).min(self.sessions.len() - 1), window, cx),
            _ => {}
        }
        self.sync_sidebar(cx);
        self.sync_monitor_activity(cx);
        cx.notify();
        self.close_empty_window_if_needed(window, cx);
    }

    fn sync_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sync_productivity(cx);
        let count = self.sessions.len();
        let shell = shell_name(&PtyOptions::default().shell_path());
        let summary = if crate::prototype_fixture() {
            if theme::windows_chrome() { "PowerShell · ~" } else { "zsh · ~" }.to_string()
        } else {
            local_terminal_summary(&shell, self.sessions.iter().map(|s| &s.kind))
        };
        let mut live: HashMap<String, LiveStatus> = HashMap::new();
        for ssh in self.sessions.iter().filter_map(Session::ssh) {
            if let Some(status) = ssh.live() {
                let entry = live.entry(ssh.host.id.to_string()).or_insert(status);
                if status.rank() < entry.rank() {
                    *entry = status;
                }
            }
        }
        for session in self.sessions.iter().filter(|s| s.pending.is_none()) {if let SessionKind::Stream(stream)=&session.kind {live.insert(stream.host.id.to_string(),if stream.connected(){LiveStatus::Ok}else{LiveStatus::Failed});}}
        let local_alive = self.sessions.iter().any(|s| matches!(s.kind, SessionKind::Local) && !s.exited);
        let active = match self.active.and_then(|ix| self.sessions.get(ix)) {
            None => Active::None,
            Some(session) => session.host().map_or(Active::Local, |host| Active::Host(host.id.to_string())),
        };
        self.sidebar.update(cx, |s, cx| {
            s.set_sessions(count, live, summary.into(), cx);
            s.set_rail_state(local_alive, active, cx);
        });
    }

    /// A click on a host of the rail: its tab comes to the front; with no tab the host is just selected.
    fn activate_host(&mut self, id: &HostId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix)=self.sessions.iter().position(|s|s.host().is_some_and(|h|&h.id==id)){self.activate(ix,window,cx);return;}

        let tabs = self.sessions.iter().enumerate().filter_map(|(ix, s)| s.ssh().map(|ssh| (ix, ssh)));
        match ssh::existing_session(tabs, id) {
            ssh::Existing::Switch(ix) | ssh::Existing::Reconnect(ix) => self.activate(ix, window, cx),
            ssh::Existing::None => self.sidebar.update(cx, |s, cx| s.select(Some(id.to_string()), cx)),
        }
    }

    // ---- actions -------------------------------------------------------

    fn close_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close(ix, window, cx);
        }
    }

    fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.activate((ix + 1) % self.sessions.len(), window, cx);
        }
    }

    fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            let n = self.sessions.len();
            self.activate((ix + n - 1) % n, window, cx);
        }
    }

    /// Shows the whole sidebar or only its rail, and remembers which.
    fn set_sidebar_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.set_sidebar(open, true, cx);
    }

    /// `remember`: also keep it as the state new windows start with (a restored window must not change that).
    fn set_sidebar(&mut self, open: bool, remember: bool, cx: &mut Context<Self>) {
        if self.sidebar_open == open {
            return;
        }
        self.sidebar_open = open;
        #[cfg(target_os = "macos")]
        gpui::base::apply_system_reduce_motion(cx);
        // A restored window is already that way when it first appears.
        let animate = !cx.reduce_motion() && remember;
        #[cfg(debug_assertions)]
        let animate = animate && std::env::var_os("SHELLMATE_DEMO").is_none();
        self.sidebar_motion.retarget(open, cx.background_executor().now(), animate);
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_collapsed(!open, cx));
        if remember && let Err(err) = self.hub.store.borrow_mut().set_setting(SIDEBAR_COLLAPSED, if open { "0" } else { "1" }) {
            log::warn!("could not save the sidebar setting: {err}");
        }
        cx.notify();
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_open(!self.sidebar_open, cx);
    }

    fn focus_host_search(&mut self, _: &FocusHostSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar_open(true, cx);
        // From the rail the search field does not exist yet: it gets the cursor once the sidebar is open.
        let sidebar = self.sidebar.clone();
        window.defer(cx, move |window, cx| sidebar.update(cx, |s, cx| s.focus_search(window, cx)));
    }

    fn toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        theme::apply(!cx.is_dark(), cx);
        // Every window keeps its own font size: each one derives its style from the new colors.
        self.project(Route::All, cx, |workspace, cx| {
            workspace.apply_terminal_style(cx);
            cx.notify();
        });
    }

    /// Clicking non-focusable chrome (toolbar, header, empty space) moves focus
    /// to the workspace root; hand it back to the terminal so typing keeps working.
    fn restore_terminal_focus(&mut self, _: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_handle.is_focused(window) {
            self.focus_active(window, cx);
        }
    }

    /// ⌘1…⌘8 select a tab, ⌘9 the last one.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.sessions.is_empty() {
            return;
        }
        if let Some(n) = tab_number(&event.keystroke) {
            let ix = if n == 9 { self.sessions.len() - 1 } else { n - 1 };
            if ix < self.sessions.len() {
                self.activate(ix, window, cx);
                cx.stop_propagation();
            }
        }
    }

    // ---- rendering -----------------------------------------------------

    pub(crate) fn live_session_count(&self) -> usize {
        self.sessions.iter().filter(|s| match &s.kind {
            SessionKind::Local => !s.exited,
            SessionKind::Stream(stream) => stream.connected(),
            SessionKind::Ssh(ssh) => matches!(ssh.live(), Some(LiveStatus::Connecting | LiveStatus::Ok)),
        }).count()
    }

    fn tab_face(&self, ix: usize, width: gpui::Pixels, preview: bool, cx: &Context<Self>) -> gpui::Stateful<gpui::Div> {
        let s = &self.sessions[ix];
        let active = Some(ix) == self.active;
        let p = cx.palette().clone();
        let local = matches!(s.kind, SessionKind::Local);
        // Narrow tabs give way in this order: title (down to a floor), broadcast chip, reconnect badge;
        // a chip is shown whole or not at all.
        let badge = s.ssh().and_then(|ssh| ssh.badge());
        // The dot for something that happened while nobody looked comes first, right after the title.
        let crate::tabs::Shown { dot: alert, chips } = crate::tabs::shown(
            f32::from(width),
            local,
            s.alerts.marked(),
            badge.as_deref().map(crate::tabs::chip_estimate),
            self.broadcast.enabled && self.broadcast.checked.contains(&s.id),
        );
        let title_room = crate::tabs::title_room(f32::from(width), local, alert,
            badge.as_deref().filter(|_| chips.badge).map(crate::tabs::chip_estimate), chips.broadcast);
        // Let GPUI measure the actual Windows fallback glyphs. Estimated character widths
        // can make similar names (e.g. prod-web-01 and prod-db-01) indistinguishable.
        let windows = theme::windows_chrome();
        let title = s.display_title(cx);
        let title = if windows { title } else { crate::layout::identity_label(&title, title_room, 13.).into() };
        let floor = if f32::from(width) >= crate::tabs::TAB_MIN { crate::tabs::TITLE_FLOOR } else { 0. };
        div()
            .id(("tab", s.id))
            .w(width)
            .min_w_0()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(36.))
            .pl(px(12.))
            .pr(px(6.))
            .when(windows && width < px(160.), |d| d.gap(px(4.)).pl(px(8.)).pr(px(4.)))
            .rounded(px(12.))
            .overflow_hidden()
            .cursor_pointer()
            .text_size(px(if windows && width < px(140.) { 12.5 } else { 13. }))
            .line_height(px(16.))
            .when(active, |d| d.bg(p.card).shadow(item_shadow(&p)).font_weight(FontWeight::SEMIBOLD).text_color(p.tx))
            .when(!active, |d| d.font_weight(FontWeight::MEDIUM).text_color(p.tx2).hover(|d| d.bg(p.card.opacity(0.5))))
            .when(local, |d| d.child(AppIcon::Laptop.icon().flex_none().text_color(session_dot(s, &p))))
            .when(!local, |d| d.child(dot(session_dot(s, &p), 7.)))
            .child(div().id(("tab-title", s.id)).min_w(px(floor)).truncate().when(windows, |d| d.text_ellipsis_middle()).child(title).flex_1()
                .tooltip({ let tip = s.title_tooltip(cx); move |window, cx| Tooltip::new(tip.clone())
                    .max_w((window.viewport_size().width - px(48.)).min(px(680.))).whitespace_normal().build(window, cx) }))
            .when(alert, |d| d.child(dot(p.acc, crate::tabs::DOT)))
            .when(chips.broadcast, |d| {
                d.child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .rounded(px(4.))
                        .bg(p.warns)
                        .text_color(p.warn)
                        .text_size(px(10.))
                        .child("广播"),
                )
            })
            .children(s.ssh().zip(badge.filter(|_| chips.badge)).map(|(ssh, badge)| {
                let failed = ssh.status == ssh::SshStatus::Failed;
                let color = if failed { p.err } else { p.warn };
                let id = s.id;
                div()
                    .id(("tab-badge", id))
                    .flex_none()
                    .h(px(16.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .bg(color.opacity(0.14))
                    .text_color(color)
                    .text_size(px(10.))
                    .line_height(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .child(badge)
                    .when(!preview, |d| d.tooltip(|window, cx| Tooltip::new("点击或按回车立即重试").build(window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.retry_tab(id, window, cx);
                    })))
            }))
            .child(
                div()
                    .id(("close-tab", s.id))
                    .when(s.ssh().is_some_and(|ssh| ssh.persistent.is_some() && ssh.persistent_state != ssh::PersistentState::Gone), |d|d.tooltip(|w,cx|Tooltip::new("关闭标签，保留远端终端").build(w,cx)))
                    .flex_none()
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .hover(|d| d.bg(p.card3))
                    .text_size(px(15.))
                    .line_height(px(15.))
                    .text_color(p.tx3)
                    .child(crate::ui::close_icon(13.))
                    .when(!preview, |d| d.on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(ix, window, cx);
                    }))),
            )
    }

    /// The pointer is no longer over the tab bar: the tabs may take the width the titles ask for.
    fn release_tab_hold(&mut self, cx: &mut Context<Self>) {
        if self.tab_hold.leave() {
            cx.notify();
        }
    }

    fn render_tab_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        // Shape the same fonts/weights the strip renders.
        let measure = |text: &str, size: f32, weight: FontWeight, window: &mut Window| {
            let font = gpui::Font { weight, ..theme::ui_font() };
            let run = gpui::TextRun {
                len: text.len(),
                font,
                color: p.tx,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(window.text_system().shape_line(text.to_string().into(), px(size), &[run], None).width).ceil()
        };
        let windows = theme::windows_chrome();
        let pill = cx.global::<crate::updater::Updater>().pill();
        let (pending, unread) = self.hub.conversations.attention();
        #[cfg(debug_assertions)]
        let (pill, pending) = if windows && crate::prototype_fixture() && std::env::var_os("SHELLMATE_PREVIEW_BUSY").is_some() {
            (Some("下载中 100%".to_owned()), 2)
        } else { (pill, pending) };
        let ai_label = if pending > 0 { "AI · 待处理" } else if unread > 0 { "AI · ●" } else { "AI" };
        let width = f32::from(window.viewport_size().width) - self.sidebar_motion.frame.width;
        let count = self.sessions.len();
        let overflow_label = if windows && width < caption::COMPACT_COUNT_BELOW {
            format!("{count} ▾")
        } else {
            format!("{count} 个会话 ▾")
        };
        let overflow_width = measure(&overflow_label, 12., FontWeight::NORMAL, window) + 16.;
        let mut measured = |icon: AppIcon, label: &str| {
            icon.size() + 6. + measure(label, 12.5, FontWeight::SEMIBOLD, window) + if windows { 20. } else { 24. }
        };
        let update = pill.as_deref().map_or(0., |label| measured(AppIcon::Shield, label));
        let broadcast = measured(AppIcon::Broadcast, "广播");
        let ai = measured(AppIcon::Ai, if windows { ai_label } else { "AI" });
        let commands = measured(AppIcon::Commands, "快捷命令");
        let bar = caption::Bar::layout(width, self.sessions.len(), overflow_width, [update, broadcast, ai, commands]);
        let available = if windows { bar.tabs } else {
            let toolbar = 32. + update + if pill.is_some() { 8. } else { 0. } + broadcast + ai + commands;
            (width - 12. - toolbar - 4. * 8.).max(0.)
        };
        let cap = None;
        #[cfg(debug_assertions)]
        let cap = if crate::proto::requested()
            && std::env::var("SHELLMATE_DEMO").is_ok_and(|s| !s.starts_with("proto:stress-"))
        {
            // Ordinary prototype scenes use a count-based sliding window, even when another
            // tab physically fits. Real sessions and stress fixtures use only measured widths.
            Some((if self.sidebar_motion.frame.openness() >= 0.5 { 4 } else { 5 }) - usize::from(self.commands_open||self.ai_open))
        } else {
            cap
        };
        // Every tab is as wide as the longest title asks, whichever tabs are visible. Titles are measured
        // semibold for all of them, so activating a tab never changes the width.
        let target = crate::tabs::target_width(self.sessions.iter().map(|session| crate::tabs::Content {
            title: measure(&session.display_title(cx), 13., FontWeight::SEMIBOLD, window),
            local: matches!(session.kind, SessionKind::Local),
            badge: session.ssh().and_then(|ssh| ssh.badge()).as_deref().map(crate::tabs::chip_estimate),
            broadcast: self.broadcast.enabled && self.broadcast.checked.contains(&session.id),
            attention: session.alerts.marked(),
        }));
        let layout = crate::tabs::layout(
            self.sessions.len(),
            available,
            overflow_width,
            self.active,
            cap,
            target,
            self.tab_hold.held(),
        );
        self.tab_hold.rendered(layout.width);
        // A tab behind the session list that has something for the user: its trigger shows a dot.
        let hidden_alert = layout.overflow
            && self.sessions.iter().enumerate().any(|(ix, session)| session.alerts.marked() && !layout.visible.contains(&ix));
        let strip_width = layout.strip_width();
        let width = px(layout.width);
        let overflow = layout.overflow;
        let visible = layout.visible;
        let has_tabs = !visible.is_empty();
        let source = self.handle;
        let indices = visible.clone();
        let tab_owner = cx.weak_entity();
        let strip_owner = tab_owner.clone();
        let tabs = visible.into_iter().map(|ix| {
            let id = self.sessions[ix].id;
            self.tab_face(ix, width, false, cx)
                .on_mouse_down(MouseButton::Left, tab_drag::press)
                .on_drag(tab_drag::DraggedTab::new(source, id), move |tab, offset, window, cx| {
                    tab.begin(offset, width, window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_tab_menu(id, event.position, window, cx);
                }))
        });

        let new_tab_tip = match (self.active.is_some(), windows) {
            (true, true) => "复制当前会话 Ctrl+Alt+T",
            (true, false) => "复制当前会话 ⇧⌘T",
            (false, true) => "新建本机终端 Ctrl+Shift+T",
            (false, false) => "新建本机终端 ⌘T",
        };
        let new_tab = div()
            .id("new-tab")
            .size(px(crate::tabs::PLUS_WIDTH))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .cursor_pointer()
            .hover(|d| d.bg(p.card3.opacity(0.7)))
            .child(AppIcon::Plus.at(15.).text_color(p.tx2))
            .tooltip(move |window, cx| Tooltip::new(new_tab_tip).build(window, cx))
            .on_click(cx.listener(|this, _, window, cx| this.duplicate_active(window, cx)));

        let theme_icon = if cx.is_dark() { AppIcon::Sun } else { AppIcon::Moon };
        let action = |i: usize, id: &'static str, icon: AppIcon, label: Option<&str>, tip: &str| {
            let visible = label.filter(|_| !windows || bar.labels[i]);
            toolbar_button(id, icon, visible, tip.to_owned(), true, cx)
                .when(windows, |d| d.w(px(bar.widths[i])).px_0().justify_center().whitespace_nowrap().line_height(px(18.)))
        };
        let update_button = pill.as_ref().map(|label| {
            action(0, "update-pill", AppIcon::Shield, Some(label), if windows { label } else { "软件更新" })
                .bg(p.accs).text_color(p.acc).on_click(|_, w, cx| crate::updater::open(w, cx))
        });
        let broadcast_button = action(1, "broadcast", AppIcon::Broadcast, Some("广播"), "向多个会话按行广播")
            .when(self.broadcast.enabled, |b| b.bg(p.warns).text_color(p.warn))
            .on_click(cx.listener(|this, _, w, cx| this.toggle_broadcast(w, cx)));
        let ai_tip = if windows && pending > 0 { "AI 助手 · 有待处理请求" }
            else if windows && unread > 0 { "AI 助手 · 有未读回复" } else { "AI 助手" };
        let ai_button = action(2, "ai", AppIcon::Ai, Some(ai_label), ai_tip)
            .when(self.ai_open, |b| b.bg(p.accs).text_color(p.acc))
            .when(windows && !bar.labels[2] && (pending > 0 || unread > 0), |b| {
                b.relative().child(div().absolute().right(px(4.)).top(px(4.)).child(dot(if pending > 0 { p.warn } else { p.acc }, 6.)))
            })
            .on_click(cx.listener(|this, _, w, cx| this.toggle_ai(w, cx)));
        let snippets_button = action(3, "snippets", AppIcon::Commands, Some("快捷命令"), "快捷命令")
            .when(self.commands_open, |b| b.bg(p.accs).text_color(p.acc))
            .on_click(cx.listener(|this, _, w, cx| this.toggle_commands(w, cx)));
        let theme_button = action(4, "theme", theme_icon, None, "切换浅色 / 深色")
            .on_click(cx.listener(|this, _, w, cx| this.toggle_theme(&ToggleTheme, w, cx)));
        let tools = |d: gpui::Div| d.children(update_button).child(broadcast_button).child(ai_button).child(snippets_button).child(theme_button);
        let strip = div()
            .on_children_prepainted(move |bounds, _, cx| {
                let _ = strip_owner.update(cx, |this, _| this.tab_strip.bounds = bounds.first().copied());
            })
            .h(px(if windows { caption::HEIGHT } else { 58. }))
            .flex_none()
            .pt(px(if windows { 0. } else { 4. }))
            .flex()
            .items_center()
            .gap(px(if windows { 0. } else { 8. }))
            .child(
                div()
                    .id("tab-region")
                    .w(px(available))
                    .flex_none()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    // The tabs keep their width while the pointer is over the bar: a real pointer move holds,
                    // leaving releases (typing in between does not). Hover is deliberately not used to start the
                    // hold: gpui re-derives it every frame from the last pointer position, which a window exit
                    // does not update, so `on_hover(true)` can fire again after the pointer has gone.
                    .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !*hovered {
                            this.release_tab_hold(cx);
                        }
                    }))
                    .on_mouse_move(cx.listener(|this, _: &gpui::MouseMoveEvent, _, cx| {
                        // A tab drag is not hovering: it ends the hold instead of starting one.
                        if cx.has_active_drag() {
                            this.release_tab_hold(cx);
                        } else {
                            this.tab_hold.enter();
                        }
                    }))
                    .child(
                        div()
                            .w(px(strip_width))
                            .flex_none()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(crate::tabs::TAB_GAP))
                            .children(tabs)
                            .on_children_prepainted(move |bounds, _, cx| {
                                let _ = tab_owner.update(cx, |this, _| this.tab_strip.record_tabs(&indices, bounds));
                            }),
                    )
                    .child(div().flex_none().when(has_tabs, |d| d.ml(px(crate::tabs::TAB_GAP))).child(new_tab))
                    .child(window_drag_area(div().id("tabbar-drag")).flex_1().min_w_0().h_full())
                    .when(overflow, |d| {
                        d.child(
                            div()
                                .id("tab-list-button")
                                .w(px(overflow_width))
                                .ml(px(crate::tabs::OVERFLOW_GAP))
                                .flex_none()
                                .cursor_pointer()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(8.))
                                .text_size(px(12.))
                                .font_weight(FontWeight::NORMAL)
                                .text_color(p.tx2)
                                .when(windows, |d| d.whitespace_nowrap().line_height(px(18.))
                                    .hover(|d| d.bg(p.card3))
                                    .tooltip(move |w, cx| Tooltip::new(format!("全部 {count} 个会话")).build(w, cx)))
                                .child(overflow_label)
                                // A badge on the corner, so that the trigger keeps its width.
                                .when(hidden_alert, |d| {
                                    d.relative().child(div().absolute().top(px(2.)).right(px(1.)).child(dot(p.acc, crate::tabs::DOT)))
                                })
                                .on_click(cx.listener(|this, event: &gpui::ClickEvent, w, cx| {
                                    this.open_session_menu(
                                        crate::productivity::session_menu::Kind::Tabs,
                                        event.position(),
                                        w,
                                        cx,
                                    )
                                })),
                        )
                    }),
            );
        if !windows { return tools(strip); }
        // Sibling regions, never overlays. Only unoccupied space gets a caption-drag hitbox.
        strip.mr(px(-12.))
            .child(window_drag_area(div().id("tools-drag")).h_full().flex_1().min_w(px(caption::DRAG)))
            .child(tools(div().flex_none().w(px(bar.tools)).flex().items_center()
                .gap(px(caption::GAP)).p(px(caption::PADDING)).rounded(px(14.)).bg(p.card)
                .shadow(item_shadow(&p))))
            .child(window_controls::render(window, cx))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let windows = theme::windows_chrome();
        let session = self.active.and_then(|ix| self.sessions.get(ix));
        let (title, subtitle) = match session {
            Some(s) => (s.title.clone(), self.session_subtitle(s, cx)),
            None => ("没有打开的会话".into(), (if windows { "从左侧选择主机，或按 Ctrl+Shift+T 打开本机终端" } else { "从左侧选择主机，或按 ⌘T 打开本机终端" }).to_string()),
        };
        let persistent = session.and_then(|tab| {
            let ssh = tab.ssh()?;
            let entry = ssh.persistent.as_ref()?;
            let id = tab.id;
            let ending = ssh.persistent_state == ssh::PersistentState::Ending;
            let gone = ssh.persistent_state == ssh::PersistentState::Gone;
            let resume = ssh.can_resume_to_end();
            let enabled = ssh.can_end_persistent() || resume;
            let label = if ending { "正在结束…" } else if gone { "已结束" }
                else if resume { "接回并结束…" } else { "结束远端…" };
            let tip = if enabled { format!("结束 {} 的持久终端 {}，关闭标签仅分离",entry.destination(),entry.number) }
                else if gone { "远端会话已结束，可关闭此标签".into() }
                else if ending { "正在等待服务器确认".into() } else { "请先接回持久终端".into() };
            Some(div().id("end-persistent").flex_none().h(px(28.)).px(px(10.)).rounded(px(10.))
                .flex().items_center().text_size(px(12.)).font_weight(FontWeight::MEDIUM)
                .bg(p.card).text_color(if enabled {p.err} else {p.tx3})
                .tooltip(move |w,cx|Tooltip::new(tip.clone()).build(w,cx))
                .on_mouse_down(MouseButton::Left, |_,_,cx|cx.stop_propagation())
                .when(enabled, |d|d.cursor_pointer().hover(|d|d.bg(p.errs))
                    .on_click(cx.listener(move |s,_,w,cx|s.confirm_end_persistent(id,w,cx))))
                .child(label))
        });
        let active_panel = session.map(|s| s.panel);
        let items = Panel::ALL
            .iter()
            .map(|panel| {
                let item = SegmentItem::new(panel.label(), Some(*panel) == active_panel);
                match (session, panel) {
                    (None, _) => item.disabled("没有打开的会话"),
                    (Some(s), panel) if s.supports_panel(*panel) => item,
                    (Some(s), other) if s.ssh().is_some() => item.disabled(ssh::panel_hint(*other)),
                    (Some(s), _) if s.host().is_some() => item.disabled("串口 / Telnet 会话不支持此面板"),
                    (Some(_), other) => item.disabled(other.local_hint()),
                }
            })
            .collect();

        div().id("header-drag").map(|d| if windows { d } else { window_drag_area(d) })
            .h(px(if windows { 54. } else { 50. })).flex_none().px(px(4.)).pr(px(0.)).pb(px(6.))
            .flex()
            .items_center()
            .gap(px(12.))
            .mb(px(0.))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.))
                    .when(windows, |d| d.flex_col().items_start().justify_center().gap(px(1.)))
                    .flex_1()
                    .min_w_0().overflow_hidden()
                    .child(crate::ui::identity("session-heading", &title, 285., 20.).flex_shrink(1.).max_w(px(310.)).text_size(px(20.)).line_height(px(23.)).font_weight(FontWeight::BOLD).text_color(p.tx))
                    .child(crate::ui::ellipsis("session-subtitle",subtitle).flex_1().when(windows, |d| d.flex_none().max_w_full()).min_w_0().text_size(px(12.)).line_height(px(if windows { 17. } else { 15. })).text_color(p.tx2)),
            )
            .children(persistent)
            .child(
                crate::ui::Segments::Panels.render(
                    "panels",
                    items,
                    {
                        let this = cx.entity();
                        move |ix, window, cx| {
                            this.update(cx, |this, cx| this.show_panel(Panel::ALL[ix], window, cx));
                        }
                    },
                    cx,
                )
                .flex_none().h(px(36.)).rounded(px(12.)),
            )
    }

    /// Header subtitle: the SSH target of an SSH session, the shell of a local one.
    fn session_subtitle(&self, session: &Session, cx: &mut Context<Self>) -> String {
        if let SessionKind::Stream(s)=&session.kind {return if let Some(state)=&s.snapshot {format!("{} · {} {} · 串口",s.host.addr,state.settings.baud,state.settings.framing())}else{format!("{} · Telnet",s.host.address_line())};}

        if let Some(ssh)=session.ssh().filter(|s|s.mosh.is_some()){return ssh::subtitle(&ssh.host,&ssh.via(),&connect::default_user());}
        #[cfg(debug_assertions)] if crate::proto::requested(){if session.ssh().is_none(){return if theme::windows_chrome() { "chen@DESKTOP · PowerShell · ~" } else { "chen@MacBook-Pro · /bin/zsh -l · ~" }.into();}
        if let Some(ssh)=session.ssh(){return format!("{}@{}:{} · {} · {}",ssh.host.user.as_deref().unwrap_or(""),ssh.host.addr,ssh.host.port,ssh.host.protocol.label(),ssh.host.auth.label());}}
        match session.ssh() {
            Some(ssh) => {
                let target = ssh::subtitle(&ssh.host, &ssh.via(), &connect::default_user());
                match ssh.status_note() {
                    Some(note) => format!("{target} · {note}"),
                    None => target,
                }
            }
            None => self.local_subtitle(session, cx),
        }
    }

    /// `chen@MacBook-Pro · /bin/zsh -l · ~/projects`
    fn local_subtitle(&self, session: &Session, cx: &mut Context<Self>) -> String {
        let terminal = session.terminal.clone();
        let (command, shell, fg) = terminal.update(cx, |t, _| {
            let options = t.options().cloned().unwrap_or_default();
            (options.command_line(), shell_name(&options.shell_path()), t.foreground_process())
        });
        let mut parts = vec![self.hub.user_host.borrow().to_string(), if cfg!(windows) { shell.clone() } else { command }];
        if let Some(cwd) = fg.as_ref().and_then(|f| f.cwd.as_deref()) {
            parts.push(tilde(cwd));
        }
        if let Some(fg) = fg.filter(|fg| fg.name != shell && !session.exited) {
            parts.push(format!("正在运行 {}", fg.name));
        }
        if session.exited {
            parts.push("已退出".into());
        }
        parts.join(" · ")
    }

    fn render_terminal_card(&self, session: &Session, ai_width: f32, card_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let term_bg = to_hsla(cx.terminal_style().palette.background);
        let term_fg = to_hsla(cx.terminal_style().palette.foreground);
        let focused=self.focused_session().unwrap_or(session);
        let size = focused.terminal.read(cx).size();
        let status=if let Some(ssh)=focused.ssh(){let (latency,keepalive)=self.ssh_latency(ssh);ssh::status_line(size.cols,size.rows,latency,keepalive)}else{format!("PTY {}×{}    xterm-256color    UTF-8    本机 PTY",size.cols,size.rows)};
        let status_fields=status.split("    ").map(str::to_string).collect::<Vec<_>>();
        #[cfg(debug_assertions)] let status_fields=if crate::proto::requested(){vec![format!("PTY {}×38",if self.split.other.is_some(){66}else if self.commands_open||self.ai_open{96}else{134}),"xterm-256color".into(),"UTF-8".into(),"延迟 28ms · 保活 30s".into()]}else{status_fields};
        let status_fields=if let SessionKind::Stream(s)=&focused.kind {
            vec![if crate::prototype_fixture(){"PTY 134×38".into()}else{format!("PTY {}×{}",size.cols,size.rows)},"xterm-256color".into(),"UTF-8".into(),s.snapshot.as_ref().map_or_else(||"Telnet 明文".into(),|s|format!("RX {:.1} KB",s.received as f64/1024.))]
        }else{status_fields};
        let status_fields=if let Some(mosh)=focused.ssh().and_then(|s|s.mosh.as_ref()) {
            vec![format!("PTY {}×{}",size.cols,size.rows),"xterm-256color".into(),"UTF-8".into(),mosh.footer()]
        }else{status_fields};
        let mut status_fields = status_fields;
        // Keep transport health visible when terminal metadata competes with footer actions.
        let transport_status = focused.ssh().filter(|ssh| ssh.mosh.is_none()).and_then(|_| status_fields.pop());
        let view = focused.view.clone();
        let recordings=self.hub.running_recordings.borrow();
        let recording=recordings.get(&focused.id);
        let recording_seconds = recording.map(|r| r.display_seconds());
        #[cfg(debug_assertions)]
        let recording_seconds = if std::env::var("SHELLMATE_DEMO").is_ok_and(|s| crate::proto::request(s.strip_prefix("proto:").unwrap_or(&s)).0 == "rv-recording") {
            Some(29.)
        } else { recording_seconds };
        let recording_label = crate::records::recording_label(recording_seconds);

        use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
        let windows = theme::windows_chrome();
        let compact = card_width < if windows { 720. } else { 580. };
        let metadata = status_fields.join("  ");
        // In a narrow split, show the grid as a whole and keep the rest in the tooltip.
        let narrow = windows && card_width < 470.;
        let grid_only = windows && card_width < 590.;
        let more = compact.then(|| {
            let ws = cx.weak_entity();
            Button::new("terminal-more").ghost().compact().h(px(22.)).px(px(9.)).rounded(px(7.))
                .bg(gpui::rgba(0x7f7f7f29)).text_color(term_fg).text_size(px(11.5)).label("更多")
                .dropdown_menu(move |menu, _, _| {
                    let records = ws.clone();
                    let commands = ws.clone();
                    let history = ws.clone();
                    menu.item(PopupMenuItem::new("会话记录与回放").on_click(move |_, w, cx| {
                        _ = records.update(cx, |s, cx| s.open_records(None, false, w, cx));
                    })).item(PopupMenuItem::new("本次执行").on_click(move |_, w, cx| {
                        _ = commands.update(cx, |s, cx| s.open_command_records(w, cx));
                    })).item(PopupMenuItem::new(if windows { "命令历史    Ctrl+Shift+Y" } else { "命令历史" }).on_click(move |_, w, cx| {
                        _ = history.update(cx, |s, cx| s.open_history(w, cx));
                    }))
                })
        });

        let pill = |id: &'static str, label: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .h(px(22.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(gpui::rgba(0x7f7f7f29))
                .font_family(theme::MONO_FONT).line_height(px(15.))
                .text_size(px(11.5))
                .text_color(term_fg)
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.card3).text_color(p.tx)))
                .when(!enabled, |d| d.opacity(0.5))
                .child(label)
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        };

        let overlay:Option<gpui::AnyElement>=None;
        #[cfg(debug_assertions)] let overlay=self.proto_reconnect_overlay(cx).or(overlay);
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(CARD_RADIUS)
            .bg(term_bg)
            .shadow(crate::ui::terminal_shadow(&p))
            .child(self.render_panes(session,ai_width,cx))
            .when(!matches!(&focused.kind, SessionKind::Stream(stream) if stream.snapshot.is_some())
                && focused.has_display_error(cx), |d| d.child(div().absolute().top(px(12.)).right(px(14.))
                .child(toolbar_button("ai-explain",AppIcon::Ai,Some("AI 解释这个报错"),"解释当前终端报错",true,cx).bg(p.card).text_color(p.acc).rounded(px(12.)).border_1().border_color(p.line).shadow(crate::ui::card_shadow(&p)).on_click(cx.listener(|s,_,w,cx|s.explain_ai(w,cx))))))
            .when(self.broadcast.enabled,|d|d.child(self.broadcast_bar.clone()))
            .child(
                div()
                    .h(px(33.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(if compact { 6. } else { 14. }))
                    .px(px(10.)).pl(px(if compact { 10. } else { 16. }))
                    .border_t_1()
                    .border_color(p.line)
                    .rounded_b(CARD_RADIUS)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden().flex().items_center().gap(px(if narrow { 6. } else { 14. }))
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(to_hsla(cx.terminal_style().palette.dim))
                            .child(if grid_only {
                                div().id("terminal-metadata").truncate().flex_1().min_w_0().line_height(px(15.))
                                    .child(status_fields.first().cloned().unwrap_or_default())
                                    .tooltip(move |w, cx| Tooltip::new(metadata.clone()).build(w, cx))
                            } else {
                                crate::ui::ellipsis("terminal-metadata", metadata).flex_1().min_w_0().line_height(px(15.))
                            })
                            .children(transport_status.map(|text| {
                                let hint = "当前 SSH 连接的往返延迟，包含代理和跳板链路；每 10 秒更新，超时显示 —";
                                let tip = if windows { format!("{text}\n{hint}") } else { hint.to_owned() };
                                let label = if narrow { text.split(" · ").next().unwrap_or(&text).trim_start_matches("延迟 ").to_owned() } else { text };
                                div().id("ssh-connection-latency").flex_none().line_height(px(15.)).child(label)
                                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            })),
                    )
                    .child(div().id("record-session").h(px(22.)).font_family(theme::MONO_FONT).px(px(9.)).flex().items_center().rounded(px(7.)).cursor_pointer().text_size(px(11.5))
                        .line_height(px(15.)).font_weight(FontWeight::NORMAL).bg(if recording_seconds.is_some(){to_hsla(cx.terminal_style().palette.ansi[1])}else{gpui::rgba(0x7f7f7f29).into()}).text_color(if recording_seconds.is_some(){gpui::white()}else{term_fg}).child(recording_label)
                        .on_click(cx.listener(|this,_,w,cx|this.toggle_recording(w,cx))))
                    .when(!compact, |d| d
                    .child(pill("logs", "记录", "会话记录与回放", true).on_click(cx.listener(|this,_,w,cx|this.open_records(None,false,w,cx))))
                    .child(pill("command-records","本次执行","当前终端的命令、状态与用时",true).on_click(cx.listener(|this,_,w,cx|this.open_command_records(w,cx))))
                    .child(
                        pill("history", if windows { "历史" } else { "历史 ⌘Y" }, if windows { "跨主机命令历史  Ctrl+Shift+Y" } else { "跨主机命令历史" }, true)
                            .on_click(cx.listener(|this, _, window, cx| this.open_history(window, cx))),
                    )
                    )
                    .children(more)
                    .child(pill("search", if compact || windows { "搜索" } else { "搜索 ⌘F" }, if windows { "在输出中搜索  Ctrl+Shift+F" } else { "在输出中搜索" }, true).on_click(move |_, window, cx| {
                        view.update(cx, |v, cx| {
                            window.focus(&v.focus_handle(cx), cx);
                            v.toggle_search(&ToggleSearch, window, cx);
                        });
                    }))
                    .child(pill("split", if self.split.other.is_some(){"取消分屏"}else{"分屏"}, "切换分屏", true)
                        .on_click(cx.listener(|this,_,w,cx|this.toggle_split(w,cx)))),
            ).children(overlay)

    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .rounded(CARD_RADIUS)
            .bg(p.card)
            .shadow(card_shadow(&p))
            .child(Icon::new(Lucide::SquareTerminal).size(px(36.)).text_color(p.tx3))
            .child(div().text_size(px(14.)).text_color(p.tx2).child("没有打开的会话"))
            .child(
                Button::new("open-local")
                    .primary()
                    .label(if theme::windows_chrome() { "打开本机终端  Ctrl+Shift+T" } else { "打开本机终端  ⌘T" })
                    .on_click(cx.listener(|this, _, window, cx| this.open_local(window, cx))),
            )
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Every focus change draws a frame: this is where terminals learn whether they have the focus.
        self.sync_terminal_focus(_window, cx);
        let now = cx.background_executor().now();
        self.sidebar_motion.advance(now, cx.reduce_motion());
        let target = self.drawer_kind();
        if self.drawer_motion.changing_target(target) { crate::motion::refresh_preference(cx); }
        self.drawer_motion.update(target, now, crate::motion::enabled(cx) && !self.ai_drawer_drag.active());
        let ai_width = self.drawer_width(_window);
        let card_width = f32::from(_window.viewport_size().width) - self.sidebar_motion.frame.width - 12. - self.drawer_motion.occupied(ai_width);
        if !self.hidden && _window.is_visible() && (self.sidebar_motion.running() || self.drawer_motion.running()) {
            _window.request_animation_frame();
        }
        self.sidebar.update(cx, |sidebar, _| sidebar.frame = self.sidebar_motion.frame);
        if !self.hidden { self.sync_menus(cx); }
        let p = cx.palette().clone();
        let activity=self.hub.secrets.clone();
        let content = match self.active.and_then(|ix| self.sessions.get(ix)) {
            Some(Session { panel: Panel::Files, files: Some(files), .. }) => {
                div().flex_1().min_w_0().min_h_0().flex().child(files.panel.clone()).into_any_element()
            }
            Some(Session { panel: Panel::Forward, forward: Some(forward), .. }) => {
                div().flex_1().min_w_0().min_h_0().flex().child(forward.panel.clone()).into_any_element()
            }
            Some(Session { panel: Panel::Monitor, monitor: Some(monitor), .. }) => {
                div().flex_1().min_w_0().min_h_0().flex().child(monitor.panel.clone()).into_any_element()
            }
            Some(session) => self.render_terminal_card(session, ai_width, card_width, cx).into_any_element(),
            None => self.render_empty(cx).into_any_element(),
        };

        let drag_owner = cx.entity().downgrade();
        let body = div()
            .relative().flex_1().min_w_0().min_h_0().flex().child(content)
            .children(self.picker.as_ref().filter(|picker| picker.read(cx).is_history()).map(|picker| {
                div().absolute().left(px(14.)).right(px(14.)).bottom(px(44.)).child(picker.clone())
            }));
        let palette = self.picker.as_ref().filter(|picker| !picker.read(cx).is_history()).map(|picker| {
            div().id("palette-overlay").occlude().absolute().inset_0()
                .bg(gpui::rgba(0x0a0c1029))
                .flex().justify_center().items_start().pt(px(110.))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.picker = None;
                    this.focus_active(window, cx);
                    cx.notify();
                }))
                .child(div().id("palette-card").w(px(640.))
                    .on_click(|_, _, cx| cx.stop_propagation()).child(picker.clone()))
        });

        div()
            .id("workspace")
            .relative()
            .key_context(CONTEXT)
            .on_drag_move::<tab_drag::DraggedTab>(tab_drag::moved)
            .track_focus(&self.focus_handle)
            .map(|root| self.menu_listeners(root, cx))
            .on_action(cx.listener(Self::focus_host_search))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::restore_terminal_focus))
            .size_full()
            .flex()
            .bg(p.win)
            .font_family(theme::UI_FONT).when(theme::windows_chrome(), |d| d.font(theme::ui_font())).text_size(px(13.)).line_height(gpui::relative(1.3))
            .text_color(p.tx)
            .child(self.sidebar.clone())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .pr(px(12.))
                    .pb(px(12.))
                    .child(div().relative().child(self.render_tab_bar(_window,cx)))
                    .child(self.render_header(cx))
                    .child(
                        div().flex_1().min_h_0().flex().child(body).children(self.drawer_slot(ai_width, cx)),
                    ),
            )
            .children(self.session_menu.as_ref().map(|menu| gpui::deferred(
                gpui::anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(menu.view.clone())
            ).with_priority(3)))
            .children(self.render_tab_menu(_window, cx))
            .children(palette)
            .child(gpui::canvas(|_, _, _| (), move |bounds, _, window, cx| {
                tab_drag::paint_and_listen(window, cx);
                if let Some(owner) = drag_owner.upgrade() {
                    let moved = owner.clone();
                    window.on_mouse_event::<gpui::MouseMoveEvent>(move |e, phase, w, cx| {
                        if phase == gpui::DispatchPhase::Capture {
                            moved.update(cx, |s, cx| s.move_drawer_drag(e, w, cx));
                        }
                    });
                    window.on_mouse_event::<gpui::MouseUpEvent>(move |e, phase, _, cx| {
                        if phase == gpui::DispatchPhase::Capture && e.button == MouseButton::Left {
                            owner.update(cx, |s, cx| {
                                if s.ai_drawer_drag.active() {
                                    s.end_drawer_drag(cx);
                                    cx.stop_propagation();
                                }
                            });
                        }
                    });
                }
                let moved=activity.clone();window.on_mouse_event::<gpui::MouseMoveEvent>(move|_,phase,_,_|{if phase==gpui::DispatchPhase::Capture{moved.activity();}});
                let clicked=activity.clone();window.on_mouse_event::<gpui::MouseDownEvent>(move|_,phase,_,_|{if phase==gpui::DispatchPhase::Capture{clicked.activity();}});
                let scrolled=activity.clone();window.on_mouse_event::<gpui::ScrollEvent>(move|_,phase,_,_|{if phase==gpui::DispatchPhase::Capture{scrolled.activity();}});
                // Paint at the window layer, independent of a dialog content box or sidebar clipping.
                // The component dialog host retains focus trapping and input occlusion above this.
                if window.has_active_dialog(cx) {
                    window.paint_quad(gpui::fill(bounds, p.scrim));
                }
            }).absolute().inset_0())
    }
}

/// The number (1–9) of the tab a ⌘-digit keystroke selects.
pub(crate) fn tab_number(keystroke: &gpui::Keystroke) -> Option<usize> {
    let m = &keystroke.modifiers;
    if if cfg!(windows) { !m.alt || !m.control || m.platform || m.shift } else { !m.platform || m.control || m.alt || m.shift } {
        return None;
    }
    keystroke.key.parse::<usize>().ok().filter(|n| (1..=9).contains(n))
}

/// Color of a tab's status dot: connecting yellow, ok green, failed red, ended grey.
fn session_dot(session: &Session, p: &theme::Palette) -> gpui::Hsla {
    match &session.kind {
        SessionKind::Stream(s) => if s.connected() {p.ok}else{p.tx3},
        SessionKind::Local if session.exited => p.tx3,
        SessionKind::Local => p.ok,
        SessionKind::Ssh(ssh) => match ssh.status {
            ssh::SshStatus::Connecting | ssh::SshStatus::Reconnecting(_) => p.warn,
            ssh::SshStatus::Connected => p.ok,
            ssh::SshStatus::Failed => p.err,
            ssh::SshStatus::Ended | ssh::SshStatus::Pending => p.tx3,
        },
    }
}

fn user_at_host() -> String {
    let user = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_else(|_| "user".into());
    #[cfg(windows)] let host=std::env::var("COMPUTERNAME").unwrap_or_else(|_|"localhost".into());
    #[cfg(unix)] let host = {
        let mut buf = [0u8; 256];
        // SAFETY: buffer is valid for its length.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let end=buf.iter().position(|b|*b==0).unwrap_or(buf.len());
            String::from_utf8_lossy(&buf[..end]).trim_end_matches(".local").to_string()
        } else { "localhost".into() }
    };
    format!("{user}@{host}")
}

fn shell_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

fn local_terminal_summary<'a>(shell: &str, kinds: impl IntoIterator<Item = &'a SessionKind>) -> String {
    let count = kinds.into_iter().filter(|kind| matches!(kind, SessionKind::Local)).count();
    if count == 0 { format!("{shell} · ~") } else { format!("{shell} · {count} 个会话") }
}

/// Abbreviates `$HOME` to `~`.
fn tilde(path: &Path) -> String {
    match std::env::home_dir() {
        Some(home) if path.starts_with(&home) => {
            let rest = path.strip_prefix(&home).unwrap_or(path);
            if rest.as_os_str().is_empty() { "~".into() } else { format!("~/{}", rest.display()) }
        }
        _ => path.display().to_string(),
    }
}

impl Session {
    fn has_display_error(&self, cx: &App) -> bool {
        let terminal = self.terminal.read(cx);
        crate::ai::model::error_line(&terminal.recent_displayed_text(terminal.size().rows as usize)).is_some()
    }
}
