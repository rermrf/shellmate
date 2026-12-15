//! Tasks and queued follow-ups share one activity row and the transcript viewport.
use super::*;
use crate::ai::tasks::overview::Row;
use agent_ui::{ActionTone, pill_action};
use shellmate_ai::interaction::{Phase, Snapshot};

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    pending: usize,
    editing: usize,
    claimed: usize,
    withdrawn: usize,
    held: bool,
    can_process: bool,
}
impl Counts {
    fn new(snapshot: &Snapshot, withdrawn: usize) -> Self {
        let mut counts = Self {
            withdrawn,
            held: snapshot.held,
            ..Self::default()
        };
        for input in snapshot.inputs.iter().filter(|i| i.question_id.is_none()) {
            if input.claimed {
                counts.claimed += 1;
            } else if input.editing {
                counts.editing += 1;
            } else {
                counts.pending += 1;
            }
        }
        counts.can_process = counts.editing == 0
            && snapshot
                .inputs
                .iter()
                .find(|i| !i.claimed)
                .is_some_and(|i| i.question_id.is_none());
        counts
    }
    fn total(&self) -> usize {
        self.pending + self.claimed + self.editing + self.withdrawn
    }
    fn label(&self, short: bool) -> String {
        let pending = if self.held { "待恢复" } else { "排队" };
        let parts = [
            (self.editing, "编辑中"),
            (self.pending, pending),
            (self.claimed, "已接收"),
            (self.withdrawn, "已撤回"),
        ];
        if short && let Some((count, label)) = parts.into_iter().find(|(n, _)| *n > 0) {
            return format!("{label} {count}");
        }
        parts
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, label)| format!("{label} {n}"))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}
// Reserve room for the right-hand action and both counters before adding
// secondary labels. Windows drawers can be wider than the compact breakpoint
// without having enough usable space for both full labels.
fn short_labels(available: f32, tasks: bool, queued: bool, waiting: bool) -> bool {
    match (tasks, queued, waiting) {
        (true, true, true) => available < 390.,
        (true, true, false) => available < 335.,
        (_, _, true) => available < 255.,
        _ => false,
    }
}
impl Drawer {
    pub(super) fn activity(
        &mut self,
        rows: &[Row],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<Div>, Option<Stateful<Div>>) {
        if self.history {
            return (None, None);
        }
        let snapshot = self.state.control.snapshot();
        let counts = Counts::new(&snapshot, self.state.withdrawn.len());
        let queued = counts.total() > 0;
        if !queued {
            self.state.queue_expanded = false;
        }
        let queue_open = self.state.queue_expanded;
        let tasks_open = self.state.task_center.open;
        let tasks = !rows.is_empty() || tasks_open;
        let phase = self.state.control.phase();
        let waiting = self.can_stop_reply()
            && matches!(phase, Phase::Waiting(_))
            && !snapshot.held
            && !self.editing_queue();
        if !queued && !tasks && !waiting && self.state.message_target.is_none() {
            return (None, None);
        }
        let p = cx.palette().clone();
        let compact = self.layout.compact;
        let mut bar = div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .text_size(px(11.5))
            .text_color(p.tx2);
        if let Some(id) = &self.state.message_target {
            let title = self
                .state
                .subagents
                .get(id)
                .map(|v| v.description.as_str())
                .unwrap_or("子任务");
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        crate::ui::ellipsis("ai-child-message-target", format!("发送给：{title}"))
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        pill_action("clear-message-target", "取消", ActionTone::Quiet, cx)
                            .px(px(4.))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.state.message_target = None;
                                cx.notify();
                            })),
                    ),
            );
        }
        let available = self.layout.width - 2. * self.layout.inset;
        let space_tight = short_labels(available, tasks, queued, waiting);
        let mut row = div().flex().items_center().min_w_0().gap(px(3.)).h(px(26.));
        let return_label = if self
            .state
            .active_steps
            .iter()
            .any(|(_, s)| s.started.is_none())
        {
            "待审批"
        } else if self.state.control.has_questions(true) {
            "待回答"
        } else {
            "返回对话"
        };
        if tasks {
            let running = rows.iter().filter(|r| r.running()).count();
            let occupied = rows
                .iter()
                .any(|r| r.running() && r.info.occupies_terminal());
            let summary = if running == 0 {
                format!("全部任务 · {}", rows.len())
            } else if occupied {
                format!("{running} 项运行中 · 终端占用中")
            } else {
                format!("任务 · {running} 项运行中")
            };
            let label = if tasks_open {
                return_label.into()
            } else if space_tight && occupied && (!waiting || available >= 225.) {
                format!("任务 {running} · 占用中")
            } else if space_tight {
                format!("任务 {}", if running > 0 { running } else { rows.len() })
            } else {
                summary.clone()
            };
            let tip = if tasks_open {
                "返回对话".into()
            } else {
                format!("{summary}，点击查看任务")
            };
            row = row.child(
                div()
                    .id("task-strip-toggle")
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(3.))
                    .h(px(26.))
                    .px(px(2.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.card2))
                    .text_color(if tasks_open {
                        p.acc
                    } else if occupied {
                        p.warn
                    } else {
                        p.tx2
                    })
                    .when(!space_tight, |d| {
                        d.child(crate::icons::group_chevron(tasks_open))
                    })
                    .child(div().min_w_0().truncate().child(label))
                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if tasks_open {
                            s.state.close_activity();
                        } else {
                            s.open_tasks(running > 0, cx);
                        }
                        s.focus_composer(w, cx);
                        cx.notify();
                    })),
            );
        }
        if tasks && queued {
            row = row.child(div().flex_none().w(px(1.)).h(px(11.)).bg(p.line));
        }
        if queued {
            let full = counts.label(false);
            let label = if queue_open {
                return_label.to_string()
            } else {
                counts.label(space_tight || (compact && counts.total() > 9))
            };
            row = row.child(
                div()
                    .id("queue-expand")
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(3.))
                    .h(px(26.))
                    .px(px(2.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|d| d.bg(p.card2))
                    .text_color(if queue_open {
                        p.acc
                    } else if counts.held {
                        p.warn
                    } else {
                        p.tx2
                    })
                    .when(!space_tight, |d| {
                        d.child(crate::icons::group_chevron(queue_open))
                    })
                    .child(div().min_w_0().truncate().child(label))
                    .tooltip(move |w, cx| {
                        Tooltip::new(if queue_open {
                            "返回对话".into()
                        } else {
                            full.clone()
                        })
                        .build(w, cx)
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.state.close_activity();
                        if !queue_open {
                            s.chooser = false;
                            s.permission_menu = false;
                            s.state.context_popover.close();
                            s.dismiss_mentions();
                            s.popup.escape();
                            s.state.queue_expanded = true;
                        }
                        s.focus_composer(w, cx);
                        cx.notify();
                    })),
            );
        }
        row = row.child(div().flex_1());
        let process_in_sheet = available < 255. && waiting && tasks && queued;
        if self.editing_queue() {
            row = row.child(
                pill_action(
                    "input-cancel-edit",
                    if space_tight {
                        "取消"
                    } else {
                        "取消编辑"
                    },
                    ActionTone::Quiet,
                    cx,
                )
                .px(px(4.))
                .when(self.media_loading(), |d| d.opacity(0.5))
                .on_click(cx.listener(|s, _, w, cx| s.finish_queue_edit(w, cx))),
            );
        } else if counts.can_process && !process_in_sheet {
            row = row.child(self.queue_action(&phase, space_tight, cx));
        }
        if waiting {
            row = row.child(
                pill_action("input-detach", "不再等待", ActionTone::Quiet, cx)
                    .tooltip(|w, cx| Tooltip::new("任务继续运行，继续处理排队消息").build(w, cx))
                    .px(px(3.))
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(tasks) = &s.tasks
                            && matches!(tasks.control().phase(), Phase::Waiting(_))
                        {
                            tasks.promote_foreground();
                        }
                        cx.notify();
                    })),
            );
        }
        if queued || tasks || waiting {
            bar = bar.child(row);
        }
        let sheet = queue_open.then(|| {
            let mut header = div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(p.tx)
                        .child("消息队列"),
                );
            if counts.can_process && process_in_sheet {
                header = header.child(self.queue_action(&phase, false, cx));
            }
            div()
                .id("queue-sheet")
                .absolute()
                .inset_0()
                .occlude()
                .bg(p.card)
                .p(px(self.layout.inset))
                .flex()
                .flex_col()
                .gap(px(7.))
                .min_h_0()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(p.tx2)
                .child(header)
                .child(
                    div()
                        .flex_none()
                        .text_color(p.tx3)
                        .whitespace_normal()
                        .child(counts.label(false)),
                )
                .child(self.queue_entries(&snapshot, window, cx))
        });
        (Some(bar), sheet)
    }
    fn queue_action(&self, phase: &Phase, short: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let tip = match phase {
            Phase::Approval => "撤回本次审批并处理队列，不发送当前草稿",
            Phase::Executing => "处理队列，运行中的命令可能继续占用终端",
            _ => "只处理队列，不发送当前草稿",
        };
        pill_action(
            "input-now",
            if short { "处理" } else { "处理队列" },
            ActionTone::Quiet,
            cx,
        )
        .px(px(4.))
        .text_color(cx.palette().acc)
        .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
        .on_click(cx.listener(|s, _, w, cx| s.process_queue(w, cx)))
    }
    fn queue_entries(
        &self,
        snapshot: &Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = cx.palette().clone();
        let mut entries = div()
            .id("input-queue-scroll")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .flex()
            .flex_col()
            .gap(px(7.));
        for (input, withdrawn) in self
            .state
            .withdrawn
            .iter()
            .rev()
            .map(|i| (i, true))
            .chain(snapshot.inputs.iter().map(|i| (i, false)))
        {
            let id = input.id.clone();
            let edit = id.clone();
            let copy = input.text.clone();
            let (state_label, state_fg, state_bg) = if withdrawn {
                ("已撤回", p.tx2, p.card3)
            } else if input.claimed {
                ("已接收", p.acc, p.accs)
            } else if input.editing {
                ("编辑中", p.warn, p.warns)
            } else if snapshot.held {
                ("待恢复", p.warn, p.warns)
            } else {
                ("待处理", p.tx2, p.card3)
            };
            let text = div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .child(div().flex_none().child(agent_ui::status_badge(
                    state_label,
                    state_fg,
                    state_bg,
                    false,
                )))
                .child(
                    self.reference_message(
                        format!("{}:queued:{id}", self.state.id),
                        &input.text,
                        &input.context,
                        window,
                        cx,
                    )
                    .w_full()
                    .min_w_0()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(p.tx)
                    .whitespace_normal(),
                );
            let mut actions = agent_ui::step_actions().flex_wrap().gap(px(4.)).child(
                agent_ui::pill_action(
                    SharedString::from(format!("input-copy-{id}")),
                    "复制",
                    agent_ui::ActionTone::Quiet,
                    cx,
                )
                .px(px(6.))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                }),
            );
            if withdrawn {
                let available = self.can_restore_input(cx);
                actions = actions
                    .child(
                        agent_ui::pill_action(
                            SharedString::from(format!("input-restore-{id}")),
                            "恢复到草稿",
                            agent_ui::ActionTone::Quiet,
                            cx,
                        )
                        .px(px(4.))
                        .when(!available, |d| {
                            d.opacity(0.5).cursor_default().tooltip(|w, cx| {
                                Tooltip::new("请先清空输入框，已有草稿会保留").build(w, cx)
                            })
                        })
                        .when(available, |d| {
                            d.text_color(p.acc)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.can_restore_input(cx)
                                        && !s.input_composing(w, cx)
                                        && let Some(ix) =
                                            s.state.withdrawn.iter().position(|i| i.id == edit)
                                    {
                                        let input = s.state.withdrawn.remove(ix);
                                        s.restore_queue_input(input, w, cx);
                                    }
                                }))
                        }),
                    )
                    .child(
                        agent_ui::pill_action(
                            SharedString::from(format!("input-dismiss-{id}")),
                            "移除",
                            agent_ui::ActionTone::Quiet,
                            cx,
                        )
                        .px(px(4.))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.state.withdrawn.retain(|i| i.id != id);
                            cx.notify();
                        })),
                    );
            } else if !input.claimed && !input.editing {
                if !self.editing_queue()
                    && self.state.message_target.is_none()
                    && !self.media_loading()
                {
                    actions = actions.child(
                        agent_ui::pill_action(
                            SharedString::from(format!("input-edit-{id}")),
                            "编辑",
                            agent_ui::ActionTone::Quiet,
                            cx,
                        )
                        .px(px(6.))
                        .on_click(cx.listener(move |s, _, w, cx| s.begin_queue_edit(&edit, w, cx))),
                    );
                }
                actions = actions.child(
                    agent_ui::pill_action(
                        SharedString::from(format!("input-remove-{id}")),
                        "撤回",
                        agent_ui::ActionTone::Quiet,
                        cx,
                    )
                    .px(px(6.))
                    .on_click(cx.listener(move |s, _, w, cx| s.withdraw_input(&id, w, cx))),
                );
            }
            entries = entries.child(
                div()
                    .flex_none()
                    .min_w_0()
                    .p(px(9.))
                    .bg(p.card2)
                    .rounded(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(self.message_images(
                        &format!("queue-{}", input.id),
                        &input.attachments,
                        cx,
                    ))
                    .child(text)
                    .child(actions),
            );
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::{Counts, Snapshot, short_labels};
    use shellmate_ai::interaction::Control;

    #[test]
    fn queue_summary_separates_receipts_edits_withdrawals_and_paused_messages() {
        let control = Control::default();
        control.resume();
        for id in ["a", "b", "c"] {
            control.enqueue(id.into(), id.into(), Default::default());
        }
        control.claim_first().unwrap();
        let edit = control.begin_edit("b").unwrap();
        control.hold();
        let counts = Counts::new(&control.snapshot(), 2);
        assert_eq!(counts.total(), 5);
        assert!(!counts.can_process);
        assert_eq!(
            counts.label(false),
            "编辑中 1 · 待恢复 1 · 已接收 1 · 已撤回 2"
        );
        drop(edit);
        let mut snapshot = control.snapshot();
        assert!(Counts::new(&snapshot, 0).can_process);
        snapshot.inputs[1].question_id = Some("request".into());
        let counts = Counts::new(&snapshot, 0);
        assert!(!counts.can_process);
        assert_eq!(counts.label(false), "待恢复 1 · 已接收 1");
    }

    #[test]
    fn mixed_actions_use_the_inner_width_even_at_noncompact_breakpoints() {
        for available in [172., 250., 268., 302.] {
            assert!(short_labels(available, true, true, true));
            assert!(short_labels(available, true, true, false));
        }
        assert!(!short_labels(420., true, true, true));
        assert!(!short_labels(172., true, false, false));
    }

    #[test]
    fn withdrawn_messages_alone_never_offer_processing() {
        let counts = Counts::new(&Snapshot::default(), 3);
        assert_eq!(counts.label(true), "已撤回 3");
        assert!(!counts.can_process);
    }
}
