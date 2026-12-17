use crate::app::Forge;
use gpui::prelude::*;
use gpui::*;

// Surface tiers: canvas, elevated card, and inset well.
pub const BG: u32 = 0x0a0c0f;
pub const SIDE: u32 = 0x0d0f12;
pub const CARD: u32 = 0x13161a;
pub const WELL: u32 = 0x0c0e11;
pub const HOVER: u32 = 0x1c2026;

// Text colors.
pub const FG: u32 = 0xf0f2f4;
pub const SECOND: u32 = 0xa6afb8;
pub const SOFT: u32 = 0x9ba4ad;
pub const MUTED: u32 = 0x858f98;
pub const DIM: u32 = 0x747d86;

// Accent and semantic status colors.
pub const ACCENT: u32 = 0xff7a3d;
pub const GREEN: u32 = 0x82d49c;
pub const AMBER: u32 = 0xe3b05e;
pub const RED: u32 = 0xef8074;

// Translucent hairlines. Values are RRGGBBAA.
pub const BORDER_SUBTLE: u32 = 0xffffff0f;
pub const BORDER: u32 = 0xffffff14;
pub const BORDER_STRONG: u32 = 0xffffff1c;
pub const DIVIDER: u32 = 0xffffff0d;

pub fn col() -> Div {
    div().flex().flex_col()
}

pub fn row() -> Div {
    div().flex().items_center()
}

pub fn label(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.5))
        .text_color(rgb(color))
        .child(value.into())
}

pub fn mono_font() -> Font {
    font("Geist Mono")
}

pub fn mono(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    label(value, size, color).font_family("Geist Mono")
}

pub fn panel() -> Div {
    col()
        .w_full()
        .gap(px(12.))
        .p(px(16.))
        .bg(rgb(CARD))
        .rounded(px(10.))
        .border_1()
        .border_color(rgba(BORDER))
}

pub fn section_title(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    let title: SharedString = title.into();
    let detail: SharedString = detail.into();
    let has_detail = !detail.is_empty();
    col()
        .gap(px(2.))
        .child(label(title, 15.5, FG).font_family("BasaltSemibold"))
        .when(has_detail, |d| d.child(label(detail, 12.5, SOFT)))
}

pub fn icon(name: &'static str) -> Svg {
    svg()
        .path(name)
        .size(px(16.))
        .flex_none()
        .text_color(rgb(MUTED))
}

pub fn primary_button(title: &'static str) -> Div {
    row()
        .h(px(38.))
        .px(px(16.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(7.))
        .bg(rgb(ACCENT))
        .text_color(rgb(0x111111))
        .font_family("BasaltMedium")
        .text_size(px(13.5))
        .child(title)
        .hover(|d| d.bg(rgb(0xff8a52)))
}

pub fn secondary_button(title: &'static str) -> Div {
    row()
        .h(px(34.))
        .px(px(12.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(7.))
        .bg(rgb(0x181c21))
        .border_1()
        .border_color(rgba(BORDER_STRONG))
        .text_color(rgb(FG))
        .font_family("BasaltMedium")
        .text_size(px(12.5))
        .child(title)
        .hover(|d| d.bg(rgb(HOVER)))
}

pub fn danger_button(title: &'static str) -> Div {
    row()
        .h(px(38.))
        .px(px(16.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(7.))
        .bg(rgb(RED))
        .text_color(rgb(0x111111))
        .font_family("BasaltMedium")
        .text_size(px(13.5))
        .child(title)
}

pub fn disabled_button(title: &'static str) -> Div {
    row()
        .h(px(38.))
        .px(px(16.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(7.))
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .text_color(rgb(DIM))
        .font_family("BasaltMedium")
        .text_size(px(13.5))
        .child(title)
}

pub fn field_box(child: impl IntoElement) -> Div {
    row()
        .w_full()
        .min_h(px(36.))
        .px(px(10.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER))
        .child(child)
}

pub fn status_color(status: crate::install::CheckStatus) -> u32 {
    use crate::install::CheckStatus::*;
    match status {
        Ok => GREEN,
        Warn => AMBER,
        Missing => RED,
        Failed => RED,
    }
}

fn tint(color: u32, alpha: u32) -> Rgba {
    rgba((color << 8) | (alpha & 0xff))
}

pub fn status_badge(text: impl Into<SharedString>, color: u32) -> Div {
    row()
        .h(px(20.))
        .px(px(7.))
        .rounded(px(5.))
        .bg(tint(color, 0x1c))
        .border_1()
        .border_color(tint(color, 0x52))
        .child(
            label(text, 10.5, color)
                .font_family("BasaltMedium")
                .line_height(px(14.)),
        )
}

pub fn status_pill(text: impl Into<SharedString>, color: u32) -> Div {
    status_badge(text, color)
        .h(px(19.))
        .px(px(8.))
        .rounded(px(999.))
}

pub fn spec_badge(text: impl Into<SharedString>) -> Div {
    row()
        .h(px(22.))
        .px(px(7.))
        .rounded(px(5.))
        .bg(rgb(WELL))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .child(mono(text, 10.5, SOFT).line_height(px(14.)))
}

pub fn action(
    cx: &Context<Forge>,
    id: impl Into<ElementId>,
    d: Div,
    f: impl Fn(&mut Forge, &mut Window, &mut Context<Forge>) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    d.id(id)
        .cursor_pointer()
        .on_click(cx.listener(move |ui, _: &ClickEvent, window, cx| {
            f(ui, window, cx);
            cx.notify();
        }))
}

pub fn modal_layer(card: Div) -> Div {
    row()
        .absolute()
        .inset_0()
        .occlude()
        .justify_center()
        .bg(rgba(0x050608c4))
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(card)
}
