//! Modular App Hub Launcher — shown on startup so the user picks which mini-app
//! to enter (MyTube, NETFLIM, or any future app registered in `REGISTERED_APPS`).

use crate::apps::{AppId, REGISTERED_APPS, remember_startup, set_remember_startup, switch_app};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub struct HubView;

impl HubView {
    pub fn new() -> Self {
        Self
    }
}

impl Render for HubView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_macos = cfg!(target_os = "macos");
        let show_traffic_lights = is_macos && !window.is_fullscreen();
        let remember = remember_startup(cx);

        let bg_top: Hsla = rgb(0x0c0a10).into();
        let bg_bot: Hsla = rgb(0x08080b).into();
        let card_top = hsla(0., 0., 1., 0.055);
        let card_bot = hsla(0., 0., 1., 0.02);
        let card_hover_bg = hsla(0., 0., 1., 0.08);
        let border = hsla(0., 0., 1., 0.09);
        let text_main = rgb(0xffffff);
        let text_muted = hsla(0., 0., 1., 0.58);

        div()
            .id("hub-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(linear_gradient(
                180.,
                linear_color_stop(bg_top, 0.),
                linear_color_stop(bg_bot, 1.),
            ))
            .text_color(text_main)
            // Subtle cinematic ambient glow at top center
            .child(
                div()
                    .absolute()
                    .top(px(-140.))
                    .left(relative(0.5))
                    .ml(px(-320.))
                    .w(px(640.))
                    .h(px(300.))
                    .rounded_full()
                    .bg(hsla(352. / 360., 0.9, 0.48, 0.09)),
            )
            // Draggable macOS/Windows top bar
            .child(
                div()
                    .id("hub-topbar")
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .h(rems(3.5))
                    .when(show_traffic_lights, |d| d.pl(px(80.)))
                    .when(!show_traffic_lights, |d| d.pl_4())
                    .when(is_macos, |d| d.pr_4())
                    .window_control_area(WindowControlArea::Drag)
                    .on_mouse_down(MouseButton::Left, |event, window, cx| {
                        if event.click_count == 2 {
                            crate::ui::app::toggle_maximize(window);
                            cx.stop_propagation();
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(crate::ui::logo(px(16.)))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla(0., 0., 1., 0.88))
                                    .child("NetTube"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded_md()
                                    .bg(hsla(0., 0., 1., 0.07))
                                    .border_1()
                                    .border_color(hsla(0., 0., 1., 0.09))
                                    .text_size(px(10.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(hsla(0., 0., 1., 0.5))
                                    .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                            ),
                    )
                    .child(div().flex_1())
                    .when(cfg!(windows), |d| {
                        d.child(crate::ui::app::window_controls_pub(
                            window.is_maximized(),
                            cx,
                        ))
                    }),
            )
            // Center App Picker Grid
            .child(
                div()
                    .relative()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .px_8()
                    .pb_10()
                    .gap_8()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .px_3()
                                    .py_1()
                                    .rounded_full()
                                    .bg(hsla(0., 0., 1., 0.05))
                                    .border_1()
                                    .border_color(hsla(0., 0., 1., 0.09))
                                    .child(div().size(px(6.)).rounded_full().bg(rgb(0xFF0033)))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(hsla(0., 0., 1., 0.72))
                                            .child("CHÀO MỪNG TRỞ LẠI"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(32.))
                                    .line_height(px(38.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_main)
                                    .child("Hôm nay bạn muốn xem gì?"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(text_muted)
                                    .child("Một ứng dụng native siêu nhẹ — tách biệt không gian, chuyển đổi tức thì."),
                            ),
                    )
                    // Dynamic grid of all REGISTERED_APPS
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap_5()
                            .max_w(px(760.))
                            .children(REGISTERED_APPS.iter().map(|app| {
                                let id = app.id;
                                let accent = rgb(app.accent_rgb);
                                let accent_hsla: Hsla = accent.into();
                                let is_mytube = id == AppId::MyTube;
                                div()
                                    .id(SharedString::from(format!("hub-app-{}", id.as_str())))
                                    .group("hub-card")
                                    .relative()
                                    .w(px(340.))
                                    .p_6()
                                    .rounded_2xl()
                                    .overflow_hidden()
                                    .bg(linear_gradient(
                                        155.,
                                        linear_color_stop(card_top, 0.),
                                        linear_color_stop(card_bot, 1.),
                                    ))
                                    .border_1()
                                    .border_color(border)
                                    .shadow_lg()
                                    .cursor_pointer()
                                    .hover(move |s| {
                                        s.bg(card_hover_bg)
                                            .border_color(accent_hsla.opacity(0.65))
                                    })
                                    .on_click(move |_, _, cx| {
                                        switch_app(id, cx);
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap_5()
                                    // Subtle top accent highlight bar that brightens on hover
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .right_0()
                                            .h(px(2.))
                                            .bg(accent_hsla.opacity(0.28))
                                            .group_hover("hub-card", move |s| s.bg(accent_hsla)),
                                    )
                                    // Top row: sleek dark-glass icon tile + CTA pill
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .w(px(54.))
                                                    .h(px(54.))
                                                    .rounded_xl()
                                                    .bg(accent_hsla.opacity(0.14))
                                                    .border_1()
                                                    .border_color(accent_hsla.opacity(0.32))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(if is_mytube {
                                                        crate::ui::logo(px(24.)).into_any_element()
                                                    } else {
                                                        crate::ui::netflim_logo(px(28.)).into_any_element()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .px_3p5()
                                                    .py_1p5()
                                                    .rounded_full()
                                                    .bg(hsla(0., 0., 1., 0.08))
                                                    .border_1()
                                                    .border_color(hsla(0., 0., 1., 0.1))
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(text_main)
                                                    .group_hover("hub-card", move |s| {
                                                        s.bg(accent_hsla).border_color(accent_hsla)
                                                    })
                                                    .child("Mở →"),
                                            ),
                                    )
                                    // Title & description
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .text_xl()
                                                    .font_weight(FontWeight::EXTRA_BOLD)
                                                    .text_color(if is_mytube { text_main } else { accent })
                                                    .child(app.name),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .line_height(px(18.))
                                                    .text_color(text_muted)
                                                    .child(app.tagline),
                                            ),
                                    )
                                    // Feature pill tags
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .children(app.tags.iter().map(|tag| {
                                                div()
                                                    .px_2p5()
                                                    .py_0p5()
                                                    .rounded_full()
                                                    .bg(hsla(0., 0., 1., 0.05))
                                                    .border_1()
                                                    .border_color(hsla(0., 0., 1., 0.08))
                                                    .text_size(px(11.))
                                                    .text_color(hsla(0., 0., 1., 0.72))
                                                    .child(*tag)
                                            })),
                                    )
                            })),
                    )
                    // Remember choice toggle
                    .child(
                        div()
                            .id("hub-remember")
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .px_4()
                            .py_2()
                            .rounded_full()
                            .bg(hsla(0., 0., 1., 0.035))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.07))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.07)))
                            .on_click(move |_, _, cx| {
                                set_remember_startup(!remember, cx);
                            })
                            .child(
                                div()
                                    .w(px(16.))
                                    .h(px(16.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(if remember { Hsla::from(rgb(0xFF0033)) } else { hsla(0., 0., 1., 0.32) })
                                    .bg(if remember { Hsla::from(rgb(0xFF0033)) } else { hsla(0., 0., 0., 0.) })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xffffff))
                                    .when(remember, |d| d.child("✓")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hsla(0., 0., 1., 0.68))
                                    .child("Ghi nhớ lựa chọn lần mở sau (vẫn có nút chuyển nhanh ⊞ ở thanh trên)"),
                            ),
                    ),
            )
    }
}
