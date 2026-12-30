//! Pure Netflix-style native GPUI interface for NETFLIM (Nguồn C + libmpv).

use crate::apps::netflim::api::{
    self, FilmDetail, FilmSummary, WatchHistoryEntry,
};
use crate::apps::{AppId, REGISTERED_APPS, switch_app};
use crate::player::controller::player;
use crate::ui::app::UiState;
use crate::ui::{blocking, icon, spinner, toast};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Home,
    Series,
    Single,
    Anime,
    TvShows,
    MyList,
    Search,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Home => "Trang chủ",
            Tab::Series => "Phim bộ",
            Tab::Single => "Phim lẻ",
            Tab::Anime => "Hoạt hình",
            Tab::TvShows => "TV Shows",
            Tab::MyList => "Danh sách",
            Tab::Search => "Tìm kiếm",
        }
    }

    fn category_slug(self) -> Option<&'static str> {
        match self {
            Tab::Series => Some("phim-bo"),
            Tab::Single => Some("phim-le"),
            Tab::Anime => Some("hoat-hinh"),
            Tab::TvShows => Some("tv-shows"),
            _ => None,
        }
    }
}

struct PlayingState {
    detail: FilmDetail,
    server_idx: usize,
    episode_idx: usize,
}

pub struct NetflimView {
    tab: Tab,
    page: u32,
    loading: bool,
    error: Option<String>,
    films: Vec<FilmSummary>,
    search: Entity<InputState>,
    search_query: String,
    detail_loading: bool,
    detail: Option<FilmDetail>,
    detail_server_idx: usize,
    playing: Option<PlayingState>,
    switcher_open: bool,
    load_serial: u64,
    _subs: Vec<Subscription>,
}

