//! Shared button metrics and glyphs. Keep the native GPUI focus/activation
//! semantics of each control, including triggers with a popover attached.
use crate::theme::{ActivePalette, Palette};
use gpui::{
    assets::IconName as Glyph,
    component::{
        Icon,
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenu},
    },
    prelude::*,
    *,
};

#[derive(Clone, Copy)]
pub enum ButtonSize {
    Mini,
    Small,
    Normal,
    Large,
}
impl ButtonSize {
    pub fn apply<T: Styled>(self, control: T) -> T {
        let (height, radius, font) = match self {
            Self::Mini => (24., 7., 11.5),
            Self::Small => (28., 9., 12.),
            Self::Normal => (34., 11., 13.),
            Self::Large => (40., 13., 13.),
        };
        control
            .h(px(height))
            .rounded(px(radius))
            .text_size(px(font))
            .line_height(px(if crate::theme::windows_chrome() {
                font + 6.
            } else {
                font + 4.
            }))
            .font_weight(FontWeight::MEDIUM)
    }
}

#[derive(Clone, Copy)]
pub enum ActionTone {
    Primary,
    Plain,
    Light,
    Destructive,
}
impl ActionTone {
    pub fn colors(self, p: &Palette) -> (Hsla, Hsla) {
        match self {
            Self::Primary => (p.acc, white()),
            Self::Plain => (p.card2, p.tx),
            Self::Light => (p.accs, p.acc),
            Self::Destructive => (p.errs, p.err),
        }
    }
}

pub fn action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    size: ButtonSize,
    tone: ActionTone,
    enabled: bool,
    p: &Palette,
) -> Stateful<Div> {
    let (bg, fg) = tone.colors(p);
    let hover = match tone {
        ActionTone::Primary => p.acc.blend(white().opacity(0.10)),
        ActionTone::Plain => p.card3,
        ActionTone::Light => p.acc.opacity(0.17),
        ActionTone::Destructive => p.err.opacity(0.17),
    };
    size.apply(div().id(id.into()))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .whitespace_nowrap()
        .px(px(10.))
        .bg(bg)
        .text_color(fg)
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(hover))
                .active(|d| d.opacity(0.8))
        })
        .when(!enabled, |d| d.opacity(0.45).cursor_not_allowed())
        .child(label.into())
}

pub fn close_icon(size: f32) -> Icon {
    Icon::new(Glyph::Close).size(px(size))
}
pub fn check_icon() -> Icon {
    Icon::new(Glyph::Check).size(px(14.))
}
pub fn chevron() -> Icon {
    Icon::new(Glyph::ChevronDown).size(px(14.))
}
pub fn icon_button(id: impl Into<ElementId>, icon: Icon, tip: &'static str, size: f32) -> Button {
    Button::new(id)
        .ghost()
        .compact()
        .p_0()
        .w(px(size))
        .h(px(size))
        .rounded(px((size * 0.3).round()))
        .icon(icon)
        .accessibility_label(tip)
        .tooltip(tip)
}
pub fn more_button(id: impl Into<ElementId>) -> Button {
    icon_button(id, Icon::new(Glyph::Ellipsis).size(px(15.)), "更多", 26.)
}
pub fn close_button(id: impl Into<ElementId>, fill: Hsla, p: &Palette, cx: &App) -> Button {
    icon_button(id, close_icon(16.), "关闭", 30.).custom(
        gpui::component::button::ButtonCustomVariant::new(cx)
            .color(fill)
            .foreground(p.tx2)
            .hover(p.card3)
            .active(p.accs),
    )
}

/// Dropdown fields keep their outline while the menu (rather than its trigger) has focus.
#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    value: SharedString,
    fill: bool,
    build: Box<MenuBuilder>,
}
type MenuBuilder = dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu;
pub fn select(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    fill: bool,
    build: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> Select {
    Select {
        id: id.into(),
        value: value.into(),
        fill,
        build: Box::new(build),
    }
}
impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let expanded = window.use_keyed_state((self.id.clone(), "picker-open"), cx, |_, _| false);
        let open = *expanded.read(cx);
        let p = cx.palette().clone();
        let outline = if open {
            p.acc
        } else if crate::theme::windows_chrome() {
            p.line
        } else {
            transparent_black()
        };
        Button::new(self.id)
            .ghost()
            .h(px(38.))
            .px(px(11.))
            .rounded(px(11.))
            .border_1()
            .border_color(outline)
            .bg(if open { p.card3 } else { p.card2 })
            .text_color(p.tx)
            .text_size(px(13.))
            .font_weight(FontWeight::NORMAL)
            .when(self.fill, |b| b.w_full().justify_start())
            .accessibility_label(self.value.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .when(self.fill, |d| d.w_full())
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .when(self.fill, |d| d.flex_1())
                            .truncate()
                            .child(self.value),
                    )
                    .child(
                        chevron()
                            .flex_none()
                            .text_color(if open { p.acc } else { p.tx2 }),
                    ),
            )
            .dropdown_menu(move |menu, w, cx| (self.build)(super::menu::options(menu), w, cx))
            .on_open_change(move |open, w, cx| {
                expanded.update(cx, |flag, _| *flag = *open);
                w.refresh();
            })
    }
}
