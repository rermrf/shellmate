use super::*;
use crate::dialogs::{self, DialogBody, Tone};
use gpui::{ClipboardItem, Task};
use shellmate_ai::session_tools::{CommandSnapshot, TerminalReference};
use shellmate_term::command_blocks::{CommandBlock, Status};
use std::time::Duration;

impl Workspace {
    pub(super) fn open_command_records(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.focused_session() else {
            return;
        };
        let terminal = session.terminal.clone();
        let view = session.view.clone();
        let title = session.title.clone();
        let id = session.id;
        let endpoint = self
            .hub
            .catalog
            .list()
            .into_iter()
            .find(|e| e.binding.session == id);
        let reference = TerminalReference {
            command: None,
            range: 0..0,
            text: String::new(),
            target: endpoint
                .as_ref()
                .map(|e| e.target.clone())
                .unwrap_or_else(|| shellmate_ai::session_tools::Destination {
                    session_id: format!("closed-{id}"),
                    label: title.to_string(),
                    protocol: session
                        .host()
                        .map_or("本机终端", |h| h.protocol.label())
                        .into(),
                    host_id: session.host().map(|h| h.id.to_string()),
                    cwd: None,
                }),
            resource_id: endpoint.and_then(|e| e.binding.resource.map(|r| r.id)),
            resource_key: None,
        };
        let workspace = cx.weak_entity();
        let body = cx.new(|cx| {
            let subscription = cx.observe(&terminal, |_: &mut CommandRecords, _, cx| cx.notify());
            let tick = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            });
            CommandRecords {
                workspace,
                reference,
                expanded: None,
                output: None,
                output_subscription: None,
                scroll: gpui::ScrollHandle::new(),
                terminal,
                view,
                blocks: vec![],
                copied: None,
                _subscription: subscription,
                _tick: tick,
            }
        });
        dialogs::open(w, cx, format!("本次执行 · {title}"), 760., body);
    }
    pub(crate) fn quote_execution(
        &mut self,
        reference: TerminalReference,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_ai(w, cx);
        if let Some(drawer) = &self.ai_drawer {
            #[cfg(debug_assertions)]
            if crate::prototype_fixture(){drawer.update(cx,|d,_|{d.fixture=true;d.configured=true;});}
            drawer.update(cx, |d, cx| d.append_execution_reference(reference, w, cx));
        }
    }
    pub(crate) fn reveal_command_reference(
        &mut self,
        reference: TerminalReference,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = reference.command.as_ref() else {
            return;
        };
        let source = (snapshot.instance == shellmate_term::command_blocks::instance_id())
            .then(|| self.hub.catalog.lookup(&reference.target.session_id).ok())
            .flatten();
        if let Some(source) = source {
            let id = source.binding.session;
            let block_id = snapshot.block_id;
            let fallback = reference.clone();
            let workspace = cx.weak_entity();
            w.defer(cx, move |w, cx| {
                let located = super::hub::Route::Session(id)
                    .target(cx)
                    .and_then(|owner| {
                        owner.update(cx, |ws, w, cx| {
                            let Some(ix) = ws.sessions.iter().position(|s| s.id == id) else {
                                return false;
                            };
                            if !ws.sessions[ix]
                                .terminal
                                .update(cx, |t, cx| t.locate_command(block_id, cx))
                            {
                                return false;
                            }
                            ws.activate_tab(ix, false, w, cx);
                            ws.show_panel(Panel::Terminal, w, cx);
                            w.activate_window();
                            true
                        })
                    })
                    .unwrap_or(false);
                if !located {
                    crate::command_output::open_snapshot(fallback, workspace, w, cx);
                }
            });
        } else {
            crate::command_output::open_snapshot(reference, cx.weak_entity(), w, cx);
        }
    }
    pub(crate) fn command_reference_available(
        &self,
        reference: &TerminalReference,
        cx: &App,
    ) -> bool {
        let Some(snapshot) = &reference.command else {
            return false;
        };
        if snapshot.instance != shellmate_term::command_blocks::instance_id() {
            return false;
        }
        let Ok(source) = self.hub.catalog.lookup(&reference.target.session_id) else {
            return false;
        };
        let Some(owner) = super::hub::Route::Session(source.binding.session).target(cx) else {
            return false;
        };
        let Some(workspace) = owner.workspace.upgrade() else {
            return false;
        };
        workspace
            .read(cx)
            .sessions
            .iter()
            .find(|s| s.id == source.binding.session)
            .is_some_and(|s| {
                s.terminal
                    .read(cx)
                    .command_blocks()
                    .iter()
                    .any(|b| b.id == snapshot.block_id && b.located)
            })
    }
}
struct CommandRecords {
    workspace: gpui::WeakEntity<Workspace>,
    reference: TerminalReference,
    expanded: Option<u64>,
    output: Option<Entity<crate::command_output::Output>>,
    output_subscription: Option<Subscription>,
    scroll: gpui::ScrollHandle,
    terminal: Entity<Terminal>,
    view: Entity<TerminalView>,
    blocks: Vec<CommandBlock>,
    copied: Option<(u64, bool)>,
    _subscription: Subscription,
    _tick: Task<()>,
}
fn duration(d: Duration) -> String {
    if d.as_secs() < 1 {
        format!("{} ms", d.as_millis())
    } else if d.as_secs() < 60 {
        format!("{:.1} 秒", d.as_secs_f64())
    } else {
        format!("{} 分 {} 秒", d.as_secs() / 60, d.as_secs() % 60)
    }
}
fn status(block: &CommandBlock) -> String {
    match block.status {
        Status::Running => "运行中".into(),
        Status::Exited(0) => "成功".into(),
        Status::Exited(code) => format!("退出 {code}"),
        Status::Unknown => "结果未知".into(),
        Status::Disconnected => "连接已结束".into(),
    }
}
impl CommandRecords {
    fn snapshot(&self, id: u64, cx: &App) -> Option<CommandSnapshot> {
        let blocks = self.terminal.read(cx).command_blocks();
        let b = blocks.iter().find(|b| b.id == id)?;
        Some(CommandSnapshot {
            instance: shellmate_term::command_blocks::instance_id().into(),
            block_id: b.id,
            command: b.command.to_string(),
            cwd: b.cwd.as_deref().map(str::to_owned),
            status: status(b),
            started_at: b.started_at,
            elapsed_ms: b.elapsed.as_millis().min(u64::MAX as u128) as u64,
            output: b.output.as_deref().map(str::to_owned),
            truncated: b.truncated,
            interactive: b.interactive,
            selection: None,
        })
    }
    fn expand(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.expanded == Some(id) {
            self.expanded = None;
            self.output = None;
            self.output_subscription = None;
            cx.notify();
            return;
        }
        let Some(snapshot) = self.snapshot(id, cx) else {
            return;
        };
        let pane = cx.new(|cx| crate::command_output::Output::new(snapshot, true, w, cx));
        self.output_subscription = Some(cx.subscribe_in(
            &pane,
            w,
            move |s, output, event: &crate::command_output::Event, w, cx| {
                let crate::command_output::Event::Reference(range) = event;
                if let Some(snapshot) =
                    crate::command_output::selected(&output.read(cx).snapshot, range.clone())
                {
                    s.quote(snapshot, w, cx);
                }
            },
        ));
        self.expanded = Some(id);
        self.output = Some(pane);
        cx.notify();
    }
    fn quote(&mut self, snapshot: CommandSnapshot, w: &mut Window, cx: &mut Context<Self>) {
        let mut reference = self.reference.clone();
        reference.command = Some(snapshot);
        let command = &reference.command.as_ref().unwrap().command;
        reference.text = format!(
            "@{} · {}",
            reference.target.label.chars()
                .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                .take(20).collect::<String>(),
            command.chars()
                .filter(|c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                .take(32).collect::<String>()
        );
        reference.range = 0..reference.text.len();
        let workspace = self.workspace.clone();
        self.dismiss(w, cx);
        w.defer(cx, move |w, cx| {
            workspace
                .update(cx, |s, cx| s.quote_execution(reference, w, cx))
                .ok();
        });
    }
    fn copy(&mut self, id: u64, output: bool, cx: &mut Context<Self>) {
        let blocks = self.terminal.read(cx).command_blocks();
        let Some(block) = blocks.iter().find(|b| b.id == id) else {
            return;
        };
        let text = if output {
            block.output.as_deref().map(str::to_owned)
        } else {
            Some(block.command.to_string())
        };
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.copied = Some((id, output));
            cx.notify();
        }
    }
    fn locate(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.terminal.update(cx, |t, cx| t.locate_command(id, cx)) {
            self.dismiss(w, cx);
            w.focus(&self.view.focus_handle(cx), cx);
        }
    }
}
impl DialogBody for CommandRecords {
    fn confirm(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        w.focus(&self.view.focus_handle(cx), cx);
        true
    }
    fn cancel(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        w.focus(&self.view.focus_handle(cx), cx);
    }
}
impl Render for CommandRecords {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        self.blocks = self.terminal.read(cx).command_blocks();
        if let Some(id) = self.expanded
            && self
                .output
                .as_ref()
                .is_some_and(|o| o.read(cx).snapshot.status == "运行中")
            && self
                .blocks
                .iter()
                .any(|b| b.id == id && b.status != Status::Running)
        {
            self.expanded = None;
            self.expand(id, w, cx);
        }
        let count = self.blocks.len();
        let empty = if self.terminal.read(cx).command_blocks_supported() {
            "当前连接还没有可展示的命令"
        } else {
            "此终端尚未上报命令标记。使用新版新建 zsh/bash 终端或重新连接 SSH 后可记录。"
        };
        dialogs::stack()
            .child(div().text_size(px(12.)).text_color(p.tx2).child("仅保留本次连接的最近 200 次执行；不会自动保存到磁盘。"))
            .when(count==0,|d|d.child(div().py(px(40.)).text_color(p.tx2).child(empty)))
            .when(count>0,|d|d.child(dialogs::scroll_body("command-records-list",div().w_full().flex().flex_col().gap(px(4.)).children((0..count).map(|index|{
                let s=&*self;let p=cx.palette().clone();
                    let block=&s.blocks[index];let id=block.id;
                    let color=match block.status{Status::Running=>p.acc,Status::Exited(0)=>p.ok,Status::Exited(_)=>p.err,_=>p.tx3};
                    let can_output=block.output.is_some();let locate=block.located;
                    let note=if block.interactive{"交互程序 · 不截取 TUI 画面"}else if block.truncated{if can_output{"输出截取 · 复制可见部分"}else{"输出已释放"}}else{""};
                    let output_tip=if block.interactive{"交互程序不提供输出快照"}else if block.status==Status::Running{"命令完成后可复制输出"}else if block.truncated{"复制已保留的输出片段"}else{"复制命令输出"};
                    let time=shellmate_term::archive::local_time(block.started_at,"%H:%M:%S");
                    let ended=block.ended_at.map(|t|format!("完成于 {}",shellmate_term::archive::local_time(t,"%H:%M:%S")));
                    div().id(("command-record",id as usize)).group("command-record").w_full().min_h(px(74.)).px(px(12.)).py(px(10.)).rounded(px(12.)).hover(|d|d.bg(p.card2)).flex().flex_col().gap(px(6.))
                        .child(div().id(("expand-command",id as usize)).cursor_pointer().flex().items_center().gap(px(8.)).on_click(cx.listener(move|s,_,w,cx|s.expand(id,w,cx)))
                            .child(crate::icons::group_chevron(s.expanded==Some(id)).text_color(p.tx3))
                            .child(dot(color,6.))
                            .child(crate::ui::ellipsis(("command-text",id as usize),block.command.to_string()).flex_1().font_family(theme::MONO_FONT).text_size(px(13.)).text_color(p.tx))
                            .child(div().flex_none().text_size(px(11.)).text_color(color).child(status(block)))
                            .child(div().flex_none().text_size(px(11.)).text_color(p.tx2).child(format!("用时 {}",duration(block.elapsed)))))
                        .child(div().flex().items_center().gap(px(10.))
                            .child(div().id(("command-time",id as usize)).flex_none().text_size(px(11.)).text_color(p.tx3).child(time).when_some(ended,|d,time|d.tooltip(move|w,cx|Tooltip::new(time.clone()).build(w,cx))))
                            .child(crate::ui::ellipsis(("command-cwd",id as usize),block.cwd.as_deref().unwrap_or("目录未上报").to_string()).flex_1().text_size(px(11.)).text_color(p.tx2))
                            .child(div().text_size(px(10.)).text_color(p.tx3).child(note))
                            .child(div().flex_none().flex().gap(px(4.)).invisible().group_hover("command-record",|d|d.visible())
                                .child(div().id(("quote-command",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).hover(|d|d.bg(p.accs)).cursor_pointer().text_color(p.acc).child(AppIcon::Ai.icon()).tooltip(|w,cx|Tooltip::new("引用到 AI 输入框").build(w,cx)).on_click(cx.listener(move|s,_,w,cx|{if let Some(snapshot)=s.snapshot(id,cx){s.quote(snapshot,w,cx);}})))
                                .child(div().id(("copy-command",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).hover(|d|d.bg(p.accs)).cursor_pointer().text_color(p.tx2)
                                    .child(if s.copied==Some((id,false)){AppIcon::Check.icon()}else{AppIcon::Copy.icon()}).tooltip(|w,cx|Tooltip::new("复制命令").build(w,cx)).on_click(cx.listener(move|s,_,_,cx|s.copy(id,false,cx))))
                                .child(div().id(("copy-command-output",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).text_color(p.tx2).when(!can_output,|d|d.opacity(0.35)).when(can_output,|d|d.cursor_pointer().hover(|d|d.bg(p.accs)).on_click(cx.listener(move|s,_,_,cx|s.copy(id,true,cx))))
                                    .child(if s.copied==Some((id,true)){AppIcon::Check.icon()}else{AppIcon::File.at(14.)}).tooltip(move|w,cx|Tooltip::new(output_tip).build(w,cx)))
                                .child(div().id(("locate-command",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).text_color(p.tx2).when(!locate,|d|d.opacity(0.35)).when(locate,|d|d.cursor_pointer().hover(|d|d.bg(p.accs)).on_click(cx.listener(move|s,_,w,cx|s.locate(id,w,cx))))
                                    .child(AppIcon::Search.at(14.)).tooltip(move|w,cx|Tooltip::new(if locate{"定位到终端中的本次执行"}else{"原位置已清除、重排或不在滚动缓冲中"}).build(w,cx)))))
                        .when(s.expanded==Some(id),|d|d.children(s.output.clone()))
                }).collect::<Vec<_>>())).track_scroll(&self.scroll).w_full().max_h(px(460.)).min_h_0()))
            .child(dialogs::actions(vec![dialogs::button("close-command-records","关闭",Tone::Plain,true).on_click(cx.listener(|s,_,w,cx|s.dismiss(w,cx)))]))
    }
}