impl NetflimView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut s = InputState::new(window, cx);
            s.set_placeholder("Tìm phim NETFLIM...", window, cx);
            s
        });
        let sub = cx.subscribe_in(&search, window, |this: &mut Self, state, ev: &InputEvent, _window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let q = state.read(cx).value().trim().to_string();
                if !q.is_empty() {
                    this.search_query = q;
                    this.tab = Tab::Search;
                    this.page = 1;
                    this.detail = None;
                    this.stop_playing(cx);
                    this.load_current_tab(cx);
                }
            }
        });
        let mut view = Self {
            tab: Tab::Home,
            page: 1,
            loading: false,
            error: None,
            films: Vec::new(),
            search,
            search_query: String::new(),
            detail_loading: false,
            detail: None,
            detail_server_idx: 0,
            playing: None,
            switcher_open: false,
            load_serial: 0,
            _subs: vec![sub],
        };
        view.load_current_tab(cx);
        view
    }

    pub fn is_playing(&self) -> bool {
        self.playing.is_some()
    }

    pub fn stop_playing(&mut self, cx: &mut Context<Self>) {
        if self.playing.take().is_some() {
            player(cx).update(cx, |p, cx| p.stop(cx));
            cx.notify();
        }
    }

    fn load_current_tab(&mut self, cx: &mut Context<Self>) {
        if self.tab == Tab::MyList {
            self.loading = false;
            self.error = None;
            self.films = api::my_list();
            cx.notify();
            return;
        }
        self.load_serial += 1;
        let serial = self.load_serial;
        let tab = self.tab;
        let page = self.page;
        let query = self.search_query.clone();
        self.loading = true;
        self.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || match tab {
                Tab::Home => api::fetch_latest(page),
                Tab::Search => api::search_films(&query, page),
                other => {
                    if let Some(slug) = other.category_slug() {
                        api::fetch_category(slug, page)
                    } else {
                        api::fetch_latest(page)
                    }
                }
            })
            .await;

            let _ = this.update(cx, |v, cx| {
                if v.load_serial != serial {
                    return;
                }
                v.loading = false;
                match res {
                    Ok(items) => {
                        v.films = items;
                        v.error = None;
                    }
                    Err(e) => {
                        v.error = Some(format!("Không tải được danh sách phim: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_film(&mut self, slug: String, auto_play: Option<(usize, usize)>, cx: &mut Context<Self>) {
        self.load_serial += 1;
        let serial = self.load_serial;
        self.detail_loading = true;
        self.detail = None;
        self.detail_server_idx = 0;
        self.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = blocking(move || api::fetch_detail(&slug)).await;
            let _ = this.update(cx, |v, cx| {
                if v.load_serial != serial {
                    return;
                }
                v.detail_loading = false;
                match res {
                    Ok(detail) => {
                        if let Some((srv_i, ep_i)) = auto_play {
                            v.start_episode(detail, srv_i, ep_i, cx);
                        } else {
                            v.detail = Some(detail);
                        }
                    }
                    Err(e) => {
                        toast(cx, format!("Không tải được thông tin phim: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_episode(
        &mut self,
        detail: FilmDetail,
        server_idx: usize,
        episode_idx: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(srv) = detail.servers.get(server_idx).or_else(|| detail.servers.first()) else {
            toast(cx, "Phim này chưa có nguồn phát");
            self.detail = Some(detail);
            cx.notify();
            return;
        };
        let actual_srv = detail
            .servers
            .get(server_idx)
            .map(|_| server_idx)
            .unwrap_or(0);
        let actual_ep = episode_idx.min(srv.items.len().saturating_sub(1));
        let Some(ep) = srv.items.get(actual_ep) else {
            toast(cx, "Không tìm thấy tập phim");
            self.detail = Some(detail);
            cx.notify();
            return;
        };

        if ep.m3u8.is_empty() {
            if !ep.embed.is_empty() {
                let _ = open::that(&ep.embed);
                toast(cx, "Phim này chỉ có link embed — đã mở trên trình duyệt");
            } else {
                toast(cx, "Không có luồng phát HLS cho tập này");
            }
            self.detail = Some(detail);
            cx.notify();
            return;
        }

        let clean_hls = api::proxied_hls_url(&ep.m3u8);
        let full_title = if srv.items.len() > 1 {
            format!("{} — Tập {}", detail.summary.title, ep.name)
        } else {
            detail.summary.title.clone()
        };
        let subtitle = format!("NETFLIM • {}", srv.server_name);
        let play_id = format!("netflim:{}:{}:{}", detail.summary.slug, actual_srv, ep.slug);
        let poster = detail.summary.poster_url.clone();

        let now_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        api::record_watch(WatchHistoryEntry {
            slug: detail.summary.slug.clone(),
            title: detail.summary.title.clone(),
            poster_url: detail.summary.poster_url.clone(),
            episode_name: ep.name.clone(),
            server_idx: actual_srv,
            episode_idx: actual_ep,
            updated_at: now_ts,
        });

        self.detail = None;
        self.playing = Some(PlayingState {
            detail,
            server_idx: actual_srv,
            episode_idx: actual_ep,
        });

        player(cx).update(cx, |p, cx| {
            p.play_direct_url(play_id, full_title, subtitle, poster, clean_hls, None, cx);
        });
        cx.notify();
    }

    fn render_navbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_macos = cfg!(target_os = "macos");
        let show_traffic_lights = is_macos && !window.is_fullscreen();
        let active_tab = self.tab;
        let crimson = rgb(0xE50914);
        let tabs = [
            Tab::Home,
            Tab::Series,
            Tab::Single,
            Tab::Anime,
            Tab::TvShows,
            Tab::MyList,
        ];

        div()
            .id("nf-topbar")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(rems(3.5))
            .when(show_traffic_lights, |d| d.pl(px(80.)))
            .when(!show_traffic_lights, |d| d.pl_3())
            .pr_4()
            .bg(rgb(0x0b0b0e))
            .border_b_1()
            .border_color(hsla(0., 0., 1., 0.08))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    // App Switcher button (⊞)
                    .child(
                        div()
                            .id("nf-switcher-btn")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size_8()
                            .rounded_lg()
                            .cursor_pointer()
                            .bg(if self.switcher_open {
                                hsla(0., 0., 1., 0.14)
                            } else {
                                hsla(0., 0., 0., 0.)
                            })
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.12)))
                            .text_color(rgb(0xffffff))
                            .child(icon("layout-grid").size_4().text_color(rgb(0xffffff)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switcher_open = !this.switcher_open;
                                cx.notify();
                            })),
                    )
                    // NETFLIM Wordmark
                    .child(
                        div()
                            .id("nf-brand")
                            .cursor_pointer()
                            .text_lg()
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(crimson)
                            .child("NETFLIM")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop_playing(cx);
                                this.detail = None;
                                this.tab = Tab::Home;
                                this.page = 1;
                                this.load_current_tab(cx);
                            })),
                    )
                    // Category Tabs
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .ml_2()
                            .children(tabs.into_iter().map(|t| {
                                let is_cur = active_tab == t && self.playing.is_none() && self.detail.is_none();
                                div()
                                    .id(SharedString::from(format!("nf-tab-{}", t.label())))
                                    .px_2p5()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(if is_cur { FontWeight::BOLD } else { FontWeight::MEDIUM })
                                    .text_color(if is_cur { Hsla::from(rgb(0xffffff)) } else { hsla(0., 0., 1., 0.62) })
                                    .hover(|s| s.text_color(rgb(0xffffff)).bg(hsla(0., 0., 1., 0.08)))
                                    .child(t.label())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.stop_playing(cx);
                                        this.detail = None;
                                        this.tab = t;
                                        this.page = 1;
                                        this.load_current_tab(cx);
                                    }))
                            })),
                    ),
            )
            // Drag area
            .child(
                div()
                    .id("nf-drag-gap")
                    .flex_1()
                    .h_full()
                    .min_w(px(16.))
                    .window_control_area(WindowControlArea::Drag),
            )
            // Right controls: Search + Quick switch to MyTube
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h_8()
                            .w(px(210.))
                            .px_3()
                            .rounded_full()
                            .bg(hsla(0., 0., 1., 0.08))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.14))
                            .gap_1p5()
                            .child(icon("search").size_3p5().text_color(hsla(0., 0., 1., 0.55)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.search).appearance(false).cleanable(true).text_xs()),
                            ),
                    )
                    .child(
                        div()
                            .id("nf-to-mytube")
                            .px_3()
                            .py_1()
                            .rounded_full()
                            .bg(hsla(0., 0., 1., 0.08))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.15))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(0xFF0033)).border_color(rgb(0xFF0033)))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .child("▶ MyTube")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop_playing(cx);
                                switch_app(AppId::MyTube, cx);
                            })),
                    ),
            )
    }

    fn render_switcher_dropdown(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.switcher_open {
            return None;
        }
        Some(
            deferred(
                div()
                    .id("nf-switcher-menu")
                    .absolute()
                    .top(px(54.))
                    .left(px(80.))
                    .w(px(220.))
                    .p_1p5()
                    .rounded_xl()
                    .bg(rgb(0x16161b))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.14))
                    .shadow_xl()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .px_2p5()
                            .py_1()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(0., 0., 1., 0.45))
                            .child("Chuyển ứng dụng"),
                    )
                    .children(REGISTERED_APPS.iter().map(|app| {
                        let id = app.id;
                        let is_cur = id == AppId::Netflim;
                        let accent = rgb(app.accent_rgb);
                        div()
                            .id(SharedString::from(format!("nf-sw-{}", id.as_str())))
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_2p5()
                            .py_2()
                            .rounded_lg()
                            .cursor_pointer()
                            .bg(if is_cur { hsla(0., 0., 1., 0.08) } else { hsla(0., 0., 0., 0.) })
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.12)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.switcher_open = false;
                                if id != AppId::Netflim {
                                    this.stop_playing(cx);
                                    switch_app(id, cx);
                                } else {
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(22.))
                                            .h(px(22.))
                                            .rounded_md()
                                            .bg(accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(app.short_mark),
                                    )
                                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(rgb(0xffffff)).child(app.name)),
                            )
                            .when(is_cur, |d| d.child(div().text_xs().text_color(accent).child("●")))
                    }))
                    .child(div().h(px(1.)).my_1().bg(hsla(0., 0., 1., 0.1)))
                    .child(
                        div()
                            .id("nf-sw-hub")
                            .px_2p5()
                            .py_1p5()
                            .rounded_lg()
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 0.75))
                            .child("⊞ Về màn hình chọn App")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switcher_open = false;
                                this.stop_playing(cx);
                                switch_app(AppId::Hub, cx);
                            })),
                    ),
            )
            .with_priority(4)
            .into_any_element(),
        )
    }

    fn render_playing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let fullscreen = cx.global::<UiState>().fullscreen;
        if fullscreen {
            return div()
                .size_full()
                .bg(black())
                .child(crate::ui::slot::player_slot(cx))
                .into_any_element();
        }

        let Some(play) = self.playing.as_ref() else {
            return div().into_any_element();
        };
        let detail = play.detail.clone();
        let srv_idx = play.server_idx;
        let ep_idx = play.episode_idx;
        let vp_w = f32::from(window.viewport_size().width);
        let player_w = (vp_w - 64.0).clamp(480.0, 1120.0);
        let player_h = (player_w * 9.0 / 16.0).min(540.0);

        let cur_srv = detail.servers.get(srv_idx);
        let ep_count = cur_srv.map(|s| s.items.len()).unwrap_or(0);
        let cur_ep_name = cur_srv
            .and_then(|s| s.items.get(ep_idx))
            .map(|e| e.name.clone())
            .unwrap_or_else(|| "Full".into());
        let has_next = ep_idx + 1 < ep_count;

        div()
            .id("nf-watch-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_8()
            .py_5()
            .flex()
            .flex_col()
            .gap_5()
            // Top bar inside watch view
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("nf-watch-back")
                            .px_3()
                            .py_1p5()
                            .rounded_full()
                            .bg(hsla(0., 0., 1., 0.08))
                            .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("← Quay lại NETFLIM")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let d = this.playing.as_ref().map(|p| p.detail.clone());
                                this.stop_playing(cx);
                                this.detail = d;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .rounded_full()
                                    .bg(hsla(0.4, 0.7, 0.45, 0.18))
                                    .text_xs()
                                    .text_color(rgb(0x4ade80))
                                    .child("libmpv • Đã lọc quảng cáo HLS"),
                            )
                            .when(has_next, |d| {
                                let d_next = detail.clone();
                                d.child(
                                    div()
                                        .id("nf-next-ep")
                                        .px_3()
                                        .py_1()
                                        .rounded_full()
                                        .bg(rgb(0xE50914))
                                        .hover(|s| s.bg(rgb(0xff1e2a)))
                                        .cursor_pointer()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffffff))
                                        .child("Tập tiếp theo →")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.start_episode(d_next.clone(), srv_idx, ep_idx + 1, cx);
                                        })),
                                )
                            }),
                    ),
            )
            // Native libmpv player slot
            .child(
                div()
                    .w(px(player_w))
                    .h(px(player_h))
                    .mx_auto()
                    .rounded_xl()
                    .overflow_hidden()
                    .bg(black())
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.1))
                    .child(crate::ui::slot::player_slot(cx)),
            )
            // Title + Servers + Episode list
            .child(
                div()
                    .max_w(px(player_w))
                    .w_full()
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child(if ep_count > 1 {
                                        format!("{} — Tập {}", detail.summary.title, cur_ep_name)
                                    } else {
                                        detail.summary.title.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hsla(0., 0., 1., 0.6))
                                    .child(format!(
                                        "{} • {} • {}",
                                        detail.summary.original_title,
                                        detail.summary.year,
                                        detail.summary.quality
                                    )),
                            ),
                    )
                    // Server pills
                    .child(
                        div()
                            .p_4()
                            .rounded_xl()
                            .bg(hsla(0., 0., 1., 0.04))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.09))
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(format!("Chọn tập ({ep_count} tập)")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .children(detail.servers.iter().enumerate().map(|(si, srv)| {
                                                let d_cl = detail.clone();
                                                let active = si == srv_idx;
                                                div()
                                                    .id(SharedString::from(format!("nf-srv-{si}")))
                                                    .px_3()
                                                    .py_1()
                                                    .rounded_full()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .bg(if active { Hsla::from(rgb(0xE50914)) } else { hsla(0., 0., 1., 0.08) })
                                                    .text_color(rgb(0xffffff))
                                                    .child(srv.server_name.clone())
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.start_episode(d_cl.clone(), si, ep_idx, cx);
                                                    }))
                                            })),
                                    ),
                            )
                            // Episode buttons
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .children(cur_srv.into_iter().flat_map(|s| s.items.iter().enumerate()).map(|(ei, ep)| {
                                        let d_cl = detail.clone();
                                        let active = ei == ep_idx;
                                        div()
                                            .id(SharedString::from(format!("nf-ep-{srv_idx}-{ei}")))
                                            .min_w(px(58.))
                                            .px_3()
                                            .py_1p5()
                                            .rounded_lg()
                                            .cursor_pointer()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .bg(if active { Hsla::from(rgb(0xE50914)) } else { hsla(0., 0., 1., 0.07) })
                                            .hover(|s| s.bg(rgb(0xE50914)))
                                            .text_color(rgb(0xffffff))
                                            .child(if ep.name.to_lowercase().contains("tập") || ep.name.eq_ignore_ascii_case("full") {
                                                ep.name.clone()
                                            } else {
                                                format!("Tập {}", ep.name)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.start_episode(d_cl.clone(), srv_idx, ei, cx);
                                            }))
                                    })),
                            ),
                    )
                    // Synopsis
                    .child(
                        div()
                            .p_4()
                            .rounded_xl()
                            .bg(hsla(0., 0., 1., 0.03))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.07))
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 0.75))
                            .child(detail.summary.synopsis.clone()),
                    ),
            )
            .into_any_element()
    }

    fn render_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = self.detail.clone() else {
            return div().into_any_element();
        };
        let srv_idx = self.detail_server_idx.min(detail.servers.len().saturating_sub(1));
        let cur_srv = detail.servers.get(srv_idx);
        let in_list = api::is_in_my_list(&detail.summary.slug);

        div()
            .id("nf-detail-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div()
                    .id("nf-detail-back")
                    .self_start()
                    .px_3()
                    .py_1p5()
                    .rounded_full()
                    .bg(hsla(0., 0., 1., 0.08))
                    .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("← Quay lại danh sách")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.detail = None;
                        cx.notify();
                    })),
            )
            // Hero detail card
            .child(
                div()
                    .flex()
                    .gap_6()
                    .p_6()
                    .rounded_2xl()
                    .bg(rgb(0x141418))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.1))
                    .child(
                        div()
                            .w(px(190.))
                            .h(px(280.))
                            .flex_none()
                            .rounded_xl()
                            .overflow_hidden()
                            .bg(rgb(0x1f1f26))
                            .when(!detail.summary.poster_url.is_empty(), |d| {
                                d.child(
                                    img(SharedString::from(detail.summary.poster_url.clone()))
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(rgb(0xE50914))
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .child(detail.summary.quality.clone()),
                                    )
                                    .child(div().text_xs().text_color(hsla(0., 0., 1., 0.7)).child(detail.summary.year.clone()))
                                    .child(div().text_xs().text_color(hsla(0., 0., 1., 0.7)).child(detail.summary.language.clone()))
                                    .when(!detail.summary.current_episode.is_empty(), |d| {
                                        d.child(div().text_xs().text_color(rgb(0x4ade80)).child(detail.summary.current_episode.clone()))
                                    }),
                            )
                            .child(div().text_2xl().font_weight(FontWeight::EXTRA_BOLD).child(detail.summary.title.clone()))
                            .when(!detail.summary.original_title.is_empty(), |d| {
                                d.child(div().text_sm().text_color(hsla(0., 0., 1., 0.6)).child(detail.summary.original_title.clone()))
                            })
                            .child(div().text_xs().text_color(hsla(0., 0., 1., 0.8)).child(detail.summary.synopsis.clone()))
                            .when(!detail.genres.is_empty(), |d| {
                                d.child(div().text_xs().text_color(hsla(0., 0., 1., 0.55)).child(format!("Thể loại: {}", detail.genres.join(", "))))
                            })
                            .child(div().text_xs().text_color(hsla(0., 0., 1., 0.55)).child(format!("Đạo diễn: {}", detail.director)))
                            .when(!detail.cast.is_empty(), |d| {
                                d.child(div().text_xs().text_color(hsla(0., 0., 1., 0.55)).child(format!("Diễn viên: {}", detail.cast.iter().take(6).cloned().collect::<Vec<_>>().join(", "))))
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .pt_2()
                                    .child({
                                        let d_play = detail.clone();
                                        div()
                                            .id("nf-detail-play")
                                            .px_5()
                                            .py_2()
                                            .rounded_lg()
                                            .bg(rgb(0xffffff))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.88)))
                                            .cursor_pointer()
                                            .text_xs()
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(rgb(0x000000))
                                            .child("▶ Phát ngay")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.start_episode(d_play.clone(), srv_idx, 0, cx);
                                            }))
                                    })
                                    .child({
                                        let sum = detail.summary.clone();
                                        div()
                                            .id("nf-detail-list")
                                            .px_4()
                                            .py_2()
                                            .rounded_lg()
                                            .bg(hsla(0., 0., 1., 0.12))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.2)))
                                            .cursor_pointer()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(if in_list { "✓ Đã lưu danh sách" } else { "+ Danh sách của tôi" })
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                let added = api::toggle_my_list(&sum);
                                                toast(cx, if added { "Đã thêm vào Danh sách của tôi" } else { "Đã xóa khỏi Danh sách" });
                                                cx.notify();
                                            }))
                                    }),
                            ),
                    ),
            )
            // Servers & Episodes
            .child(
                div()
                    .p_5()
                    .rounded_2xl()
                    .bg(rgb(0x141418))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.1))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_base().font_weight(FontWeight::BOLD).child("Danh sách tập"))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_1p5()
                                    .children(detail.servers.iter().enumerate().map(|(si, srv)| {
                                        let active = si == srv_idx;
                                        div()
                                            .id(SharedString::from(format!("nf-dsrv-{si}")))
                                            .px_3()
                                            .py_1()
                                            .rounded_full()
                                            .cursor_pointer()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .bg(if active { Hsla::from(rgb(0xE50914)) } else { hsla(0., 0., 1., 0.08) })
                                            .child(if srv.is_hls {
                                                format!("{} (HLS)", srv.server_name)
                                            } else {
                                                srv.server_name.clone()
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.detail_server_idx = si;
                                                cx.notify();
                                            }))
                                    })),
                            ),
                    )
                    .child(if let Some(srv) = cur_srv {
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(srv.items.iter().enumerate().map(|(ei, ep)| {
                                let d_cl = detail.clone();
                                div()
                                    .id(SharedString::from(format!("nf-dep-{srv_idx}-{ei}")))
                                    .min_w(px(62.))
                                    .px_3()
                                    .py_1p5()
                                    .rounded_lg()
                                    .bg(hsla(0., 0., 1., 0.08))
                                    .hover(|s| s.bg(rgb(0xE50914)))
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if ep.name.to_lowercase().contains("tập") || ep.name.eq_ignore_ascii_case("full") {
                                        ep.name.clone()
                                    } else {
                                        format!("Tập {}", ep.name)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.start_episode(d_cl.clone(), srv_idx, ei, cx);
                                    }))
                            }))
                            .into_any_element()
                    } else {
                        div()
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 0.55))
                            .child("Phim hiện chưa có tập nào để phát.")
                            .into_any_element()
                    }),
            )
            .into_any_element()
    }

    fn render_browse(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.loading || self.detail_loading {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(spinner(cx))
                .into_any_element();
        }
        if let Some(err) = &self.error {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_sm().text_color(rgb(0xf87171)).child(err.clone()))
                .child(
                    div()
                        .id("nf-retry")
                        .px_4()
                        .py_2()
                        .rounded_full()
                        .bg(rgb(0xE50914))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .child("Thử lại")
                        .on_click(cx.listener(|this, _, _, cx| this.load_current_tab(cx))),
                )
                .into_any_element();
        }

        let history = if self.tab == Tab::Home && self.page == 1 {
            api::watch_history()
        } else {
            Vec::new()
        };
        let hero = if self.tab == Tab::Home && self.page == 1 {
            self.films.first().cloned()
        } else {
            None
        };

        let section_title = match self.tab {
            Tab::Home => "Phim mới cập nhật".to_string(),
            Tab::Search => format!("Kết quả tìm kiếm \"{}\" ({})", self.search_query, self.films.len()),
            other => other.label().to_string(),
        };

        div()
            .id("nf-browse-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .flex()
            .flex_col()
            .gap_6()
            // Hero Spotlight
            .when_some(hero, |d, h| {
                let slug_play = h.slug.clone();
                let slug_detail = h.slug.clone();
                let sum_list = h.clone();
                let in_list = api::is_in_my_list(&h.slug);
                d.child(
                    div()
                        .relative()
                        .rounded_2xl()
                        .overflow_hidden()
                        .min_h(px(270.))
                        .bg(rgb(0x160c10))
                        .border_1()
                        .border_color(hsla(0., 0., 1., 0.1))
                        .when(!h.backdrop_url.is_empty(), |box_d| {
                            box_d.child(
                                img(SharedString::from(h.backdrop_url.clone()))
                                    .absolute()
                                    .inset_0()
                                    .size_full()
                                    .object_fit(ObjectFit::Cover)
                                    .opacity(0.32),
                            )
                        })
                        .child(
                            div()
                                .relative()
                                .p_7()
                                .flex()
                                .flex_col()
                                .justify_end()
                                .gap_3()
                                .max_w(px(640.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .px_2()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(rgb(0xE50914))
                                                .text_xs()
                                                .font_weight(FontWeight::EXTRA_BOLD)
                                                .child("NETFLIM"),
                                        )
                                        .child(div().text_xs().text_color(hsla(0., 0., 1., 0.85)).child(h.quality.clone()))
                                        .child(div().text_xs().text_color(hsla(0., 0., 1., 0.7)).child(h.year.clone()))
                                        .when(!h.current_episode.is_empty(), |row_d| {
                                            row_d.child(div().text_xs().text_color(rgb(0x4ade80)).child(h.current_episode.clone()))
                                        }),
                                )
                                .child(div().text_3xl().font_weight(FontWeight::EXTRA_BOLD).child(h.title.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(hsla(0., 0., 1., 0.82))
                                        .child(h.synopsis.chars().take(210).collect::<String>()),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2p5()
                                        .pt_1()
                                        .child(
                                            div()
                                                .id("nf-hero-play")
                                                .px_5()
                                                .py_2()
                                                .rounded_lg()
                                                .bg(rgb(0xffffff))
                                                .hover(|s| s.bg(hsla(0., 0., 1., 0.88)))
                                                .cursor_pointer()
                                                .text_xs()
                                                .font_weight(FontWeight::EXTRA_BOLD)
                                                .text_color(rgb(0x000000))
                                                .child("▶ Phát ngay")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_film(slug_play.clone(), Some((0, 0)), cx);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id("nf-hero-detail")
                                                .px_4()
                                                .py_2()
                                                .rounded_lg()
                                                .bg(hsla(0., 0., 1., 0.16))
                                                .hover(|s| s.bg(hsla(0., 0., 1., 0.26)))
                                                .cursor_pointer()
                                                .text_xs()
                                                .font_weight(FontWeight::BOLD)
                                                .child("ⓘ Chi tiết & Chọn tập")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_film(slug_detail.clone(), None, cx);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .id("nf-hero-list")
                                                .px_3p5()
                                                .py_2()
                                                .rounded_lg()
                                                .bg(hsla(0., 0., 0., 0.45))
                                                .border_1()
                                                .border_color(hsla(0., 0., 1., 0.25))
                                                .hover(|s| s.bg(hsla(0., 0., 1., 0.18)))
                                                .cursor_pointer()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(if in_list { "✓ Đã lưu" } else { "+ Danh sách" })
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    let added = api::toggle_my_list(&sum_list);
                                                    toast(cx, if added { "Đã thêm vào Danh sách" } else { "Đã xóa khỏi Danh sách" });
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        ),
                )
            })
            // Continue Watching
            .when(!history.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(div().text_base().font_weight(FontWeight::BOLD).child("Tiếp tục xem"))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .children(history.into_iter().take(6).map(|h| {
                                    let slug = h.slug.clone();
                                    let srv_i = h.server_idx;
                                    let ep_i = h.episode_idx;
                                    div()
                                        .id(SharedString::from(format!("nf-hist-{}", h.slug)))
                                        .w(px(230.))
                                        .p_2p5()
                                        .rounded_xl()
                                        .bg(rgb(0x16161b))
                                        .border_1()
                                        .border_color(hsla(0., 0., 1., 0.08))
                                        .hover(|s| s.border_color(rgb(0xE50914)))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_film(slug.clone(), Some((srv_i, ep_i)), cx);
                                        }))
                                        .child(
                                            div()
                                                .w(px(46.))
                                                .h(px(64.))
                                                .flex_none()
                                                .rounded_md()
                                                .overflow_hidden()
                                                .bg(rgb(0x22222a))
                                                .when(!h.poster_url.is_empty(), |p| {
                                                    p.child(img(SharedString::from(h.poster_url.clone())).size_full().object_fit(ObjectFit::Cover))
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(div().text_xs().font_weight(FontWeight::BOLD).truncate().child(h.title))
                                                .child(div().text_xs().text_color(rgb(0xE50914)).child(format!("▶ Tập {}", h.episode_name))),
                                        )
                                })),
                        ),
                )
            })
            // Section Heading
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_base().font_weight(FontWeight::BOLD).child(section_title))
                    .when(self.tab != Tab::MyList, |d| {
                        d.child(div().text_xs().text_color(hsla(0., 0., 1., 0.5)).child(format!("Trang {}", self.page)))
                    }),
            )
            // 2:3 Poster Grid
            .child(if self.films.is_empty() {
                div()
                    .p_10()
                    .rounded_xl()
                    .bg(hsla(0., 0., 1., 0.03))
                    .text_center()
                    .text_sm()
                    .text_color(hsla(0., 0., 1., 0.55))
                    .child("Chưa có phim nào trong mục này.")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .children(self.films.iter().map(|film| {
                        let slug = film.slug.clone();
                        div()
                            .id(SharedString::from(format!("nf-card-{}", film.slug)))
                            .w(px(164.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_film(slug.clone(), None, cx);
                            }))
                            .child(
                                div()
                                    .relative()
                                    .w(px(164.))
                                    .h(px(240.))
                                    .rounded_xl()
                                    .overflow_hidden()
                                    .bg(rgb(0x1a1a22))
                                    .border_1()
                                    .border_color(hsla(0., 0., 1., 0.08))
                                    .hover(|s| s.border_color(rgb(0xE50914)))
                                    .when(!film.poster_url.is_empty(), |p| {
                                        p.child(
                                            img(SharedString::from(film.poster_url.clone()))
                                                .size_full()
                                                .object_fit(ObjectFit::Cover),
                                        )
                                    })
                                    .child(
                                        div()
                                            .absolute()
                                            .top_2()
                                            .left_2()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .bg(hsla(0., 0., 0., 0.78))
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xE50914))
                                            .child(film.quality.clone()),
                                    )
                                    .when(!film.current_episode.is_empty(), |p| {
                                        p.child(
                                            div()
                                                .absolute()
                                                .bottom_2()
                                                .left_2()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(hsla(0., 0., 0., 0.78))
                                                .text_xs()
                                                .text_color(rgb(0xffffff))
                                                .child(film.current_episode.clone()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).truncate().child(film.title.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(hsla(0., 0., 1., 0.5))
                                            .truncate()
                                            .child(if film.year.is_empty() {
                                                film.language.clone()
                                            } else {
                                                format!("{} • {}", film.year, film.language)
                                            }),
                                    ),
                            )
                    }))
                    .into_any_element()
            })
            // Pagination
            .when(self.tab != Tab::MyList && !self.films.is_empty(), |d| {
                let can_prev = self.page > 1;
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .pt_2()
                        .pb_6()
                        .child(
                            div()
                                .id("nf-prev-page")
                                .px_4()
                                .py_1p5()
                                .rounded_full()
                                .bg(hsla(0., 0., 1., 0.08))
                                .when(!can_prev, |b| b.opacity(0.35))
                                .when(can_prev, |b| {
                                    b.cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.page = this.page.saturating_sub(1).max(1);
                                            this.load_current_tab(cx);
                                        }))
                                })
                                .text_xs()
                                .child("← Trang trước"),
                        )
                        .child(div().text_xs().text_color(hsla(0., 0., 1., 0.65)).child(format!("Trang {}", self.page)))
                        .child(
                            div()
                                .id("nf-next-page")
                                .px_4()
                                .py_1p5()
                                .rounded_full()
                                .bg(hsla(0., 0., 1., 0.08))
                                .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                .cursor_pointer()
                                .text_xs()
                                .child("Trang sau →")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page += 1;
                                    this.load_current_tab(cx);
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Render for NetflimView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fullscreen = cx.global::<UiState>().fullscreen;
        if fullscreen && self.playing.is_some() {
            return div()
                .size_full()
                .bg(black())
                .child(crate::ui::slot::player_slot(cx))
                .into_any_element();
        }

        let content = if self.playing.is_some() {
            self.render_playing(window, cx)
        } else if self.detail.is_some() {
            self.render_detail(cx)
        } else {
            self.render_browse(cx)
        };

        div()
            .id("netflim-root")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(rgb(0x0b0b0e))
            .text_color(rgb(0xffffff))
            .child(self.render_navbar(window, cx))
            .child(content)
            .children(self.render_switcher_dropdown(cx))
            .into_any_element()
    }
}
