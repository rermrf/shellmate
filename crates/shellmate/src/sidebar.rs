//! Left column: host search, filter, grouped host list, local terminal entry; or, collapsed, the
//! narrow rail of the same things ([`rail`]).

mod motion;
mod rail;
pub(crate) use motion::{SidebarFrame, SidebarMotion};
pub(crate) use rail::RAIL_WIDTH;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::assets::IconName as Lucide;
use gpui::component::input::InputState;
use gpui::component::menu::DropdownMenu as _;
use gpui::component::tooltip::Tooltip;
use gpui::component::Icon;
use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, FontWeight, KeyBinding, SharedString, Subscription,
    Window, actions, div, px,
};
use shellmate_core::{Host, HostBook, HostFilter, HostId, HostSection, minutes_since, relative_time, sections};

use crate::theme::{ActivePalette, Palette};
use crate::icons::AppIcon;
use crate::ui::{card_shadow, dot, item_shadow, kbd, window_drag_area, SegmentItem};

pub const SIDEBAR_WIDTH: f32 = 284.;

/// What the sidebar and the rail say about the connection state of the footer: no sync yet.
pub const SYNC_STATUS: &str = "本地配置 · 未开启同步";

actions!(sidebar, [ConnectSelected]);

const LIST_CONTEXT: &str = "HostList";

/// Key bindings of the host list (Enter connects the selected host).
pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("enter", ConnectSelected, Some(LIST_CONTEXT))]);
}

/// Connection state of a host that has an open session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveStatus {
    Ok,
    /// Connecting (or reconnecting): yellow.
    Connecting,
    Failed,
}

impl LiveStatus {
    /// Which status wins when a host has several sessions (lower is better).
    pub fn rank(self) -> u8 {
        match self {
            LiveStatus::Ok => 0,
            LiveStatus::Connecting => 1,
            LiveStatus::Failed => 2,
        }
    }
}

/// The tab on screen, as far as the sidebar and the rail are concerned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Active {
    #[default]
    None,
    /// A local terminal.
    Local,
    /// A tab of this saved host.
    Host(String),
}

pub enum SidebarEvent {
    OpenLocal,
    Connect(HostId),
    NewPersistent(HostId),
    NamePersistent(HostId, crate::persistent::PersistentTerminal),
    CheckPersistent(HostId, crate::persistent::PersistentTerminal),
    ForgetPersistent(HostId, crate::persistent::PersistentTerminal),
    ResumePersistent(HostId, crate::persistent::PersistentTerminal),
    ReviewEndPersistent(HostId, crate::persistent::PersistentTerminal),
    /// A click on a host of the rail that has a tab: show it.
    ActivateHost(HostId),
    /// 搜索主机 on the rail: show the sidebar and put the cursor in its search field.
    SearchHosts,
    Settings,
    ToggleSidebar,
    /// Open the editor for a new host.
    NewHost,
    EditHost(HostId),
    /// Open the editor for a new host prefilled from this one.
    DuplicateHost(HostId),
    DeleteHost(HostId),
    /// Open the ssh config importer.
    ImportConfig,
}

