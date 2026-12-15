use crate::theme::ActivePalette;
use gpui::{prelude::*, *};

/// A single keyboard stop and accessible name for both the indicator and its label.
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    label: Option<SharedString>,
    accessible: Option<SharedString>,
    checked: bool,
    disabled: bool,
    change: Option<Box<Change>>,
    row: Option<AnyElement>,
}
type Change = dyn Fn(&bool, &mut Window, &mut App);
impl Checkbox {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: None,
            accessible: None,
            checked: false,
            disabled: false,
            change: None,
            row: None,
        }
    }
    pub fn label(mut self, text: impl Into<SharedString>) -> Self {
        self.label = Some(text.into());
        self
    }
    pub fn accessibility_label(mut self, text: impl Into<SharedString>) -> Self {
        self.accessible = Some(text.into());
        self
    }
    pub fn row(mut self, content: impl IntoElement) -> Self {
        self.row = Some(content.into_any_element());
        self
    }
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn on_click(mut self, change: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.change = Some(Box::new(change));
        self
    }
}
impl RenderOnce for Checkbox {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = w
            .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let p = cx.palette().clone();
        let indicator = div()
            .size(px(18.))
            .flex_none()
            .rounded(px(6.))
            .border_1()
            .border_color(if self.checked {
                p.acc
            } else {
                p.tx3.opacity(0.68)
            })
            .flex()
            .items_center()
            .justify_center()
            .when(self.checked, |d| {
                d.bg(p.acc).child(super::check_icon().text_color(white()))
            })
            .when(focus.is_focused(w) && !self.disabled, |d| {
                d.shadow(vec![BoxShadow {
                    color: p.acc.opacity(0.24),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(2.),
                    inset: false,
                }])
            });
        gpui::base::Checkbox::new(self.id)
            .checked(self.checked)
            .disabled(self.disabled)
            .track_focus(&focus)
            .tab_stop(!self.disabled)
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(p.tx)
            .text_size(px(13.))
            .line_height(px(18.))
            .min_h(px(22.))
            .when(self.row.is_some(), |d| {
                d.w_full()
                    .h(px(38.))
                    .px(px(8.))
                    .rounded(px(10.))
                    .when(!self.disabled, |d| d.hover(|d| d.bg(p.card2)))
            })
            .when(self.disabled, |d| d.opacity(0.45).cursor_not_allowed())
            .when_some(
                self.accessible.or_else(|| self.label.clone()),
                |d, label| d.accessibility_label(label),
            )
            .when_some(self.change, |d, change| {
                d.on_change(move |_, _, w, cx| {
                    w.prevent_default();
                    change(&!self.checked, w, cx)
                })
            })
            .child(indicator)
            .children(self.label.map(|t| div().min_w_0().child(t)))
            .children(self.row)
    }
}
