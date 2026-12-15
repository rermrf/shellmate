//! Overlay only. Changing ownership must not resize the PTY or send a mouse event.
use super::*;
use gpui::component::tooltip::Tooltip;
use std::sync::Arc;

impl TerminalView {
    pub(super) fn control_badge(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let terminal = self.terminal.read(cx);
        if !terminal.agent_connected() || terminal.is_replay() {
            return None;
        }
        let owner = terminal.interaction_owner();
        let manual = terminal.manual_control();
        let text = if manual {
            "已接管".to_owned()
        } else if let Some(agent) = owner {
            format!("AI 操作中 · {}", agent.label)
        } else if terminal.agent_command_running() {
            "AI 命令运行中".to_owned()
        } else {
            return None;
        };
        let theme = cx.theme();
        let accent = theme.primary;
        let mut badge = div()
            .id("terminal-control")
            .absolute()
            .right(px(12.))
            .top(px(if self.search.is_some() { 52. } else { 8. }))
            .occlude()
            .max_w(gpui::relative(0.9))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .pl(px(10.))
            .pr(px(5.))
            .rounded(px(11.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_sm()
            .text_size(px(11.5))
            .text_color(theme.foreground)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().flex_none().size(px(6.)).rounded_full().bg(accent))
            .child(
                div()
                    .id("terminal-owner")
                    .min_w_0()
                    .max_w(px(185.))
                    .truncate()
                    .child(text.clone())
                    .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx)),
            );
        if owner.is_some() || manual {
            let id = owner.map(|o| o.id.clone());
            let lease = terminal.agent_liveness();
            badge = badge.child(
                div()
                    .id("terminal-takeover")
                    .flex_none()
                    .cursor_pointer()
                    .text_color(accent)
                    .rounded(px(8.))
                    .px(px(7.))
                    .py(px(3.))
                    .bg(accent.opacity(0.09))
                    .hover(|s| s.bg(accent.opacity(0.16)))
                    .child(if manual {
                        "允许 AI 输入"
                    } else {
                        "我来接管"
                    })
                    .tooltip(move |w, cx| {
                        Tooltip::new(if manual {
                            "允许 AI 重新读屏后按权限操作"
                        } else {
                            "仅接管此终端输入，程序继续运行"
                        })
                        .build(w, cx)
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.terminal.update(cx, |t, cx| {
                            if Arc::ptr_eq(&lease, &t.agent_liveness()) {
                                t.change_control(id.as_deref(), cx);
                            }
                        });
                        if s.search.is_none() {
                            s.focus_handle.focus(w, cx);
                        }
                        cx.stop_propagation();
                    })),
            );
        }
        Some(badge.into_any_element())
    }
}
