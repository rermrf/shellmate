use super::*;
use crate::dialogs::{self, DialogBody, Tone};
use gpui::{ClipboardItem, Task, uniform_list};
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
}
struct CommandRecords {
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
        w.focus(&self.view.focus_handle(cx),cx);
        true
    }
    fn cancel(&mut self, w: &mut Window, cx: &mut Context<Self>) {w.focus(&self.view.focus_handle(cx),cx);}
}
impl Render for CommandRecords {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        self.blocks = self.terminal.read(cx).command_blocks();
        let count = self.blocks.len();
        let empty = if self.terminal.read(cx).command_blocks_supported() {
            "当前连接还没有可展示的命令"
        } else {
            "此终端尚未上报命令标记。使用新版新建 zsh/bash 终端或重新连接 SSH 后可记录。"
        };
        dialogs::stack()
            .child(div().text_size(px(12.)).text_color(p.tx2).child("仅保留本次连接的最近 200 次执行；不会自动保存到磁盘。"))
            .when(count==0,|d|d.child(div().py(px(40.)).text_color(p.tx2).child(empty)))
            .when(count>0,|d|d.child(uniform_list("command-records-list",count,cx.processor(|s,range:std::ops::Range<usize>,_,cx|{
                let p=cx.palette().clone();range.map(|index|{
                    let block=&s.blocks[index];let id=block.id;
                    let color=match block.status{Status::Running=>p.acc,Status::Exited(0)=>p.ok,Status::Exited(_)=>p.err,_=>p.tx3};
                    let can_output=block.output.is_some();let locate=block.located;
                    let note=if block.interactive{"交互程序 · 不截取 TUI 画面"}else if block.truncated{if can_output{"输出截取 · 复制可见部分"}else{"输出已释放"}}else{""};
                    let output_tip=if block.interactive{"交互程序不提供输出快照"}else if block.status==Status::Running{"命令完成后可复制输出"}else if block.truncated{"复制已保留的输出片段"}else{"复制命令输出"};
                    let time=shellmate_term::archive::local_time(block.started_at,"%H:%M:%S");
                    let ended=block.ended_at.map(|t|format!("完成于 {}",shellmate_term::archive::local_time(t,"%H:%M:%S")));
                    div().id(("command-record",id as usize)).group("command-record").w_full().h(px(74.)).px(px(12.)).py(px(10.)).rounded(px(12.)).hover(|d|d.bg(p.card2)).flex().flex_col().gap(px(6.))
                        .child(div().flex().items_center().gap(px(8.))
                            .child(dot(color,6.))
                            .child(crate::ui::ellipsis(("command-text",id as usize),block.command.to_string()).flex_1().font_family(theme::MONO_FONT).text_size(px(13.)).text_color(p.tx))
                            .child(div().flex_none().text_size(px(11.)).text_color(color).child(status(block)))
                            .child(div().flex_none().text_size(px(11.)).text_color(p.tx2).child(format!("用时 {}",duration(block.elapsed)))))
                        .child(div().flex().items_center().gap(px(10.))
                            .child(div().id(("command-time",id as usize)).flex_none().text_size(px(11.)).text_color(p.tx3).child(time).when_some(ended,|d,time|d.tooltip(move|w,cx|Tooltip::new(time.clone()).build(w,cx))))
                            .child(crate::ui::ellipsis(("command-cwd",id as usize),block.cwd.as_deref().unwrap_or("目录未上报").to_string()).flex_1().text_size(px(11.)).text_color(p.tx2))
                            .child(div().text_size(px(10.)).text_color(p.tx3).child(note))
                            .child(div().flex_none().flex().gap(px(4.)).invisible().group_hover("command-record",|d|d.visible())
                                .child(div().id(("copy-command",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).hover(|d|d.bg(p.accs)).cursor_pointer().text_color(p.tx2)
                                    .child(if s.copied==Some((id,false)){AppIcon::Check.icon()}else{AppIcon::Copy.icon()}).tooltip(|w,cx|Tooltip::new("复制命令").build(w,cx)).on_click(cx.listener(move|s,_,_,cx|s.copy(id,false,cx))))
                                .child(div().id(("copy-command-output",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).text_color(p.tx2).when(!can_output,|d|d.opacity(0.35)).when(can_output,|d|d.cursor_pointer().hover(|d|d.bg(p.accs)).on_click(cx.listener(move|s,_,_,cx|s.copy(id,true,cx))))
                                    .child(if s.copied==Some((id,true)){AppIcon::Check.icon()}else{AppIcon::File.at(14.)}).tooltip(move|w,cx|Tooltip::new(output_tip).build(w,cx)))
                                .child(div().id(("locate-command",id as usize)).size(px(24.)).flex().items_center().justify_center().rounded(px(7.)).text_color(p.tx2).when(!locate,|d|d.opacity(0.35)).when(locate,|d|d.cursor_pointer().hover(|d|d.bg(p.accs)).on_click(cx.listener(move|s,_,w,cx|s.locate(id,w,cx))))
                                    .child(AppIcon::Search.at(14.)).tooltip(move|w,cx|Tooltip::new(if locate{"定位到终端中的本次执行"}else{"原位置已清除、重排或不在滚动缓冲中"}).build(w,cx)))))
                }).collect::<Vec<_>>()
            })).w_full().h(px((count as f32*74.).min(370.))).min_h_0()))
            .child(dialogs::actions(vec![dialogs::button("close-command-records","关闭",Tone::Plain,true).on_click(cx.listener(|s,_,w,cx|s.dismiss(w,cx)))]))
    }
}
