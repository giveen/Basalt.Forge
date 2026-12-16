use crate::app::Forge;
use gpui::prelude::*;
use gpui::*;

pub const BG: u32 = 0x0e1114;
pub const FG: u32 = 0xe9ecee;
pub const SECOND: u32 = 0x9aa4ad;
pub const MUTED: u32 = 0x7d8790;
pub const ACCENT: u32 = 0xff7a3d;
pub const LINE: u32 = 0x28313a;
pub const SIDE: u32 = 0x141517;
pub const CARD: u32 = 0x18191c;
pub const HOVER: u32 = 0x26272c;
pub const FIELD: u32 = 0x1e1f23;
pub const SOFT: u32 = 0x9c9fa6;
pub const GREEN: u32 = 0x7fbf8e;
pub const RED: u32 = 0xe0786c;
pub const AMBER: u32 = 0xd9a35a;
pub const DIM: u32 = 0x74777e;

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

pub fn mono(value: impl Into<SharedString>, size: f32, color: u32) -> Div {
    label(value, size, color).font_family("Geist Mono")
}

pub fn panel() -> Div {
    col()
        .w_full()
        .gap(px(14.))
        .p(px(18.))
        .bg(rgb(CARD))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(LINE))
}

pub fn section_title(title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    let title: SharedString = title.into();
    let detail: SharedString = detail.into();
    let has_detail = !detail.is_empty();
    col()
        .gap(px(2.))
        .child(label(title, 16., FG).font_family("BasaltSemibold"))
        .when(has_detail, |d| d.child(label(detail, 13., SOFT)))
}

pub fn icon(name: &'static str) -> Svg {
    svg()
        .path(name)
        .size(px(17.))
        .flex_none()
        .text_color(rgb(0x91959d))
}

pub fn primary_button(title: &'static str) -> Div {
    row()
        .h(px(40.))
        .px(px(18.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(8.))
        .bg(rgb(ACCENT))
        .text_color(rgb(0x111111))
        .font_family("BasaltMedium")
        .text_size(px(14.))
        .child(title)
        .hover(|d| d.bg(rgb(0xff8a52)))
}

pub fn secondary_button(title: &'static str) -> Div {
    row()
        .h(px(36.))
        .px(px(14.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(8.))
        .bg(rgb(0x202125))
        .border_1()
        .border_color(rgb(0x36373b))
        .text_color(rgb(FG))
        .font_family("BasaltMedium")
        .text_size(px(13.))
        .child(title)
        .hover(|d| d.bg(rgb(0x2a2b30)))
}

pub fn danger_button(title: &'static str) -> Div {
    row()
        .h(px(40.))
        .px(px(18.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(8.))
        .bg(rgb(RED))
        .text_color(rgb(0x111111))
        .font_family("BasaltMedium")
        .text_size(px(14.))
        .child(title)
}

pub fn disabled_button(title: &'static str) -> Div {
    row()
        .h(px(40.))
        .px(px(18.))
        .gap(px(8.))
        .justify_center()
        .rounded(px(8.))
        .bg(rgb(0x26272c))
        .text_color(rgb(DIM))
        .font_family("BasaltMedium")
        .text_size(px(14.))
        .child(title)
}

pub fn field_box(child: impl IntoElement) -> Div {
    row()
        .w_full()
        .min_h(px(38.))
        .px(px(12.))
        .py(px(6.))
        .rounded(px(8.))
        .bg(rgb(FIELD))
        .border_1()
        .border_color(rgb(0x2d3036))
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
        .bg(rgba(0x070708b8))
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(card)
}

pub fn status_pill(text: &'static str, color: u32) -> Div {
    row()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(999.))
        .bg(rgba(color))
        .text_color(rgb(0x111111))
        .text_size(px(11.5))
        .font_family("BasaltMedium")
        .child(text)
}
