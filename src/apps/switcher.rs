//! Unified GPUI App Switcher popup window (`WindowKind::PopUp`) so the `⊞`
//! dropdown looks 100% identical in both MyTube and NETFLIM (floating cleanly
//! above macOS `WKWebView` without falling back to a mismatched `NSMenu`).

use crate::apps::{AppId, REGISTERED_APPS, active_app, switch_app};
use crate::player::controller::player;
use crate::ui::{icon, pal};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Default)]
struct SwitcherPopupHandle(Option<AnyWindowHandle>);
impl Global for SwitcherPopupHandle {}

static LAST_CLOSED: parking_lot::Mutex<Option<std::time::Instant>> = parking_lot::Mutex::new(None);

pub fn close_popup(cx: &mut App) {
    if let Some(h) = cx
        .try_global::<SwitcherPopupHandle>()
        .and_then(|g| g.0)
    {
        cx.set_global(SwitcherPopupHandle(None));
        let _ = h.update(cx, |_, window, _| window.remove_window());
    }
}

/// Opens (or toggles closed) the unified GPUI App Switcher popup directly below
/// the `⊞` button at `anchor_in_window` coordinates.
pub fn toggle_popup(anchor_in_window: Point<Pixels>, parent: &Window, cx: &mut App) {
    if cx
        .try_global::<SwitcherPopupHandle>()
        .and_then(|g| g.0)
        .is_some()
    {
        close_popup(cx);
        return;
    }
    // Clicking the `⊞` button while the popup is open deactivates and closes it on
    // mouse-down just before `on_click` fires; don't immediately reopen it.
    if LAST_CLOSED
        .lock()
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(350))
    {
        return;
    }

    let parent_bounds = parent.window_bounds().get_bounds();
    let display_id = parent.display(cx).map(|d| d.id());
    let menu_w = px(240.);
    let menu_h = px(130.);
    let origin = {
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            #[link(name = "user32")]
            unsafe extern "system" {
                fn ClientToScreen(hwnd: isize, pt: *mut [i32; 2]) -> i32;
            }
            let scale = parent.scale_factor();
            let mut pt = [
                (10.0 * scale).round() as i32,
                (52.0 * scale).round() as i32,
            ];
            let resolved = HasWindowHandle::window_handle(parent)
                .ok()
                .and_then(|h| match h.as_raw() {
                    RawWindowHandle::Win32(w) => {
                        let ok = unsafe { ClientToScreen(w.hwnd.get(), &mut pt) } != 0;
                        ok.then(|| point(px(pt[0] as f32 / scale), px(pt[1] as f32 / scale)))
                    }
                    _ => None,
                });
            let _ = (anchor_in_window, parent_bounds);
            resolved.unwrap_or_else(|| point(parent_bounds.origin.x + px(10.), parent_bounds.origin.y + px(52.)))
        }
        #[cfg(not(windows))]
        {
            point(
                parent_bounds.origin.x + anchor_in_window.x - px(4.),
                parent_bounds.origin.y + anchor_in_window.y + px(8.),
            )
        }
    };
    let bounds = Bounds::new(origin, size(menu_w, menu_h));

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        is_resizable: false,
        is_minimizable: false,
        focus: true,
        ..Default::default()
    };

    if let Ok((handle, _)) = gpui_kit::open_window(opts, cx, |window, cx| {
        cx.new(|cx| {
            let sub = cx.observe_window_activation(window, |_, window, cx| {
                if !window.is_window_active() {
                    *LAST_CLOSED.lock() = Some(std::time::Instant::now());
                    cx.set_global(SwitcherPopupHandle(None));
                    window.remove_window();
                }
            });
            SwitcherPopupView { _sub: sub }
        })
    }) {
        cx.set_global(SwitcherPopupHandle(Some(handle)));
    }
}

struct SwitcherPopupView {
    _sub: Subscription,
}

impl Render for SwitcherPopupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = pal(cx);
        let cur = active_app(cx);

        let select = |target: AppId| {
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                cx.set_global(SwitcherPopupHandle(None));
                window.defer(cx, move |window, cx| {
                    window.remove_window();
                    #[cfg(target_os = "macos")]
                    if target != AppId::Netflim {
                        crate::apps::netflim::webview_macos::hide();
                    }
                    #[cfg(target_os = "windows")]
                    if target != AppId::Netflim {
                        crate::apps::netflim::webview_windows::hide();
                    }
                    if target != AppId::MyTube {
                        player(cx).update(cx, |pl, cx| pl.set_paused(true, cx));
                    }
                    switch_app(target, cx);
                });
            }
        };

        div()
            .id("unified-app-switcher-popup")
            .size_full()
            .child(
                div()
                    .size_full()
                    .py_2()
                    .when(cfg!(not(windows)), |d| d.rounded_xl())
                    .bg(p.surface2)
                    .border_1()
                    .border_color(p.border)
                    .shadow_xl()
                    .flex()
                    .flex_col()
                    .children(REGISTERED_APPS.iter().map(|app| {
                        let id = app.id;
                        let is_cur = id == cur;
                        div()
                            .id(SharedString::from(format!("uas-{}", id.as_str())))
                            .flex()
                            .items_center()
                            .gap_3p5()
                            .px_4()
                            .h_9()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(p.text)
                            .hover(move |s| s.bg(p.hover))
                            .child(match id {
                                AppId::MyTube => div()
                                    .w_6()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(crate::ui::logo(px(15.)))
                                    .into_any_element(),
                                AppId::Netflim => div()
                                    .w_6()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(crate::ui::netflim_logo(px(18.)))
                                    .into_any_element(),
                                AppId::Hub => icon("layout-grid")
                                    .size_5()
                                    .text_color(p.text)
                                    .into_any_element(),
                            })
                            .child(div().flex_1().child(app.name))
                            .when(is_cur, |d| {
                                d.child(icon("check").size_4().text_color(p.text2))
                            })
                            .on_click(select(id))
                    }))
                    .child(div().mx_2().my_1().h(px(1.)).bg(p.border))
                    .child(
                        div()
                            .id("uas-hub")
                            .flex()
                            .items_center()
                            .gap_3p5()
                            .px_4()
                            .h_9()
                            .cursor_pointer()
                            .text_sm()
                            .text_color(p.text)
                            .hover(move |s| s.bg(p.hover))
                            .child(
                                div()
                                    .w_6()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon("layout-grid").size_5().text_color(p.text)),
                            )
                            .child(div().flex_1().child("Màn hình chọn App (Hub)"))
                            .on_click(select(AppId::Hub)),
                    ),
            )
    }
}