pub struct Sidebar {
    book: Rc<HostBook>,
    store: shellmate_store::SharedStore,
    search: Entity<InputState>,
    filter: HostFilter,
    collapsed: HashSet<String>,
    selected: Option<String>,
    /// Focus of the host list, so Enter reaches it after a click on a row.
    list_focus: FocusHandle,
    pub(crate) scroll: gpui::ScrollHandle,
    rail_scroll: gpui::ScrollHandle,
    live: HashMap<String, LiveStatus>,
    session_count: usize,
    local_summary: SharedString,
    /// Collapsed to the rail.
    rail: bool,
    pub(crate) frame: SidebarFrame,
    /// A local terminal is running.
    local_alive: bool,
    active: Active,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

/// Creating and resuming persistent terminals depends only on the saved protocol.
fn persistent_menu_host(host: &Host) -> Option<Host> {
    (host.protocol == shellmate_core::Protocol::Ssh).then(|| host.clone())
}

/// Current unix time in seconds, for "x minutes ago" labels.
fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Sidebar {
    pub fn new(book: Rc<HostBook>, store: shellmate_store::SharedStore, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索名称、地址"));
        let subscriptions = vec![cx.observe(&search, |_, _, cx| cx.notify())];
        Self {
            book,
            store,
            search,
            filter: HostFilter::All,
            collapsed: HashSet::new(),
            selected: None,
            list_focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            rail_scroll: gpui::ScrollHandle::new(),
            live: HashMap::new(),
            session_count: 0,
            local_summary: "zsh · ~".into(),
            rail: false,
            frame: SidebarFrame::endpoint(true),
            local_alive: false,
            active: Active::None,
            _subscriptions: subscriptions,
        }
    }

    fn connect_selected(&mut self, _: &ConnectSelected, _: &mut Window, cx: &mut Context<Self>) {
        let host = self.selected.as_deref().and_then(|id| self.book.host(&HostId::from_raw(id)));
        if let Some(host) = host {
            cx.emit(SidebarEvent::Connect(host.id.clone()));
        }
    }

    /// Replaces the host list (after loading or editing the library).
    pub fn set_book(&mut self, book: Rc<HostBook>, cx: &mut Context<Self>) {
        self.book = book;
        cx.notify();
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rail {
            self.search.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// Updates live-session info shown in the list.
    pub fn set_sessions(
        &mut self,
        count: usize,
        live: HashMap<String, LiveStatus>,
        local_summary: SharedString,
        cx: &mut Context<Self>,
    ) {
        self.session_count = count;
        self.live = live;
        self.local_summary = local_summary;
        cx.notify();
    }

    /// Shows the sidebar (`false`) or only its rail (`true`).
    pub fn set_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.rail != collapsed {
            self.rail = collapsed;
            cx.notify();
        }
    }

    fn shared_footer(&self) -> bool {
        self.frame != SidebarFrame::endpoint(!self.rail)
    }

    /// What the rail shows besides the hosts: whether a local terminal is running and which tab is on screen.
    pub fn set_rail_state(&mut self, local_alive: bool, active: Active, cx: &mut Context<Self>) {
        self.local_alive = local_alive;
        self.active = active;
        cx.notify();
    }

    pub fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.selected = id;
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let icon_button = |id: &'static str, icon: AppIcon, tip: &'static str| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|d| d.bg(p.card3.opacity(0.7)))
                .child(icon.icon().text_color(p.tx2))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        };
        let windows = crate::theme::windows_chrome();
        let host_count = self.book.hosts.len();
        let summary = format!("{host_count} 台 · {} 个会话", self.session_count);
        let top = div().id("sidebar-drag").map(|d| if windows { d } else { window_drag_area(d) })
            .h(px(if windows { super::workspace::caption::HEIGHT } else { 54. }))
            .flex().items_center().justify_end().gap(px(4.)).pr(px(5.))
            .when(windows, |d| d.child(window_drag_area(div().id("host-heading"))
                .h_full().flex_1().min_w_0().flex().items_center().pl(px(6.))
                .text_size(px(23.)).line_height(px(30.)).font_weight(FontWeight::BOLD).text_color(p.tx).child("主机")))
            .child(icon_button("toggle-sidebar", AppIcon::Sidebar, if windows { "隐藏侧栏 Ctrl+Shift+S" } else { "隐藏侧栏 ⌃⌘S" })
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::ToggleSidebar))))
            .child(icon_button("new-host", AppIcon::Plus, if windows { "新建主机 Ctrl+Shift+N" } else { "新建主机" })
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::NewHost))));
        if windows {
            return div().h(px(84.)).flex_none().child(top)
                .child(window_drag_area(div().id("host-summary")).pl(px(6.)).text_color(p.tx2)
                    .text_size(px(12.)).line_height(px(17.)).child(summary));
        }
        div().h(px(124.)).flex_none()
            .child(top)
            .child(
                div()
                    .px(px(6.))
                    .pt(px(2.))
                    .pb(px(13.))
                    .child(div().relative().left(px(1.5)).top(px(-0.5)).line_height(px(37.)).text_size(px(26.)).font_weight(FontWeight::BOLD).text_color(p.tx).child("主机"))
                    .child(
                        div()
                            .mt(px(3.)).relative().left(px(-2.)).line_height(px(15.))
                            .text_size(px(12.))
                            .text_color(p.tx2)
                            .child(summary),
                    ),
            )
    }

    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shortcut = if crate::theme::windows_chrome() { "Ctrl+Shift+K" } else { "⌘K" };
        crate::ui::search_input(&self.search, crate::ui::Surface::Window).primary(
            div().id("sidebar-palette").flex_none().cursor_pointer().child(kbd(shortcut, cx))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::SearchHosts))),
        )
    }

    fn render_filter(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let items = HostFilter::ALL
            .iter()
            .map(|f| SegmentItem::new(f.label(), *f == self.filter))
            .collect();
        let this = cx.entity().downgrade();
        crate::ui::Segments::Equal.render(
            "host-filter",
            items,
            move |i, _, cx| {
                this.update(cx, |s, cx| {
                    s.filter = HostFilter::ALL[i];
                    cx.notify();
                })
                .ok();
            },
            cx,
        )
        .mt(px(12.)).h(px(34.)).flex_none()
    }

    fn render_local(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let selected = self.selected.as_deref() == Some("local");
        div()
            .id("local-terminal")
            .mt(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(51.)).mb(px(1.)).flex_none()
            .px(px(10.))
            .rounded(px(12.))
            .cursor_pointer()
            .when(selected, |d| d.bg(p.card).shadow(item_shadow(&p)))
            .when(!selected, |d| d.hover(|d| d.bg(p.card.opacity(0.55))))
            .child(
                div().relative()
                    .size(px(32.)).flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(shellmate_term::colors::to_hsla(cx.terminal_style().palette.background))
                    .child(AppIcon::LocalTerminal.icon().text_color(shellmate_term::colors::to_hsla(cx.terminal_style().palette.foreground)))
                    .when(self.local_alive,|tile|tile.child(div().absolute().right(px(-2.)).bottom(px(-2.)).size(px(12.)).rounded_full().bg(p.ok).border_2().border_color(p.win))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(13.5)).line_height(px(19.)).font_weight(FontWeight::SEMIBOLD).text_color(p.tx).child("本机终端"))
                    .child(div().text_size(px(11.5)).line_height(px(13.)).mt(px(1.)).text_color(p.tx2).truncate().child(self.local_summary.clone())),
            )
            .child(kbd(if crate::theme::windows_chrome() { "Ctrl+Shift+T" } else { "⌘T" }, cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.selected = Some("local".into());
                cx.emit(SidebarEvent::OpenLocal);
            }))
    }

    fn render_section(&self, section: &HostSection, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let title: SharedString = section.title.clone().into();
        let key = section.key();
        let open = !self.collapsed.contains(&key);
        let header = div()
            .id(SharedString::from(format!("group-{key}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(25.)).flex_none()
            .px(px(8.))
            .cursor_pointer()
            .text_size(px(12.)).line_height(px(15.)).font_weight(FontWeight::SEMIBOLD)
            .text_color(p.tx2)
            .child(
                div().w(px(10.)).h(px(15.)).flex_none().child(crate::icons::group_chevron(open).text_color(p.tx2)),
            )
            .child(crate::ui::ellipsis(SharedString::from(format!("group-label-{key}")),title).flex_1())
            .child(div().text_size(px(12.)).line_height(px(15.)).font_weight(FontWeight::MEDIUM).text_color(p.tx3).child(section.hosts.len().to_string()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.collapsed.remove(&key) {
                    this.collapsed.insert(key.clone());
                }
                cx.notify();
            }));

        let rows = open.then(|| {
            let tone = section.tone;
            section
                .hosts
                .iter()
                .map(|h| self.render_host(h, tone, &p, cx).into_any_element())
                .collect::<Vec<_>>()
        });
        div().flex().flex_col().flex_none().gap(px(2.)).child(header).children(rows.into_iter().flatten())
    }

    fn render_host(
        &self,
        host: &Host,
        tone: shellmate_core::GroupTone,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = self.selected.as_deref() == Some(host.id.as_str());
        let live = self.live.get(host.id.as_str()).copied();
        let sub = match (self.filter, host.last_connected_at) {
            (HostFilter::Recent, Some(at)) => {
                format!("{} · {}", relative_time(minutes_since(unix_now(), at)), host.addr)
            }
            _ => host.address_line(),
        };
        let id = host.id.clone();

        let avatar = host_avatar(host, tone, live, Avatar { size: 32., radius: 10., dot: 12. }, p);

        let room = 185. - if selected { if live.is_some() { 34. } else { 84. } } else { 0. }
            - host.badge().map_or(0., |b| crate::tabs::chip_estimate(b) + 12.);
        let name_line = div().min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                crate::ui::identity(SharedString::from(format!("host-title-{}",host.id)), &host.name, (room - if host.favorite { 16. } else { 0. }).max(48.), 13.5)
                    .text_size(px(13.5)).line_height(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.tx),
            )
            .when(host.favorite, |d| d.child(div().flex_none().text_size(px(11.)).line_height(px(13.)).font_weight(FontWeight::NORMAL).text_color(p.warn).child("★")));

        div()
            .id(SharedString::from(format!("host-{}", host.id)))
            .relative()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(50.)).flex_none()
            .px(px(10.))
            .rounded(px(12.))
            .cursor_pointer()
            .when(selected, |d| d.bg(p.card).shadow(item_shadow(p)))
            .when(!selected, |d| d.hover(|d| d.bg(p.card.opacity(0.55))))
            .child(avatar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(name_line)
                    .child(crate::ui::identity(SharedString::from(format!("host-address-{}",host.id)), &sub, room.max(48.), 11.5).mt(px(1.)).text_size(px(11.5)).line_height(px(13.)).text_color(p.tx2)),
            )
            .children(host.badge().map(|b| {
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(p.card3)
                    .text_size(px(10.5)).line_height(px(12.))
                    .text_color(p.tx2)
                    .child(b)
            }))
            .children((selected&&!self.live.contains_key(host.id.as_str())).then(|| {
                let connect_id = host.id.clone();
                div()
                    .id(SharedString::from(format!("connect-{}", host.id)))
                    .flex_none()
                    .px(px(8.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .bg(p.accs)
                    .text_color(p.acc)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(|d| d.bg(p.acc).text_color(gpui::white()))
                    .child("连接")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(SidebarEvent::Connect(connect_id.clone()));
                    }))
            }))
            .children(selected.then(|| {
                let sidebar = cx.entity().downgrade();
                let host_id = host.id.clone();
                let persistent_host = persistent_menu_host(host);
                let store = self.store.clone();
                crate::ui::more_button(SharedString::from(format!("menu-{}", host.id)))
                    .bg(p.card2).text_color(p.tx2)
                    .dropdown_menu(move |menu, window, cx| {
                        let item = |label: &'static str, icon: Icon, event: fn(HostId) -> SidebarEvent| {
                            let (sidebar, host_id) = (sidebar.clone(), host_id.clone());
                            crate::ui::menu::option(label).icon(icon).on_click(move |_, _, cx| {
                                sidebar.update(cx, |_, cx| cx.emit(event(host_id.clone()))).ok();
                            })
                        };
                        let mut menu = crate::ui::menu::options(menu).item(item("连接", Icon::new(Lucide::Play), SidebarEvent::Connect));
                        if let Some(host) = &persistent_host {
                            menu = menu.item(item("打开持久终端", AppIcon::LocalTerminal.at(15.), SidebarEvent::NewPersistent));
                            match crate::persistent::PersistentTerminal::list(&store.borrow(), host, &crate::connect::default_user()) {
                                Ok(entries) => for entry in entries {
                                    let sidebar = sidebar.clone();
                                    let id = host_id.clone();
                                    menu = menu.submenu(entry.label(), window, cx, move |menu,_,_| {
                                        let action = |label: &'static str, event: fn(HostId, crate::persistent::PersistentTerminal) -> SidebarEvent| {
                                            let (sidebar,id,entry) = (sidebar.clone(),id.clone(),entry.clone());
                                            crate::ui::menu::option(label).on_click(move |_,_,cx| {
                                                sidebar.update(cx, |_,cx|cx.emit(event(id.clone(),entry.clone()))).ok();
                                            })
                                        };
                                        menu.item(crate::ui::menu::option(entry.last_seen()).disabled(true))
                                            .item(action("继续终端", SidebarEvent::ResumePersistent))
                                            .item(action("重命名…", SidebarEvent::NamePersistent))
                                            .item(action("检查状态", SidebarEvent::CheckPersistent))
                                            .item(action("移除本地记录…", SidebarEvent::ForgetPersistent))
                                            .separator().item(action("接回并结束…", SidebarEvent::ReviewEndPersistent))
                                    });
                                },
                                Err(error) => log::error!("读取持久终端列表失败：{error}"),
                            }
                        }
                        menu.item(item("编辑", Icon::new(Lucide::Pencil), SidebarEvent::EditHost))
                            .item(item("复制为新主机", Icon::new(Lucide::Copy), SidebarEvent::DuplicateHost))
                            .separator()
                            .item(item("删除", Icon::new(Lucide::Trash), SidebarEvent::DeleteHost))
                    })
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.selected = Some(id.to_string());
                window.focus(&this.list_focus, cx);
                if event.click_count() >= 2 {
                    cx.emit(SidebarEvent::Connect(id.clone()));
                }
                cx.notify();
            }))
    }

    /// Shown when the library has no hosts at all.
    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let button = |id: &'static str, label: &'static str, icon: Option<Lucide>| {
            div()
                .id(id)
                .w_full()
                .h(px(34.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded(px(10.))
                .bg(p.card)
                .border_1()
                .border_color(p.line)
                .text_size(px(12.5))
                .text_color(p.tx)
                .cursor_pointer()
                .hover(|d| d.bg(p.card2))
                .children(icon.map(|icon| Icon::new(icon).size(px(14.)).text_color(p.tx2)))
                .child(label)
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .pt(px(36.))
            .px(px(10.))
            .child(
                div()
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.))
                    .bg(p.card)
                    .border_1()
                    .border_color(p.line)
                    .child(Icon::new(Lucide::RadioTower).size(px(20.)).text_color(p.tx3)),
            )
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(p.tx).child("还没有主机"))
            .child(
                div()
                    .mb(px(6.))
                    .text_center()
                    .text_size(px(12.))
                    .text_color(p.tx3)
                    .child("添加第一台服务器，或从 ~/.ssh/config 导入已有的主机。"),
            )
            .child(
                button("empty-new-host", "新建主机", Some(Lucide::Plus))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::NewHost))),
            )
            .child(
                button("empty-import", "从 ~/.ssh/config 导入", None)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SidebarEvent::ImportConfig))),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(48.))
            .pl(px(12.)).pr(px(10.))
            .mt(px(8.))
            .rounded(px(14.))
            .when(!self.shared_footer(), |card| card.bg(p.card).shadow(card_shadow(&p)))
            .child(dot(if crate::prototype_fixture(){p.ok}else{p.tx3}, 8.))
            .child(div().flex_1().text_size(px(12.)).line_height(px(15.)).font_weight(FontWeight::NORMAL).text_color(p.tx2).child(SYNC_STATUS))
            .child(
                div()
                    .id("settings")
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.)).bg(p.card2)
                    .cursor_pointer().hover(|d|d.bg(p.card2))
                    .on_click(cx.listener(|_,_,_,cx|cx.emit(SidebarEvent::Settings)))
                    .child(AppIcon::Settings.icon().text_color(p.tx2))
                    .tooltip(|window, cx| Tooltip::new(if crate::theme::windows_chrome() { "设置 Ctrl+Shift+," } else { "设置" }).build(window, cx)),
            )
    }
}

