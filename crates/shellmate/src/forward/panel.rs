//! The 端口转发 panel of one tab: the card on top, the form for a new rule, the rule cards. What it
//! says comes from [`super::model`]; what the user does with it goes to the workspace as
//! [`ForwardPanelEvent`]s (which saves rules, starts and stops them).

use crate::ui::Toggle as Switch;
use gpui::component::input::{InputEvent, InputState};
use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, Subscription, Window, div, px};
use shellmate_forward::{ForwardKind, ForwardRule, RuleId};

use super::model::{
    EMPTY_KINDS, EMPTY_TITLE, ForwardView, KINDS, RetryAction, RuleCard, RuleForm, Tone, kind_name, segment_label,
};
use crate::theme::{ActivePalette, CARD_RADIUS, MONO_FONT, Palette};
use crate::ui::{SegmentItem, Surface, card_shadow, dot, field_box, field_input, segmented};

/// What the panel asks of the workspace.
pub enum ForwardPanelEvent {
    /// A rule the form made: save it and start it.
    Save { previous: Option<ForwardRule>, rule: ForwardRule, persistent: bool },
    /// The toggle of a rule: switch it on or off (and save which).
    Toggle(RuleId, bool),
    Retry(RuleId),
    /// The reviewed rule, new port and storage scope must still match when applied.
    ChangePort(ForwardRule, u16, bool),
    Delete(RuleId),
}

impl EventEmitter<ForwardPanelEvent> for ForwardPanel {}

/// The new-rule form.
struct FormFields {
    kind: ForwardKind,
    name: Entity<InputState>,
    listen: Entity<InputState>,
    target: Entity<InputState>,
    /// 添加并启动 was pressed with something wrong: every problem is shown, not only those of fields that were typed in.
    submitted: bool,
    requested: Option<ForwardRule>,
    previous: Option<ForwardRule>,
    _subscriptions: Vec<Subscription>,
}

/// The panel.
pub struct ForwardPanel {
    width: f32,
    pub(crate) scroll: gpui::ScrollHandle,
    view: ForwardView,
    form: Option<FormFields>,
    focus: FocusHandle,
}

impl Focusable for ForwardPanel {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ForwardPanel {
    pub fn new(view: ForwardView, cx: &mut Context<Self>) -> Self {
        Self { width: 1144., scroll: gpui::ScrollHandle::new(), view, form: None, focus: cx.focus_handle() }
    }

    /// What the panel shows now.
    pub fn set_view(&mut self, view: ForwardView, cx: &mut Context<Self>) {
        if let Some(requested) = self.form.as_ref().and_then(|f| f.requested.as_ref())
            && view.rules.contains(requested)
        {
            self.form = None;
            cx.notify();
        }
        if self.view != view {
            self.view = view;
            cx.notify();
        }
    }

    /// Opens or closes the new-rule form (the button on the top card).
    pub fn toggle_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(values) = self.values(cx) else {
            self.scroll.set_offset(Default::default());
            return self.open_form(RuleForm::default(), window, cx);
        };
        let original = self.form.as_ref().and_then(|f| f.previous.as_ref());
        if values == original.map(|rule| RuleForm::from_rule(rule, false)).unwrap_or_default() {
            self.form = None;
        } else {
            let panel = cx.entity().downgrade();
            crate::dialogs::confirm::ConfirmDialog::open(
                "放弃填写？", "本次未保存的更改会丢失，已有规则不受影响。", "放弃填写", true,
                move |_, cx| panel.update(cx, |s, cx| {
                    if s.values(cx).as_ref() != Some(&values) { return Err("表单已变化，请重新确认".to_owned()); }
                    s.form = None;
                    cx.notify();
                    Ok(())
                }).map_err(|_| "面板已关闭")?, window, cx,
            );
        }
        cx.notify();
    }

