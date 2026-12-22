//! fastframe's look with corners of 6 points at most.
//!
//! `Rounded::Medium` is no way out of its pill buttons: it is the default, and the look
//! draws a pill precisely when the corners asked for equal `shape.radius`. So the styles
//! that ignore the radius are replaced, which also reaches the buttons fastframe draws
//! itself (dialog footers and close buttons).

use egui::{Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Ui};
use fastframe_ui::metrics::Corner;
use fastframe_ui::{ButtonConfiguration, ButtonStyle, ControlSizes, Look, MenuItemConfiguration, MenuStyle, Size, TagConfiguration, TagStyle, Tint, Tokens, button_styles, fastframe_styles, menu_styles, picker_styles, tag_styles, tokens};

const RADIUS: f32 = 6.0;

pub fn look() -> Look {
    Look::fastframe()
        .with_shape(|shape| {
            shape.radius = RADIUS;
            shape.radius_lg = RADIUS;
            // The metrics the look fixes in points: rows at 8, tooltips at 8, dialogs at 16.
            let metrics = &mut shape.metrics;
            for corner in [&mut metrics.list_row.radius, &mut metrics.tree_row.radius, &mut metrics.sidebar_row.radius, &mut metrics.tooltip.radius, &mut metrics.dialog.radius] {
                *corner = Corner::Radius(1.0);
            }
        })
        .replace(button_styles::Standard, Button(fastframe_styles::Button::Standard))
        .replace(button_styles::Outline, Button(fastframe_styles::Button::Outline))
        .replace(button_styles::Ghost, Button(fastframe_styles::Button::Ghost))
        .replace(tag_styles::Filled, Tag { outline: false })
        .replace(tag_styles::Outline, Tag { outline: true })
        .replace(menu_styles::Standard, Menu)
        // fastframe's track is fixed at 8; the library's own style follows the look's radius.
        .replace(picker_styles::Segmented, picker_styles::Segmented)
}

/// fastframe's buttons with the corners the button asks for instead of a pill.
struct Button(fastframe_styles::Button);

impl ButtonStyle for Button {
    fn paint(&self, ui: &Ui, button: &ButtonConfiguration<'_>) {
        let theme = button.tokens();
        let radius = button.corner_radius;
        if button.paint_colors(ui, theme, radius) {
            return;
        }
        let state = button.state;
        let live = state.enabled && !button.loading;
        let held = state.selected || (live && state.pressed);
        let hovered = live && state.hovered;
        let tint = button.tint.filter(|tint| *tint != Tint::Secondary).map(|tint| tint.fill(theme));
        let edge = theme.foreground.gamma_multiply(if theme.dark { 0.12 } else { 0.14 });

        let (fill, border, ink) = match (self.0, tint) {
            (fastframe_styles::Button::Standard, Some(fill)) => {
                let background = if held {
                    fill.active
                } else if hovered {
                    fill.hover
                } else {
                    fill.background
                };
                (background, None, fill.foreground)
            }
            (fastframe_styles::Button::Standard, None) => {
                let background = match (held, hovered, theme.dark) {
                    (true, _, _) => theme.secondary.active,
                    (_, true, true) => theme.secondary.hover,
                    (_, true, false) | (_, false, true) => theme.secondary.background,
                    (_, false, false) => theme.popover,
                };
                (background, Some(edge), theme.foreground)
            }
            (style, tint) => {
                let ink = tint.map_or(theme.foreground, |fill| fill.background);
                let wash = if held {
                    ink.gamma_multiply(0.12)
                } else if hovered {
                    ink.gamma_multiply(0.06)
                } else {
                    Color32::TRANSPARENT
                };
                let border = (style == fastframe_styles::Button::Outline).then(|| if tint.is_some() { ink.gamma_multiply(0.55) } else { theme.input });
                (wash, border, ink)
            }
        };

        let fade = match (state.enabled, button.loading) {
            (false, _) => 0.45,
            (true, true) => 0.7,
            (true, false) => 1.0,
        };
        // Raised while it can be pressed and stands alone, sunk while held.
        let corners = CornerRadius::from(radius);
        if self.0 == fastframe_styles::Button::Standard && live && !held && button.corners(radius) == corners {
            button.painter().add(theme.shadows().raised.as_shape(button.rect, corners));
        }
        button.paint_frame(radius, fill.gamma_multiply(fade), border.map(|color| color.gamma_multiply(fade)));
        button.paint_focus_ring(theme, radius);
        button.paint_content(ui, ink.gamma_multiply(fade), false);
    }

    fn padding(&self, controls: &ControlSizes, size: Size, compact: bool) -> f32 {
        self.0.padding(controls, size, compact)
    }

    fn font(&self, ctx: &Context, theme: &Tokens, size: Size, tint: Option<Tint>) -> FontId {
        self.0.font(ctx, theme, size, tint)
    }

    fn cursor(&self) -> Option<CursorIcon> {
        self.0.cursor()
    }

    fn seamless_split(&self) -> bool {
        self.0.seamless_split()
    }

    fn split_divider(&self, theme: &Tokens, button: &ButtonConfiguration<'_>) -> Option<Color32> {
        self.0.split_divider(theme, button)
    }
}

/// fastframe's tags with the corners the tag asks for instead of a pill.
struct Tag {
    outline: bool,
}

impl TagStyle for Tag {
    fn paint(&self, ui: &Ui, tag: &TagConfiguration<'_>) {
        let outline = tag.outline(self.outline);
        let colors = tag.colors(&tokens(ui.ctx()), outline);
        tag.paint_box(colors.fill, if outline { colors.border } else { Color32::TRANSPARENT });
        tag.paint_text(colors.foreground);
    }
}

/// fastframe's menus, whose surface is fixed at 8 points.
struct Menu;

impl MenuStyle for Menu {
    fn paint(&self, ui: &Ui, item: &MenuItemConfiguration<'_>) {
        fastframe_styles::Menu.paint(ui, item);
    }

    fn frame(&self, theme: &Tokens) -> Frame {
        fastframe_styles::Menu.frame(theme).corner_radius(RADIUS)
    }
}