/// The measures of a host's avatar: the list's and the rail's differ a little.
#[derive(Clone, Copy)]
pub(crate) struct Avatar {
    pub size: f32,
    pub radius: f32,
    /// The status dot's diameter.
    pub dot: f32,
}

/// The tinted square with the host's initials and, when it has a tab, the dot that says how that tab is.
pub(crate) fn host_avatar(
    host: &Host,
    tone: shellmate_core::GroupTone,
    live: Option<LiveStatus>,
    avatar: Avatar,
    p: &Palette,
) -> gpui::Div {
    let (tone_bg, tone_fg) = p.tone(tone);
    div()
        .relative()
        .size(px(avatar.size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(avatar.radius))
        .bg(tone_bg)
        .text_color(tone_fg)
        .text_size(px(11.)).line_height(px(13.))
        .font_weight(FontWeight::BOLD)
        .child(host.monogram())
        .children(live.map(|status| {
            let color = match status {
                LiveStatus::Ok => p.ok,
                LiveStatus::Connecting => p.warn,
                LiveStatus::Failed => p.err,
            };
            div()
                .absolute()
                .right(px(-2.))
                .bottom(px(-2.))
                .size(px(avatar.dot))
                .rounded_full()
                .border_2()
                .border_color(p.win)
                .bg(color)
        }))
}

impl Sidebar {
    fn render_full(&self, cx: &mut Context<Self>) -> gpui::Div {
        let query = self.search.read(cx).value();
        let book = self.book.clone();
        let sections = sections(&book, self.filter, &query);
        let p = cx.palette().clone();

        let list = if book.hosts.is_empty() {
            vec![self.render_empty(cx).into_any_element()]
        } else if sections.is_empty() {
            vec![
                div()
                    .py(px(28.))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(p.tx3)
                    .child("没有匹配的主机")
                    .into_any_element(),
            ]
        } else {
            sections.iter().map(|s| self.render_section(s, cx).into_any_element()).collect()
        };

        div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .pl(px(12.))
            .pr(px(12.))
            .pb(px(12.))
            .child(div().flex_1().min_h_0().flex().flex_col().relative().when(!crate::theme::windows_chrome(), |d| d.top(px(-1.)))
            .child(self.render_header(cx))
            .child(self.render_search(cx))
            .child(self.render_filter(cx))
            .child(self.render_local(cx))
            .child(
                crate::ui::scroll::page_scroll("host-list-fades", div()
                    .id("host-list")
                    .key_context(LIST_CONTEXT)
                    .track_focus(&self.list_focus)
                    .on_action(cx.listener(Self::connect_selected))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().flex().flex_col().gap(px(11.5)).pt(px(11.))
                    .pb(px(8.))
                    .children(list), &self.scroll, cx.palette().win, 8.),
            ))
            .child(self.render_footer(cx))
    }
}

impl Render for Sidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.shared_footer() {
            return if self.rail { self.render_rail(cx) } else { self.render_full(cx) };
        }

        let frame = self.frame;
        let openness = frame.openness();
        let palette = cx.palette().clone();
        let mut viewport = div().absolute().inset_0().overflow_hidden();
        if frame.content > 0. || !self.rail {
            viewport = viewport.child(self.render_full(cx).absolute().top_0().left_0().opacity(frame.content.max(0.)));
            if frame.content <= 0. {
                // Mount search immediately on expansion, without invisible pointer targets.
                viewport = viewport.child(div().absolute().inset_0().occlude());
            }
        }
        if frame.content < 0. {
            viewport = viewport.child(self.render_rail(cx).absolute().top_0().left_0().opacity(-frame.content));
        }

        let inset = px(18. - 6. * openness);
        div().relative().flex_none().h_full().w(px(frame.width)).bg(palette.win)
            .child(div().absolute().left(inset).right(inset).bottom(px(12.))
                .h(px(40. + 8. * openness)).rounded(px(13. + openness))
                .bg(palette.card).shadow(card_shadow(&palette)))
            .child(viewport)
    }
}

#[cfg(test)]
mod persistent {
    use super::persistent_menu_host;
    use crate::persistent::PersistentTerminal;
    use shellmate_core::{Host, Protocol};
    use shellmate_store::HostStore;

    #[test]
    fn ssh_menu_offers_creation_and_finds_existing_terminals_on_every_platform() {
        let mut store = HostStore::open_in_memory().unwrap();
        let mut host = Host::new("work", "example.test");
        let target = persistent_menu_host(&host).expect("SSH should offer a new persistent terminal");
        let entry = PersistentTerminal::create(&mut store, &target, "alice").unwrap();
        let reopened = persistent_menu_host(&host).unwrap();
        assert_eq!(PersistentTerminal::list(&store, &reopened, "alice").unwrap(), [entry]);

        for protocol in [Protocol::Mosh, Protocol::Telnet, Protocol::Serial] {
            host.protocol = protocol;
            assert!(persistent_menu_host(&host).is_none(), "{protocol:?}");
        }
    }
}
