use crate::icons::AppIcon;
use crate::theme::{ActivePalette, MONO_FONT, Palette};
use gpui::component::{
    Sizable,
    input::{Escape, Input, InputState},
};
use gpui::{prelude::*, *};

#[derive(Clone, Copy)]
pub enum Surface {
    Card,
    Card2,
    Window,
}

impl Surface {
    fn fill(self, p: &Palette) -> Hsla {
        match self {
            Self::Card => p.card2,
            Self::Card2 | Self::Window => p.card,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldSize {
    Form,
    Search,
    Compact,
    Inline,
}

impl FieldSize {
    // Height, corner radius and horizontal inset in logical pixels.
    fn geometry(self) -> (f32, f32, f32) {
        match self {
            Self::Form => (38., 11., 12.),
            Self::Search => (38., 12., 12.),
            Self::Compact => (34., 11., 10.),
            Self::Inline => (28., 8., 8.),
        }
    }

    fn apply<S: Styled>(self, element: S, surface: Surface, p: &Palette, focused: bool) -> S {
        let (height, radius, inset) = self.geometry();
        let windows = crate::theme::windows_chrome();
        element
            .min_h(px(height))
            .max_h(px(height))
            .px(px(inset))
            .py_0()
            .rounded(px(radius))
            .border_1()
            .border_color(if focused {
                p.acc
            } else if windows {
                p.line
            } else {
                transparent_black()
            })
            .bg(surface.fill(p))
            .text_color(p.tx)
            .text_size(px(13.))
            .line_height(px(if windows { 20. } else { 18. }))
    }
}

pub fn field_box<S: Styled>(element: S, surface: Surface, p: &Palette, focused: bool) -> S {
    FieldSize::Form.apply(element, surface, p, focused)
}

#[derive(IntoElement)]
pub struct FieldInput {
    state: Entity<InputState>,
    input: Input,
    surface: Surface,
    mono: bool,
    size: FieldSize,
}

pub fn field_input(state: &Entity<InputState>, surface: Surface, mono: bool) -> FieldInput {
    FieldInput {
        state: state.clone(),
        input: Input::new(state),
        surface,
        mono,
        size: FieldSize::Form,
    }
}

impl FieldInput {
    pub fn inline(mut self) -> Self {
        self.size = FieldSize::Inline;
        self
    }

    pub fn compact(mut self) -> Self {
        self.size = FieldSize::Compact;
        self
    }

    pub fn mask_toggle(mut self) -> Self {
        self.input = self.input.mask_toggle();
        self
    }

    pub fn suffix(mut self, element: impl IntoElement) -> Self {
        self.input = self.input.suffix(element);
        self
    }
}

impl RenderOnce for FieldInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state.read(cx).presentation();
        let disabled = state.is_disabled();
        let focused = !disabled && state.focus_handle().is_focused(window);
        let input = self
            .input
            .large()
            .bordered(false)
            .focus_bordered(false)
            .disabled(disabled)
            .readonly(state.is_readonly());
        let mut field = self
            .size
            .apply(input, self.surface, cx.palette(), focused)
            .when(self.mono, |input| input.font_family(MONO_FONT));
        if disabled {
            field.style().background = None;
        }
        field
    }
}

/// Search controls own their chrome. The editor keeps selection, IME,
/// accessibility, clear button and change events from the existing input state.
#[derive(IntoElement)]
pub struct SearchInput {
    state: Entity<InputState>,
    surface: Surface,
    shortcut: Option<AnyElement>,
}

pub fn search_input(state: &Entity<InputState>, surface: Surface) -> SearchInput {
    SearchInput {
        state: state.clone(),
        surface,
        shortcut: None,
    }
}

impl SearchInput {
    pub fn primary(mut self, shortcut: impl IntoElement) -> Self {
        self.shortcut = Some(shortcut.into_any_element());
        self
    }
}

/// Leave an empty field's Escape to its owning dialog, popover or file panel.
/// The terminal picker also routes Escape in its parent capture handler.
pub(crate) fn clear_search(state: &Entity<InputState>, window: &mut Window, cx: &mut App) -> bool {
    if !state.focus_handle(cx).is_focused(window)
        || !state.read(cx).is_editable()
        || state.read(cx).value().is_empty()
    {
        return false;
    }
    state.update(cx, |input, cx| {
        if input.marked_text_range(window, cx).is_some() {
            return false;
        }
        input.clean(window, cx);
        true
    })
}

impl RenderOnce for SearchInput {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.palette();
        let presentation = self.state.read(cx).presentation();
        let disabled = presentation.is_disabled();
        let focus = presentation.focus_handle().clone();
        let focused = !disabled && focus.is_focused(window);
        let primary = self.shortcut.is_some();
        let size = if primary {
            FieldSize::Search
        } else {
            FieldSize::Compact
        };
        let editor = Input::new(&self.state)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .disabled(disabled)
            .readonly(presentation.is_readonly())
            .cleanable(true)
            .p_0()
            .h(px(22.))
            .text_size(px(13.))
            .line_height(px(if crate::theme::windows_chrome() {
                20.
            } else {
                18.
            }));
        let hover = self.surface.fill(p).blend(p.acc.opacity(0.035));
        let frame = div()
            .id(("search-frame", self.state.entity_id()))
            .w_full()
            .min_w_0()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .when(primary, |d| d.shadow(super::card_shadow(p)))
            .when(!disabled && !focused, |d| d.hover(|d| d.bg(hover)))
            .when(!disabled, |d| {
                d.cursor_text()
                    .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                        // The sidebar and file panel both have focusable parents.
                        // Keep them from reclaiming clicks on the icon or padding.
                        if !focus.is_focused(w) {
                            focus.focus(w, cx);
                        }
                        w.prevent_default();
                    })
            })
            .capture_action(move |_: &Escape, w, cx| {
                if clear_search(&self.state, w, cx) {
                    cx.stop_propagation();
                    w.prevent_default();
                } else {
                    cx.propagate();
                }
            })
            .child(
                AppIcon::Search
                    .at(if primary { 16. } else { 14. })
                    .flex_none()
                    .text_color(if focused { p.acc } else { p.tx3 }),
            )
            .child(div().flex_1().min_w_0().child(editor))
            .children(self.shortcut);
        size.apply(frame, self.surface, p, focused)
    }
}