    /// Opens the form with `values` typed in (the review hooks use this too).
    pub fn open_form(&mut self, values: RuleForm, window: &mut Window, cx: &mut Context<Self>) {
        let make = |text: &str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(text.to_string()))
        };
        let (name, listen, target) =
            (make(&values.name, window, cx), make(&values.listen, window, cx), make(&values.target, window, cx));
        let subscriptions = Self::watch_form([&name,&listen,&target],window,cx);
        let kind = values.kind;
        let first = name.clone();
        self.form = Some(FormFields { kind, name, listen, target, submitted: false, requested: None, previous: None, _subscriptions: subscriptions });
        self.set_placeholders(window, cx);
        first.update(cx, |input, cx| window.focus(&input.focus_handle(cx), cx));
        cx.notify();
    }

    fn watch_form(inputs: [&Entity<InputState>;3], window: &mut Window, cx: &mut Context<Self>) -> Vec<Subscription> {
        let mut subscriptions = Vec::new();
        for input in inputs {
            subscriptions.push(cx.subscribe_in(input, window, |this: &mut Self, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }
            }));
        }
        subscriptions
    }

    pub fn rebind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use shellmate_term::view::move_input;
        self.focus = cx.focus_handle();
        if let Some(form) = &mut self.form {
            form.name = move_input(&form.name, "", window, cx);
            form.listen = move_input(&form.listen, "", window, cx);
            form.target = move_input(&form.target, "", window, cx);
            form._subscriptions = Self::watch_form([&form.name,&form.listen,&form.target],window,cx);
            self.set_placeholders(window,cx);
        }
    }

    /// Debug review hook: 添加并启动 pressed with the form as it is.
    #[cfg(debug_assertions)]
    pub fn demo_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(window, cx);
    }

    /// What is typed in the form.
    fn values(&self, cx: &gpui::App) -> Option<RuleForm> {
        let form = self.form.as_ref()?;
        Some(RuleForm {
            kind: form.kind,
            name: form.name.read(cx).value().to_string(),
            listen: form.listen.read(cx).value().to_string(),
            target: form.target.read(cx).value().to_string(),
        })
    }

    fn set_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(values) = self.values(cx) else { return };
        let Some(form) = &self.form else { return };
        form.name.update(cx, |input, cx| input.set_placeholder("规则名称", window, cx));
        form.listen.update(cx, |input, cx| input.set_placeholder(values.listen_placeholder(), window, cx));
        form.target.update(cx, |input, cx| input.set_placeholder(values.target_placeholder(), window, cx));
    }

    fn pick_kind(&mut self, kind: ForwardKind, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            form.kind = kind;
        }
        self.set_placeholders(window, cx);
        cx.notify();
    }

    fn begin_edit(&mut self, id: &RuleId, duplicate: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(rule) = self.view.rules.iter().find(|r| &r.id == id).cloned() else { return };
        self.scroll.set_offset(Default::default());
        if self.form.is_some() { cx.notify(); return; }
        self.open_form(RuleForm::from_rule(&rule, duplicate), w, cx);
        let form = self.form.as_mut().unwrap();
        if duplicate {
            form.listen.update(cx, |i, cx| i.focus(w, cx));
        } else {
            form.previous = Some(rule);
        }
    }

    fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.form.as_ref().and_then(|f| f.previous.as_ref()).is_none_or(|r| r.enabled);
        self.save(enabled, w, cx);
    }

    fn save(&mut self, enabled: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(values) = self.values(cx) else { return };
        let previous = self.form.as_ref().and_then(|f| f.previous.clone());
        let id = previous.as_ref().map_or_else(RuleId::generate, |r| r.id.clone());
        let Some(mut rule) = values.check(&self.view.rules, id).rule else {
            self.form.as_mut().unwrap().submitted = true;
            cx.notify();
            return;
        };
        rule.enabled = enabled;
        if previous.as_ref() == Some(&rule) {
            self.form = None;
            cx.notify();
            return;
        }
        let persistent = self.view.persistent;
        let route = |r: &ForwardRule| format!("{} · {} → {}", r.name, r.listen,
            r.target.as_ref().map_or_else(|| "SOCKS5".into(), ToString::to_string));
        let proposed = route(&rule);
        let interrupts = previous.as_ref().is_some_and(|old| old.enabled && super::model::requires_restart(old, &rule));
        let commit = move |s: &mut Self, cx: &mut Context<Self>| {
            if s.values(cx).as_ref() != Some(&values) || persistent != s.view.persistent
                || previous.as_ref().is_some_and(|old| !s.view.rules.contains(old)) {
                return Err("规则已变化，请取消编辑后重新打开".to_owned());
            }
            s.form.as_mut().unwrap().requested = Some(rule.clone());
            cx.emit(ForwardPanelEvent::Save { previous: previous.clone(), rule: rule.clone(), persistent });
            Ok(())
        };
        if let Some(old) = self.form.as_ref().and_then(|f| f.previous.as_ref()).filter(|_| interrupts) {
            let panel = cx.weak_entity();
            let effect = if enabled { "原转发会停止，已有连接可能中断。随后将尝试启动更新后的规则。" }
                else { "原转发会停止，已有连接可能中断。下次连接时也不会自动启动。" };
            let scope = if persistent { "更改将保存到主机配置。" } else { "更改仅对当前连接有效。" };
            crate::dialogs::confirm::ConfirmDialog::open(
                "更新已启用的转发规则？", format!("原规则  {}\n新规则  {proposed}\n\n{effect}{scope}", route(old)),
                if enabled { "更新并启动" } else { "更新并停用" }, true,
                move |_, cx| panel.update(cx, &commit).map_err(|_| "面板已关闭")?, w, cx,
            );
        } else if let Err(error) = commit(self, cx) {
            use gpui::component::{WindowExt as _, notification::Notification};
            w.push_notification(Notification::error(error), cx);
        }
    }

    fn retry(&self, id: &RuleId, action: RetryAction, w: &mut Window, cx: &mut Context<Self>) {
        let RetryAction::OtherPort(port) = action else {
            cx.emit(ForwardPanelEvent::Retry(id.clone()));
            return;
        };
        let Some(rule) = self.view.rules.iter().find(|rule| &rule.id == id).cloned() else { return };
        let persistent = self.view.persistent;
        let panel = cx.entity().downgrade();
        crate::dialogs::confirm::ConfirmDialog::open(
            "更改监听端口？", super::model::port_change_text(&rule, port, persistent),
            if persistent { "保存并重试" } else { "更改并重试" }, false,
            move |_, cx| panel.update(cx, |s, cx| {
                let retry = s.view.cards.iter().find(|c| c.id == rule.id).and_then(|c| c.retry.as_ref());
                if s.view.persistent != persistent || !s.view.rules.contains(&rule) || retry.map(|r| r.action) != Some(action) {
                    return Err("规则状态已变化，请重新确认".to_owned());
                }
                cx.emit(ForwardPanelEvent::ChangePort(rule.clone(), port, persistent));
                Ok(())
            }).map_err(|_| "面板已关闭")?, w, cx,
        );
    }

    // ---- drawing -------------------------------------------------------------------------------

    fn render_top(&self, p: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let summary = &self.view.summary;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .min_h(px(72.))
            .px(px(18.))
            .py(px(16.))
            .bg(p.card)
            .rounded(CARD_RADIUS)
            .shadow(card_shadow(p))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        crate::ui::ellipsis("forward-summary", summary.title.clone())
                            .text_size(px(15.))
                            .line_height(px(21.))
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(
                        crate::ui::ellipsis("forward-subtitle", summary.subtitle.clone())
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(p.tx2),
                    )
                    .children(
                        summary
                            .notes
                            .iter()
                            .map(|note| div().mt(px(4.)).text_size(px(12.)).text_color(p.warn).child(note.clone())),
                    ),
            )
            .child(
                div()
                    .id("fwd-new")
                    .h(px(36.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .bg(p.acc)
                    .text_color(gpui::white())
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(|d| d.opacity(0.9))
                    .when(self.form.is_some(), |d| d.bg(p.card2).text_color(p.tx2))
                    .child(if self.form.as_ref().is_some_and(|f| f.previous.is_some()) { "取消编辑" } else if self.form.is_some() { "取消新建" } else { "新建规则" })
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_form(window, cx))),
            )
            .into_any_element()
    }

    fn render_form(&self, form: &FormFields, p: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let values = self.values(cx).unwrap_or_default();
        let id = form.previous.as_ref().map_or_else(|| RuleId::from_raw("form"), |r| r.id.clone());
        let check = values.check(&self.view.rules, id);
        let show =
            |text: &str, error: &Option<String>| error.clone().filter(|_| form.submitted || !text.trim().is_empty());
        let listen_error = show(&values.listen, &check.listen_error);
        let target_error =
            if values.kind == ForwardKind::Dynamic { None } else { show(&values.target, &check.target_error) };
        let segments =
            KINDS.iter().map(|kind| SegmentItem::new(segment_label(*kind), *kind == form.kind)).collect::<Vec<_>>();
        let on_pick = {
            let panel = cx.entity();
            move |ix: usize, window: &mut Window, cx: &mut gpui::App| {
                panel.update(cx, |this, cx| this.pick_kind(KINDS[ix], window, cx));
            }
        };
        let problem = |id: &'static str, text: String| div().id(id).text_size(px(12.)).text_color(p.err).child(text);
        let slot = |state, mono| div().flex_1().min_w_0().child(field_input(state, Surface::Card, mono));
        let target_slot = if values.kind == ForwardKind::Dynamic {
            field_box(div().flex_1().min_w_0(), Surface::Card, p, false)
                .flex()
                .items_center()
                .text_color(p.tx2)
                .child(RuleForm::DYNAMIC_TARGET)
        } else {
            slot(&form.target, true)
        };

        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(12.))
            .px(px(18.))
            .py(px(16.))
            .bg(p.card)
            .rounded(CARD_RADIUS)
            .shadow(card_shadow(p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(segmented("fwd-kind", segments, on_pick, cx).flex_none())
                    .child(slot(&form.name, false)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(slot(&form.listen, true))
                    .child(div().text_color(p.tx2).child("→"))
                    .child(target_slot),
            )
            .child(div().flex().items_center().gap(px(8.))
                .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(p.tx2)
                    .child(if !self.view.persistent { "临时连接 · 关闭后不保留" } else if form.previous.is_some() { "编辑规则 · 仅保存将停用转发" } else { "仅保存的规则不会自动启动" }))
                .child(div().id("fwd-save-only").flex_none().px(px(12.)).h(px(36.)).flex().items_center()
                    .rounded(px(11.)).bg(p.card2).text_color(p.tx).cursor_pointer().hover(|d| d.bg(p.card3))
                    .child(if self.view.persistent { "仅保存" } else { "暂不启动" })
                    .on_click(cx.listener(|s, _, w, cx| s.save(false, w, cx))))
                    .child(
                        div()
                            .id("fwd-add")
                            .h(px(36.))
                            .px(px(16.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .rounded(px(11.))
                            .bg(p.acc)
                            .text_color(gpui::white())
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|d| d.opacity(0.9))
                            .child(if form.previous.as_ref().is_some_and(|r| r.enabled) { "保存更改" }
                                else if form.previous.is_some() { "更新并启动" } else { "添加并启动" })
                            .on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx))),
                    ),
            )
            .children(listen_error.map(|text| problem("fwd-listen-error", text)))
            .children(target_error.map(|text| problem("fwd-target-error", text)))
            .children(
                check
                    .warnings
                    .iter()
                    .map(|line| div().text_size(px(12.)).text_color(p.warn).child(format!("⚠ {line}"))),
            )
            .into_any_element()
    }

    fn tone_color(p: &Palette, tone: Tone) -> Hsla {
        match tone {
            Tone::Ok => p.ok,
            Tone::Waiting => p.warn,
            Tone::Off => p.tx3,
            Tone::Failed => p.err,
        }
    }

    fn render_card(&self, ix: usize, card: &RuleCard, opacity: f32, p: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let stacked = crate::layout::Responsive::at(self.width).forward_stacked_stats;
        let (bg, fg) = match card.kind {
            ForwardKind::Local => (p.accs, p.acc),
            ForwardKind::Remote => (p.oks, p.ok),
            ForwardKind::Dynamic => (p.warns, p.warn),
        };
        let color = if card.tone == Tone::Off { p.tx2 } else { Self::tone_color(p, card.tone) };
        let toggle_id = card.id.clone();
        let delete_id = card.id.clone();
        let edit_id = card.id.clone();
        let copy_id = card.id.clone();
        let status = div().opacity(opacity)
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(stacked, |d| d.w_full())
            .when(!stacked, |d| d.w(px(260.)))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(dot(Self::tone_color(p, card.tone), 7.))
                    .child(crate::ui::ellipsis(("forward-status", ix), card.status.clone()).flex_1()),
            )
            .children(card.traffic.as_ref().map(|traffic| {
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(8.))
                    .text_size(px(12.))
                    .font_family(MONO_FONT)
                    .text_color(p.tx2)
                    .children(
                        traffic
                            .split(" · ")
                            .map(|piece| div().flex_none().whitespace_nowrap().child(piece.to_string())),
                    )
            }))
            .children(card.retry.clone().map(|retry| {
                let id = card.id.clone();
                let (bg, fg) = if card.tone == Tone::Failed { (p.errs, p.err) } else { (p.warns, p.warn) };
                div()
                    .id(("fwd-retry", ix))
                    .self_start()
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(8.))
                    .flex()
                    .items_center()
                    .bg(bg)
                    .text_color(fg)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .child(retry.label)
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.retry(&id, retry.action, w, cx)),
                    )
            }));
        let mut line = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .size(px(44.))
                    .flex_none()
                    .rounded(px(14.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(bg)
                    .text_color(fg)
                    .font_family(MONO_FONT)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(14.))
                    .line_height(px(19.))
                    .child(card.flag),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .child(
                                crate::ui::ellipsis(("forward-name", ix), card.name.clone())
                                    .flex_1()
                                    .text_size(px(14.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight::BOLD),
                            )
                            .child(div().flex_none().text_size(px(12.)).text_color(p.tx2).child(kind_name(card.kind))),
                    )
                    .child(
                        crate::ui::ellipsis(("forward-route", ix), card.route.clone())
                            .font_family(MONO_FONT)
                            .text_size(px(12.5))
                            .line_height(px(17.))
                            .text_color(p.tx2),
                    )
                    .children(
                        card.warnings
                            .iter()
                            .map(|line| div().text_size(px(11.5)).text_color(p.warn).child(format!("⚠ {line}"))),
                    ),
            );
        let mut bottom = None;
        if stacked {
            bottom = Some(status);
        } else {
            line = line.child(status);
        }
        line = line
            .child(div().flex_none().flex().flex_col().items_center().gap(px(4.))
                .child(Switch::new(("fwd-toggle", ix)).checked(card.enabled).color(p.acc).on_click(
                    cx.listener(move |_, on: &bool, _, cx| cx.emit(ForwardPanelEvent::Toggle(toggle_id.clone(), *on))),
                ))
                .child(div().text_size(px(11.)).text_color(p.tx2).child("随连接启用")))
            .when(self.form.is_none(), |d| d.child(div().flex().flex_none().items_center().gap(px(4.))
                .children([("fwd-edit", "编辑", edit_id, false), ("fwd-copy", "复制", copy_id, true)].into_iter().map(|(id, label, rule, duplicate)| {
                    div().id((id, ix)).h(px(28.)).px(px(6.)).rounded(px(8.)).flex().items_center()
                        .text_size(px(12.)).text_color(p.acc).cursor_pointer().hover(|d| d.bg(p.accs)).child(label)
                        .on_click(cx.listener(move |s, _, w, cx| s.begin_edit(&rule, duplicate, w, cx)))
                }))))
            .child(
                div()
                    .id(("fwd-delete", ix))
                    .h(px(28.)).px(px(6.)).flex_none().flex().items_center()
                    .rounded(px(9.)).text_color(p.tx2).text_size(px(12.))
                    .cursor_pointer().hover(|d| d.bg(p.errs).text_color(p.err))
                    .child("删除")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(ForwardPanelEvent::Delete(delete_id.clone())))),
            );
        div()
            .id(("fwd-rule", ix))
            .w_full()
            .min_w_0()
            .min_h(px(76.))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(18.))
            .py(px(16.))
            .bg(p.card)
            .rounded(CARD_RADIUS)
            .shadow(card_shadow(p))
            .child(line)
            .children(bottom)
            .into_any_element()
    }

    fn render_empty(&self, p: &Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(14.))
            .px(px(24.))
            .py(px(22.))
            .bg(p.card)
            .rounded(CARD_RADIUS)
            .shadow(card_shadow(p))
            .child(div().text_size(px(15.)).font_weight(FontWeight::BOLD).child(EMPTY_TITLE))
            .children(EMPTY_KINDS.iter().map(|(name, what)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(*name))
                    .child(div().text_size(px(12.5)).line_height(px(19.)).text_color(p.tx2).child(*what))
            }))
            .child(
                div().flex().child(
                    div()
                        .id("fwd-empty-new")
                        .h(px(36.))
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .rounded(px(12.))
                        .bg(p.acc)
                        .text_color(gpui::white())
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(|d| d.opacity(0.9))
                        .child("新建规则")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.form.is_none() {
                                this.toggle_form(window, cx);
                            }
                        })),
                ),
            )
            .into_any_element()
    }
}

impl Render for ForwardPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let viewport = crate::motion::Viewport::read("forward-width", self.width, window, cx);
        self.width = viewport.width;
        let opacity = if self.view.cards.is_empty() { 1. } else {
            viewport.clock.fade("forward-stats-layout", crate::layout::Responsive::at(self.width).forward_stacked_stats, window, cx)
        };
        let mut cards = Vec::new();
        for (ix, card) in self.view.cards.iter().enumerate() {
            cards.push(self.render_card(ix, card, opacity, &p, cx));
        }
        let form = self.form.as_ref().map(|form| self.render_form(form, &p, cx));
        let empty = self.view.cards.is_empty() && self.form.is_none();
        div()
            .id("forward-panel")
            .relative()
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.render_top(&p, cx))
            .child(crate::ui::scroll::page_scroll("forward-fades",
                div().id("forward-rules").flex_1().min_h_0().min_w_0()
                    .overflow_y_scroll().flex().flex_col().gap(px(10.)).pt(px(10.))
                    .children(form).children(cards)
                    .children(empty.then(|| self.render_empty(&p, cx))),
                &self.scroll, p.win, 0.))
            .child(viewport.observer(cx))
    }
}
