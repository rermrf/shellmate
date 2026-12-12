//! The transfer queue card at the bottom of the panel: one row per item of the connection's queue.
//! What each row says is decided in [`super::transfers`]; this only draws it.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, Hsla, Stateful, div, px, relative};
use shellmate_sftp::transfer::{Direction, TransferState, TransferView};

use super::panel::FilesPanel;
use super::transfers::{Tone, arrow, can_cancel, main_action, sizes_text, status_line, tone};
use crate::theme::{CARD_RADIUS, MONO_FONT, Palette};
use crate::ui::card_shadow;

/// The colour of a row's status text for a tone.
fn text_color(tone: Tone, p: &Palette) -> Hsla {
    match tone {
        Tone::Normal => p.tx2,
        Tone::Ok => p.ok,
        Tone::Warn => p.warn,
        Tone::Err => p.err,
        Tone::Faint => p.tx3,
    }
}

/// The colour of a row's bar for a tone.
fn bar_color(tone: Tone, p: &Palette) -> Hsla {
    match tone {
        Tone::Normal => p.acc,
        other => text_color(other, p),
    }
}

impl FilesPanel {
    /// A small button of the card.
    fn card_button(
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        width: Option<f32>,
        p: &Palette,
    ) -> Stateful<gpui::Div> {
        div()
            .id(id.into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(26.))
            .rounded(px(8.))
            .text_size(px(12.))
            .bg(p.card2)
            .text_color(p.tx)
            .cursor_pointer()
            .hover(|d| d.bg(p.card3))
            .map(|d| match width {
                Some(w) => d.w(px(w)),
                None => d.px(px(10.)),
            })
            .child(label)
    }

    fn render_transfer_row(&self, view: &TransferView, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let id = view.id;
        let size_text=sizes_text(view);
        let size_width=crate::layout::numeric_width([size_text.as_str()],7.2,150.);
        let progress_width=crate::layout::transfer_progress_width(self.width,size_width);
        let (tile_bg, tile_fg) = match view.direction {
            Direction::Upload => (p.accs, p.acc),
            Direction::Download => (p.oks, p.ok),
        };
        let tone = tone(view);
        let fraction = if view.state == TransferState::Done { 1.0 } else { view.fraction() };
        let action = main_action(view);
        let main = action.map(|action| {
            Self::card_button(("tq-main", id.0), action.label(), Some(56.), p)
                .on_click(cx.listener(move |this, _, _, cx| this.row_action(id, action, cx)))
        });
        let cancel = if matches!(view.state, TransferState::Failed(_) | TransferState::Cancelled) {
            Some(Self::card_button(("tq-dismiss", id.0), "移除", Some(52.), p).text_color(p.tx2)
                .on_click(cx.listener(move |this, _, _, _| {
                    if let Some(queue) = &this.queue { queue.dismiss(id); }
                })))
        } else if can_cancel(view) {
            Some(Self::card_button(("tq-cancel", id.0), "取消", Some(52.), p).text_color(p.tx2).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.cancel_item(id);
                    cx.notify();
                },
            )))
        } else { None };
        let mut status = status_line(view);
        if matches!(view.state, TransferState::Failed(_)) && view.files_done > 0 {
            status = format!("已传 {} 个文件 · {status}", view.files_done);
        }
        // Rows keep their height: with many items the list scrolls instead of squeezing them.
        div()
            .id(("tq-row", id.0))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .h(px(44.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(28.))
                    .rounded(px(9.))
                    .bg(tile_bg)
                    .text_color(tile_fg)
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .child(arrow(view)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        crate::ui::ellipsis(("transfer-name",id.0),view.name.clone())
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.tx),
                    )
                    .child(
                        crate::ui::ellipsis(("transfer-status", id.0), status).text_size(px(11.5)).text_color(text_color(tone, p)),
                    ),
            )
            .child(
                div()
                    .w(px(progress_width)).flex_none().min_w_0()
                    .h(px(6.))
                    .rounded(px(3.))
                    .bg(p.card3)
                    .overflow_hidden()
                    .child(div().h_full().w(relative(fraction as f32)).rounded(px(3.)).bg(bar_color(tone, p))),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(size_width)).whitespace_nowrap()
                    .text_right()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .font_family(MONO_FONT)
                    .text_color(p.tx2)
                    .child(size_text),
            )
            .child(div().flex().flex_none().w(px(56.)).children(main))
            .child(div().flex().flex_none().w(px(52.)).justify_end().children(cancel))
            .into_any_element()
    }

    /// The card: hidden while the connection's queue is empty.
    pub(super) fn render_queue(&self, height: f32, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.transfers.as_ref()?.read(cx);
        if list.is_empty() { return None; }
        let summary = list.summary();
        let done = list.done();
        let attention = list.items().iter().position(|view| {
            matches!(view.state, TransferState::AwaitingClash | TransferState::Failed(_))
        });
        let collapsed = self.queue_collapsed;
        let rows = if collapsed { vec![] } else { list.items().to_vec() };
        let toggle = Self::card_button("tq-toggle", if collapsed { "展开" } else { "收起" }, None, p)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.queue_collapsed = !this.queue_collapsed;
                if !this.queue_collapsed && let Some(index) = attention {
                    this.queue_scroll.scroll_to_item(index);
                }
                cx.notify();
            }));
        let header = div().min_w_0().flex().items_center().gap(px(10.))
            .child(div().flex_none().text_size(px(14.)).font_weight(FontWeight::BOLD).text_color(p.tx).child("传输队列"))
            .child(div().flex_1().min_w_0().child(crate::ui::ellipsis("tq-summary", summary)
                .text_size(px(12.)).text_color(if attention.is_some() { p.warn } else { p.tx2 })))
            .when(done > 0 && !collapsed, |d| d.child(
                Self::card_button("tq-clear", "清除已完成", None, p).text_color(p.tx2)
                    .on_click(cx.listener(|this, _, _, _| this.clear_completed())),
            ))
            .child(toggle);
        let mut card = div().w_full().min_w_0().flex().flex_col().flex_none()
            .rounded(CARD_RADIUS).bg(p.card).shadow(card_shadow(p))
            .py(px(if collapsed { 8. } else { 10. })).pr(px(14.)).pl(px(18.))
            .child(header);
        if !collapsed {
            let list = div().id("tq-list").flex().flex_col()
                .max_h(px(if height < 700. { 88. } else { 176. })).min_h_0()
                .overflow_y_scroll().track_scroll(&self.queue_scroll)
                .children(rows.iter().map(|view| self.render_transfer_row(view, p, cx)));
            card = card.child(div().relative().mt(px(6.)).min_h_0().child(list)
                .child(crate::ui::scroll::scroll_fades(self.queue_scroll.clone(), p.card)));
        }
        Some(card.into_any_element())
    }
}
