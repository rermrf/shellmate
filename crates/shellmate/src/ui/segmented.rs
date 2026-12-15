//! Explicit presentation variants, independent of control identity.
use super::*;
use gpui::{Div, IntoElement, RenderOnce};
pub struct SegmentItem {
    pub label: SharedString,
    pub active: bool,
    pub enabled: bool,
    pub tooltip: Option<SharedString>,
    pub badge: Option<SharedString>,
    pub badge_colors: Option<(Hsla, Hsla)>,
}

impl SegmentItem {
    pub fn new(label: impl Into<SharedString>, active: bool) -> Self {
        Self {
            label: label.into(),
            active,
            enabled: true,
            tooltip: None,
            badge: None,
            badge_colors: None,
        }
    }

    pub fn disabled(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.enabled = false;
        self.tooltip = Some(tooltip.into());
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Segments {
    Standard,
    Compact,
    Equal,
    Form,
    Panels,
    Playback,
    Monitor,
}

pub fn segmented(
    id: impl Into<ElementId>,
    items: Vec<SegmentItem>,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    Segments::Standard.render(id, items, on_pick, cx)
}
impl Segments {
    pub fn render(
        self,
        id: impl Into<ElementId>,
        items: Vec<SegmentItem>,
        on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Stateful<Div> {
        let p = cx.palette().clone();
        let on_pick = std::rc::Rc::new(on_pick);
        let windows = crate::theme::windows_chrome();
        let (height, inset, radius, font) = match self {
            Self::Standard => (28., 14., 8., 13.),
            Self::Compact => (28., 12., 8., 12.5),
            Self::Equal => (28., 12., 8., 12.5),
            Self::Form => (32., 14., 9., 13.),
            Self::Panels => (30., 14., 9., 13.),
            Self::Monitor => (32., 12., 9., 13.),
            Self::Playback => (26., 9., 7., 12.),
        };
        let equal = matches!(self, Self::Equal | Self::Form);
        let pad = if self == Self::Playback { 2. } else { 3. };
        div()
            .id(id.into())
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(pad))
            .rounded(px(radius + pad))
            .bg(p.card3)
            .children(items.into_iter().enumerate().map(|(i, item)| {
                let on_pick = on_pick.clone();
                let (bg, fg) = item.badge_colors.unwrap_or((p.card3, p.tx2));
                let button = div()
                    .id(i)
                    .relative()
                    .flex()
                    .flex_auto()
                    .when(equal, |d| d.flex_1().min_w_0())
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .h(px(height))
                    .px(px(if windows && inset >= 12. {
                        inset - 2.
                    } else {
                        inset
                    }))
                    .when(item.badge.is_some(), |d| d.pr(px(8.)))
                    .rounded(px(radius))
                    .text_size(px(font))
                    .line_height(px(if windows { 18. } else { 16. }))
                    .whitespace_nowrap()
                    .font_weight(if item.active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if item.active { p.tx } else { p.tx2 })
                    .child(Selection {
                        active: item.active,
                        radius,
                    })
                    .child(div().relative().child(item.label))
                    .children(
                        item.badge
                            .map(|b| super::badge(div().relative(), bg, fg).child(b)),
                    );
                button
                    .when(item.enabled, |d| {
                        d.cursor_pointer()
                            .when(!item.active, |d| {
                                d.hover(|d| d.text_color(p.tx).bg(p.card.opacity(0.5)))
                            })
                            .on_click(move |_, w, cx| on_pick(i, w, cx))
                    })
                    .when(!item.enabled, |d| d.opacity(0.45).cursor_not_allowed())
                    .when_some(item.tooltip, |d, tip| {
                        d.tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    })
            }))
    }
}

// Only fade the backing layer. Labels, badges and hit targets stay in place.
#[derive(IntoElement)]
struct Selection {
    active: bool,
    radius: f32,
}
impl RenderOnce for Selection {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let target = if self.active { 1.0_f32 } else { 0. };
        let alpha = if crate::motion::enabled(cx) {
            f32::from(gpui::base::spring(
                "segment-fill",
                px(target),
                gpui::base::Spring::new(std::time::Duration::from_millis(150)),
                window,
                cx,
            ))
            .clamp(0., 1.)
        } else {
            target
        };
        let p = cx.palette();
        div()
            .absolute()
            .inset_0()
            .rounded(px(self.radius))
            .when(alpha > 0., |d| {
                d.bg(p.card).shadow(item_shadow(p)).opacity(alpha)
            })
    }
}