#[cfg(test)]
mod tests {
    use super::{FieldSize, Palette, Surface};

    #[test]
    fn focus_only_changes_the_border_color_in_all_variants() {
        for palette in [Palette::light(), Palette::dark()] {
            for size in [
                FieldSize::Form,
                FieldSize::Search,
                FieldSize::Compact,
                FieldSize::Inline,
            ] {
                let render = |focused| size.apply(gpui::div(), Surface::Window, &palette, focused);
                use gpui::Styled;
                let mut idle = render(false);
                let mut active = render(true);
                assert_eq!(active.style().border_color, Some(palette.acc));
                assert_ne!(idle.style().border_color, active.style().border_color);
                assert_eq!(idle.style().size, active.style().size);
                assert_eq!(idle.style().min_size, active.style().min_size);
                assert_eq!(idle.style().max_size, active.style().max_size);
                assert_eq!(idle.style().padding, active.style().padding);
                assert_eq!(idle.style().corner_radii, active.style().corner_radii);
                assert_eq!(idle.style().border_widths, active.style().border_widths);
            }
        }
    }

    #[test]
    fn field_fill_contrasts_with_its_surface_in_both_themes() {
        for palette in [Palette::light(), Palette::dark()] {
            assert_eq!(Surface::Card.fill(&palette), palette.card2);
            assert_eq!(Surface::Card2.fill(&palette), palette.card);
            assert_eq!(Surface::Window.fill(&palette), palette.card);
        }
    }
}
