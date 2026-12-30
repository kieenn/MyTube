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

        let bg = rgb(0x0a0a0d);
        let card_bg = hsla(0., 0., 1., 0.045);
        let card_hover = hsla(0., 0., 1., 0.09);
        let border = hsla(0., 0., 1., 0.11);
        let text_main = rgb(0xffffff);
        let text_muted = hsla(0., 0., 1., 0.62);

        div()
            .id("hub-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_color(text_main)
            // Draggable macOS/desktop top bar
            .child(
                div()
                    .id("hub-topbar")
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
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(0., 0., 1., 0.48))
                            .child("NetTube"),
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
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(0., 0., 1., 0.45))
                                    .child("CHÀO MỪNG TRỞ LẠI"),
                            )
                            .child(
                                div()
                                    .text_3xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(text_main)
                                    .child("Hôm nay bạn muốn xem gì?"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(text_muted)
                                    .child("Một ứng dụng native duy nhất — giao diện tách biệt, chuyển đổi tức thì bất cứ lúc nào."),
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
                                let is_mytube = id == AppId::MyTube;
                                div()
                                    .id(SharedString::from(format!("hub-app-{}", id.as_str())))
                                    .w(px(330.))
                                    .p_6()
                                    .rounded_2xl()
                                    .bg(card_bg)
                                    .border_1()
                                    .border_color(border)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(card_hover).border_color(accent))
                                    .on_click(move |_, _, cx| {
                                        switch_app(id, cx);
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(if is_mytube {
                                                div()
                                                    .w(px(52.))
                                                    .h(px(52.))
                                                    .rounded_xl()
                                                    .bg(rgb(0xffffff))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(crate::ui::logo(px(30.)))
                                            } else {
                                                div()
                                                    .w(px(52.))
                                                    .h(px(52.))
                                                    .rounded_xl()
                                                    .bg(rgb(0x14080a))
                                                    .border_1()
                                                    .border_color(accent)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(crate::ui::netflim_logo(px(30.)))
                                            })
                                            .child(
                                                div()
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_full()
                                                    .bg(hsla(0., 0., 1., 0.08))
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(text_main)
                                                    .child("Mở →"),
                                            ),
                                    )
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
                                                    .text_color(text_muted)
                                                    .child(app.tagline),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .children(app.tags.iter().map(|tag| {
                                                div()
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded_md()
                                                    .bg(hsla(0., 0., 1., 0.06))
                                                    .border_1()
                                                    .border_color(hsla(0., 0., 1., 0.08))
                                                    .text_xs()
                                                    .text_color(hsla(0., 0., 1., 0.75))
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
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.06)))
                            .on_click(move |_, _, cx| {
                                set_remember_startup(!remember, cx);
                            })
                            .child(
                                div()
                                    .w(px(16.))
                                    .h(px(16.))
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(if remember { Hsla::from(rgb(0xE50914)) } else { hsla(0., 0., 1., 0.35) })
                                    .bg(if remember { Hsla::from(rgb(0xE50914)) } else { hsla(0., 0., 0., 0.) })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(rgb(0xffffff))
                                    .when(remember, |d| d.child("✓")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(text_muted)
                                    .child("Ghi nhớ lựa chọn lần mở sau (vẫn có nút chuyển nhanh ⊞ ở thanh trên)"),
                            ),
                    ),
            )
    }
}
