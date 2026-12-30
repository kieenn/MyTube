//! Native GPUI interface for NETFLIM modeled directly after `kieenn/web-film`:
//! `#0d0d10` canvas, framed HeroBillboard with right-anchored artwork,
//! horizontal 16:9 MovieRows, Top 10 ranked poster row, modal-style MovieDetail,
//! and native `libmpv` HLS playback with ad filtering.

use crate::apps::netflim::api::{
    self, BrowseHome, FilmDetail, FilmSummary, WatchHistoryEntry,
};
use crate::apps::{AppId, REGISTERED_APPS, switch_app};
use crate::player::controller::player;
use crate::ui::app::UiState;
use crate::ui::{blocking, icon, spinner, toast};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

const BG_CANVAS: u32 = 0x0d0d10;
const BG_SURFACE: u32 = 0x141414;
const BG_MODAL: u32 = 0x181818;
const BG_CARD: u32 = 0x222222;
const CRIMSON: u32 = 0xE50914;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Home,
    Series,
    Single,
    NewPopular,
    MyList,
    Anime,
    Search,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Home => "Trang chủ",
            Tab::Series => "Phim bộ",
            Tab::Single => "Phim lẻ",
            Tab::NewPopular => "Mới & Phổ biến",
            Tab::MyList => "Danh sách của tôi",
            Tab::Anime => "Hoạt hình",
            Tab::Search => "Tìm kiếm",
        }
    }

    fn category_slug(self) -> Option<&'static str> {
        match self {
            Tab::Series => Some("phim-bo"),
            Tab::Single => Some("phim-le"),
            Tab::Anime => Some("hoat-hinh"),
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
    home: BrowseHome,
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
            s.set_placeholder("Tìm phim, diễn viên...", window, cx);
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
            home: BrowseHome::default(),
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
        #[cfg(not(target_os = "macos"))]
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

        if tab == Tab::Home {
            cx.spawn(async move |this, cx| {
                let res = blocking(api::fetch_browse_home).await;
                let _ = this.update(cx, |v, cx| {
                    if v.load_serial != serial {
                        return;
                    }
                    v.loading = false;
                    match res {
                        Ok(home) => {
                            v.home = home;
                            v.error = None;
                        }
                        Err(e) => {
                            v.error = Some(format!("Không tải được trang chủ NETFLIM: {e}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        cx.spawn(async move |this, cx| {
            let res = blocking(move || match tab {
                Tab::NewPopular => api::fetch_latest(page),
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
            backdrop_url: detail.summary.backdrop_url.clone(),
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

    // ───────────────────────── Navbar (matching web-film/Navbar.tsx) ─────────────────────────

    fn render_navbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_macos = cfg!(target_os = "macos");
        let show_traffic_lights = is_macos && !window.is_fullscreen();
        let active_tab = self.tab;
        let tabs = [
            Tab::Home,
            Tab::Series,
            Tab::Single,
            Tab::NewPopular,
            Tab::MyList,
            Tab::Anime,
        ];

        div()
            .id("nf-topbar")
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(rems(3.75))
            .when(show_traffic_lights, |d| d.pl(px(82.)))
            .when(!show_traffic_lights, |d| d.pl_4())
            .pr_5()
            .bg(rgb(BG_CANVAS))
            .border_b_1()
            .border_color(hsla(0., 0., 1., 0.06))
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
                            .child(icon("layout-grid").size_4().text_color(rgb(0xffffff)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switcher_open = !this.switcher_open;
                                cx.notify();
                            })),
                    )
                    // NETFLIM Wordmark (matching web-film BrandLogo)
                    .child(
                        div()
                            .id("nf-brand")
                            .cursor_pointer()
                            .text_xl()
                            .font_weight(FontWeight::BLACK)
                            .text_color(rgb(CRIMSON))
                            .child("NETFLIM")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop_playing(cx);
                                this.detail = None;
                                this.tab = Tab::Home;
                                this.page = 1;
                                this.load_current_tab(cx);
                            })),
                    )
                    // Navigation links (exact order from web-film Navbar.tsx)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .ml_3()
                            .children(tabs.into_iter().map(|t| {
                                let is_cur =
                                    active_tab == t && self.playing.is_none() && self.detail.is_none();
                                div()
                                    .id(SharedString::from(format!("nf-tab-{}", t.label())))
                                    .px_2p5()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(if is_cur {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_cur {
                                        Hsla::from(rgb(0xffffff))
                                    } else {
                                        hsla(0., 0., 1., 0.68)
                                    })
                                    .hover(|s| s.text_color(rgb(0xffffff)))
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
            // Right controls: Search + quick switch to MyTube
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h_8()
                            .w(px(220.))
                            .px_3()
                            .rounded_full()
                            .bg(hsla(0., 0., 1., 0.08))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.14))
                            .gap_1p5()
                            .child(icon("search").size_3p5().text_color(hsla(0., 0., 1., 0.6)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        Input::new(&self.search)
                                            .appearance(false)
                                            .cleanable(true)
                                            .text_xs(),
                                    ),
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
                    .top(px(56.))
                    .left(px(82.))
                    .w(px(225.))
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
                            .bg(if is_cur {
                                hsla(0., 0., 1., 0.08)
                            } else {
                                hsla(0., 0., 0., 0.)
                            })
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
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(app.name),
                                    ),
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

    // ───────────────────────── HeroBillboard (matching HeroBillboard.tsx) ─────────────────────────

    fn render_hero(&self, hero: &FilmSummary, cx: &mut Context<Self>) -> AnyElement {
        let slug_play = hero.slug.clone();
        let slug_info = hero.slug.clone();
        let hero_clone = hero.clone();
        let in_list = api::is_in_my_list(&hero.slug);

        let mut meta_parts = Vec::new();
        if !hero.year.is_empty() {
            meta_parts.push(hero.year.clone());
        }
        if !hero.current_episode.is_empty() {
            meta_parts.push(hero.current_episode.clone());
        }
        meta_parts.push(hero.quality.clone());
        meta_parts.push(hero.language.clone());
        let meta_line = meta_parts.join("  •  ");

        div()
            .px_6()
            .pt_4()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(395.))
                    .rounded_2xl()
                    .overflow_hidden()
                    .bg(rgb(BG_SURFACE))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.08))
                    .shadow_2xl()
                    // Right-anchored sharp artwork (~72% width, matching HeroBillboard.tsx)
                    .when(!hero.card_image_url().is_empty(), |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .w(relative(0.72))
                                .child(
                                    img(hero.card_image_url().to_string())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                ),
                        )
                    })
                    // Smooth left-to-right dark gradient blend over the seam
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(relative(0.36))
                            .bg(rgb(BG_CANVAS)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(0.30))
                            .w(relative(0.22))
                            .bg(hsla(0.67, 0.1, 0.055, 0.82)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(0.46))
                            .w(relative(0.18))
                            .bg(hsla(0.67, 0.1, 0.055, 0.42)),
                    )
                    // Bottom vignette
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(120.))
                            .bg(hsla(0.67, 0.1, 0.055, 0.72)),
                    )
                    // Left content overlay
                    .child(
                        div()
                            .relative()
                            .h_full()
                            .max_w(px(560.))
                            .px_9()
                            .py_8()
                            .flex()
                            .flex_col()
                            .justify_end()
                            .gap_3()
                            // BrandMark N + PHIM BỘ / PHIM LẺ
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::BLACK)
                                            .text_color(rgb(CRIMSON))
                                            .child("N"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(hsla(0., 0., 1., 0.78))
                                            .child(hero.type_label()),
                                    ),
                            )
                            // Title
                            .child(
                                div()
                                    .text_3xl()
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_color(rgb(0xffffff))
                                    .line_clamp(2)
                                    .child(hero.title.clone()),
                            )
                            // Metadata strip
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0x46d369))
                                            .child("Mới cập nhật"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(hsla(0., 0., 1., 0.78))
                                            .child(meta_line),
                                    ),
                            )
                            // 2-line synopsis
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(hsla(0., 0., 1., 0.80))
                                    .line_clamp(2)
                                    .child(hero.synopsis.clone()),
                            )
                            // Buttons: White ▶ Phát + Glass ⓘ Thông tin khác + My List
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
                                            .rounded_md()
                                            .bg(rgb(0xffffff))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.86)))
                                            .cursor_pointer()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0x000000))
                                            .child("▶  Phát")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.open_film(slug_play.clone(), Some((0, 0)), cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("nf-hero-info")
                                            .px_5()
                                            .py_2()
                                            .rounded_md()
                                            .bg(hsla(0., 0., 1., 0.18))
                                            .border_1()
                                            .border_color(hsla(0., 0., 1., 0.14))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.28)))
                                            .cursor_pointer()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xffffff))
                                            .child("ⓘ  Thông tin khác")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.open_film(slug_info.clone(), None, cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("nf-hero-list")
                                            .size_9()
                                            .rounded_full()
                                            .bg(hsla(0., 0., 1., 0.12))
                                            .border_1()
                                            .border_color(hsla(0., 0., 1., 0.3))
                                            .hover(|s| s.bg(hsla(0., 0., 1., 0.24)))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_base()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(if in_list { "✓" } else { "+" })
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                let added = api::toggle_my_list(&hero_clone);
                                                toast(
                                                    cx,
                                                    if added {
                                                        "Đã thêm vào Danh sách của tôi"
                                                    } else {
                                                        "Đã xóa khỏi Danh sách của tôi"
                                                    },
                                                );
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ───────────────────────── 16:9 Landscape MovieCard (matching MovieCard.tsx) ─────────────────────────

    fn render_landscape_card(
        &self,
        id_prefix: &str,
        idx: usize,
        film: &FilmSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slug = film.slug.clone();
        let img_url = film.card_image_url().to_string();
        let subtitle = if !film.current_episode.is_empty() && !film.year.is_empty() {
            format!("{} • {}", film.year, film.current_episode)
        } else if !film.current_episode.is_empty() {
            film.current_episode.clone()
        } else {
            film.year.clone()
        };

        div()
            .id(SharedString::from(format!("nf-card-{id_prefix}-{idx}-{}", film.slug)))
            .relative()
            .flex_none()
            .w(px(248.))
            .h(px(140.))
            .rounded_xl()
            .overflow_hidden()
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(hsla(0., 0., 1., 0.08))
            .cursor_pointer()
            .hover(|s| s.border_color(hsla(0., 0., 1., 0.55)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_film(slug.clone(), None, cx);
            }))
            // 16:9 Backdrop artwork
            .when(!img_url.is_empty(), |d| {
                d.child(img(img_url).size_full().object_fit(ObjectFit::Cover))
            })
            // Bottom dark vignette
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(64.))
                    .bg(hsla(0., 0., 0., 0.72)),
            )
            // Top-left red N mark
            .child(
                div()
                    .absolute()
                    .top_2()
                    .left_2p5()
                    .text_sm()
                    .font_weight(FontWeight::BLACK)
                    .text_color(rgb(CRIMSON))
                    .child("N"),
            )
            // Top-right quality badge
            .child(
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(hsla(0., 0., 0., 0.7))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.16))
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xffffff))
                    .child(film.quality.clone()),
            )
            // Bottom title + episode/year overlay
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .px_2p5()
                    .pb_2()
                    .pt_1()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xffffff))
                            .line_clamp(1)
                            .child(film.title.clone()),
                    )
                    .when(!subtitle.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(10.))
                                .text_color(hsla(0., 0., 1., 0.72))
                                .line_clamp(1)
                                .child(subtitle),
                        )
                    }),
            )
            .into_any_element()
    }

    // ───────────────────────── Horizontal MovieRow (matching MovieRow.tsx) ─────────────────────────

    fn render_movie_row(
        &self,
        row_id: &str,
        title: &str,
        items: &[FilmSummary],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if items.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2p5()
                .px_6()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child(title.to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(hsla(0., 0., 1., 0.42))
                                .child("›"),
                        ),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("nf-row-{row_id}")))
                        .w_full()
                        .overflow_x_scroll()
                        .pb_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .children(
                            items
                                .iter()
                                .take(16)
                                .enumerate()
                                .map(|(i, m)| self.render_landscape_card(row_id, i, m, cx)),
                        ),
                )
                .into_any_element(),
        )
    }

    // ───────────────────────── Top 10 Ranked Row (matching TopTenCard.tsx) ─────────────────────────

    fn render_top_ten_row(&self, items: &[FilmSummary], cx: &mut Context<Self>) -> Option<AnyElement> {
        if items.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2p5()
                .px_6()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(rgb(CRIMSON))
                                .text_size(px(10.))
                                .font_weight(FontWeight::BLACK)
                                .text_color(rgb(0xffffff))
                                .child("TOP 10"),
                        )
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child("Thịnh hành hôm nay"),
                        ),
                )
                .child(
                    div()
                        .id("nf-row-top10")
                        .w_full()
                        .overflow_x_scroll()
                        .pb_2()
                        .flex()
                        .items_end()
                        .gap_4()
                        .children(items.iter().take(10).enumerate().map(|(idx, film)| {
                            let rank = idx + 1;
                            let slug = film.slug.clone();
                            let poster = if !film.poster_url.is_empty() {
                                film.poster_url.clone()
                            } else {
                                film.backdrop_url.clone()
                            };
                            div()
                                .id(SharedString::from(format!("nf-top10-{rank}-{}", film.slug)))
                                .flex_none()
                                .flex()
                                .items_end()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_film(slug.clone(), None, cx);
                                }))
                                // Giant rank number beside vertical poster (matching TopTenCard.tsx)
                                .child(
                                    div()
                                        .w(if rank >= 10 { px(66.) } else { px(48.) })
                                        .pb_1()
                                        .flex()
                                        .justify_end()
                                        .text_size(px(76.))
                                        .font_weight(FontWeight::BLACK)
                                        .text_color(hsla(0., 0., 1., 0.22))
                                        .child(rank.to_string()),
                                )
                                // 2:3 Vertical poster card
                                .child(
                                    div()
                                        .relative()
                                        .w(px(126.))
                                        .h(px(184.))
                                        .rounded_lg()
                                        .overflow_hidden()
                                        .bg(rgb(BG_CARD))
                                        .border_1()
                                        .border_color(hsla(0., 0., 1., 0.12))
                                        .hover(|s| s.border_color(hsla(0., 0., 1., 0.6)))
                                        .when(!poster.is_empty(), |d| {
                                            d.child(img(poster).size_full().object_fit(ObjectFit::Cover))
                                        })
                                        // Top-left N badge
                                        .child(
                                            div()
                                                .absolute()
                                                .top_1p5()
                                                .left_2()
                                                .text_xs()
                                                .font_weight(FontWeight::BLACK)
                                                .text_color(rgb(CRIMSON))
                                                .child("N"),
                                        )
                                        // Bottom title overlay
                                        .child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .bottom_0()
                                                .px_2()
                                                .py_1p5()
                                                .bg(hsla(0., 0., 0., 0.78))
                                                .text_size(px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(0xffffff))
                                                .line_clamp(1)
                                                .child(film.title.clone()),
                                        ),
                                )
                        })),
                )
                .into_any_element(),
        )
    }

    // ───────────────────────── Continue Watching Row ─────────────────────────

    fn render_continue_watching(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let history = api::watch_history();
        if history.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2p5()
                .px_6()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xffffff))
                        .child("Tiếp tục xem"),
                )
                .child(
                    div()
                        .id("nf-row-continue")
                        .w_full()
                        .overflow_x_scroll()
                        .pb_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .children(history.into_iter().take(10).enumerate().map(|(i, h)| {
                            let slug = h.slug.clone();
                            let srv = h.server_idx;
                            let ep = h.episode_idx;
                            let img_url = if !h.backdrop_url.is_empty() {
                                h.backdrop_url.clone()
                            } else {
                                h.poster_url.clone()
                            };
                            div()
                                .id(SharedString::from(format!("nf-hist-{i}-{}", h.slug)))
                                .relative()
                                .flex_none()
                                .w(px(248.))
                                .h(px(140.))
                                .rounded_xl()
                                .overflow_hidden()
                                .bg(rgb(BG_CARD))
                                .border_1()
                                .border_color(hsla(0., 0., 1., 0.1))
                                .cursor_pointer()
                                .hover(|s| s.border_color(hsla(0., 0., 1., 0.55)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_film(slug.clone(), Some((srv, ep)), cx);
                                }))
                                .when(!img_url.is_empty(), |d| {
                                    d.child(img(img_url).size_full().object_fit(ObjectFit::Cover))
                                })
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .h(px(64.))
                                        .bg(hsla(0., 0., 0., 0.78)),
                                )
                                // Play circle indicator
                                .child(
                                    div()
                                        .absolute()
                                        .top_2()
                                        .right_2()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_full()
                                        .bg(hsla(0., 0., 0., 0.7))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffffff))
                                        .child(format!("▶ Tập {}", h.episode_name)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom(px(6.))
                                        .px_2p5()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffffff))
                                        .line_clamp(1)
                                        .child(h.title),
                                )
                                // Netflix crimson progress bar
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .h(px(3.))
                                        .bg(hsla(0., 0., 1., 0.25))
                                        .child(div().w(relative(0.45)).h_full().bg(rgb(CRIMSON))),
                                )
                        })),
                )
                .into_any_element(),
        )
    }

    // ───────────────────────── Home Page (Hero + Horizontal Rows) ─────────────────────────

    fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("nf-home-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_6()
            .pb_10()
            .when_some(self.home.hero.as_ref(), |d, hero| d.child(self.render_hero(hero, cx)))
            .when_some(self.render_continue_watching(cx), |d, row| d.child(row))
            .when_some(
                self.render_movie_row("latest", "Phim mới cập nhật", &self.home.latest, cx),
                |d, row| d.child(row),
            )
            .when_some(self.render_top_ten_row(&self.home.top_ten, cx), |d, row| d.child(row))
            .when_some(
                self.render_movie_row("series", "Phim bộ nổi bật", &self.home.series, cx),
                |d, row| d.child(row),
            )
            .when_some(
                self.render_movie_row("movies", "Phim lẻ tuyển chọn", &self.home.movies, cx),
                |d, row| d.child(row),
            )
            .when_some(
                self.render_movie_row("action", "Phim hành động", &self.home.action, cx),
                |d, row| d.child(row),
            )
            .when_some(
                self.render_movie_row("korea", "Phim Hàn Quốc", &self.home.korea, cx),
                |d, row| d.child(row),
            )
            .when_some(
                self.render_movie_row("anime", "Hoạt hình & Anime", &self.home.anime, cx),
                |d, row| d.child(row),
            )
            .into_any_element()
    }

    // ───────────────────────── Category / Search / MyList Grid ─────────────────────────

    fn render_category_grid(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let heading = match self.tab {
            Tab::Search => format!("Kết quả tìm kiếm cho \"{}\"", self.search_query),
            Tab::MyList => "Danh sách của tôi".into(),
            other => other.label().to_string(),
        };
        let show_pagination = self.tab != Tab::MyList && !self.films.is_empty();
        let page = self.page;

        div()
            .id("nf-cat-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_6()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xffffff))
                            .child(heading),
                    )
                    .when(show_pagination, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(hsla(0., 0., 1., 0.55))
                                .child(format!("Trang {page}")),
                        )
                    }),
            )
            .when(self.films.is_empty(), |d| {
                d.child(
                    div()
                        .py_16()
                        .text_center()
                        .text_sm()
                        .text_color(hsla(0., 0., 1., 0.55))
                        .child(if self.tab == Tab::MyList {
                            "Danh sách của tôi đang trống. Nhấn nút + trên phim để lưu lại."
                        } else {
                            "Không tìm thấy phim nào."
                        }),
                )
            })
            .when(!self.films.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_3p5()
                        .children(
                            self.films
                                .iter()
                                .enumerate()
                                .map(|(i, f)| self.render_landscape_card("grid", i, f, cx)),
                        ),
                )
            })
            .when(show_pagination, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .py_4()
                        .when(page > 1, |p| {
                            p.child(
                                div()
                                    .id("nf-prev-page")
                                    .px_4()
                                    .py_1p5()
                                    .rounded_full()
                                    .bg(hsla(0., 0., 1., 0.08))
                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.16)))
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("← Trang trước")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.page = this.page.saturating_sub(1).max(1);
                                        this.load_current_tab(cx);
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id("nf-next-page")
                                .px_4()
                                .py_1p5()
                                .rounded_full()
                                .bg(rgb(CRIMSON))
                                .hover(|s| s.bg(rgb(0xff1e2a)))
                                .cursor_pointer()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .child("Trang tiếp →")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page += 1;
                                    this.load_current_tab(cx);
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    // ───────────────────────── Modal-Style Detail View (matching MovieDetailModal.tsx) ─────────────────────────

    fn render_detail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = self.detail.clone() else {
            return div().into_any_element();
        };
        let srv_idx = self
            .detail_server_idx
            .min(detail.servers.len().saturating_sub(1));
        let cur_srv = detail.servers.get(srv_idx);
        let in_list = api::is_in_my_list(&detail.summary.slug);
        let img_url = detail.summary.card_image_url().to_string();

        div()
            .id("nf-detail-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_6()
            .child(
                div()
                    .max_w(px(940.))
                    .w_full()
                    .mx_auto()
                    .rounded_2xl()
                    .overflow_hidden()
                    .bg(rgb(BG_MODAL))
                    .border_1()
                    .border_color(hsla(0., 0., 1., 0.1))
                    .shadow_2xl()
                    .flex()
                    .flex_col()
                    // Top 16:9 backdrop banner with bottom fade into #181818
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(360.))
                            .bg(rgb(BG_SURFACE))
                            .when(!img_url.is_empty(), |d| {
                                d.child(img(img_url).size_full().object_fit(ObjectFit::Cover))
                            })
                            // Bottom gradient fade into modal surface
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .h(px(190.))
                                    .bg(hsla(0., 0., 0.09, 0.85)),
                            )
                            // Close X button top-right
                            .child(
                                div()
                                    .id("nf-detail-close")
                                    .absolute()
                                    .top_4()
                                    .right_4()
                                    .size_9()
                                    .rounded_full()
                                    .bg(hsla(0., 0., 0., 0.72))
                                    .border_1()
                                    .border_color(hsla(0., 0., 1., 0.18))
                                    .hover(|s| s.bg(rgb(0x2a2a2a)))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(0xffffff))
                                    .child("✕")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.detail = None;
                                        cx.notify();
                                    })),
                            )
                            // Title + Action buttons over bottom of banner
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .px_8()
                                    .pb_6()
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::BLACK)
                                                    .text_color(rgb(CRIMSON))
                                                    .child("N"),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(hsla(0., 0., 1., 0.75))
                                                    .child(detail.summary.type_label()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_3xl()
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(detail.summary.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2p5()
                                            .child({
                                                let d_cl = detail.clone();
                                                div()
                                                    .id("nf-detail-play")
                                                    .px_6()
                                                    .py_2()
                                                    .rounded_md()
                                                    .bg(rgb(0xffffff))
                                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.85)))
                                                    .cursor_pointer()
                                                    .text_sm()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(0x000000))
                                                    .child("▶  Phát ngay")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.start_episode(d_cl.clone(), srv_idx, 0, cx);
                                                    }))
                                            })
                                            .child({
                                                let summary = detail.summary.clone();
                                                div()
                                                    .id("nf-detail-mylist")
                                                    .px_4()
                                                    .py_2()
                                                    .rounded_md()
                                                    .bg(hsla(0., 0., 1., 0.14))
                                                    .border_1()
                                                    .border_color(hsla(0., 0., 1., 0.25))
                                                    .hover(|s| s.bg(hsla(0., 0., 1., 0.24)))
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(rgb(0xffffff))
                                                    .child(if in_list {
                                                        "✓ Đã lưu"
                                                    } else {
                                                        "+ Danh sách của tôi"
                                                    })
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        let added = api::toggle_my_list(&summary);
                                                        toast(
                                                            cx,
                                                            if added {
                                                                "Đã thêm vào Danh sách của tôi"
                                                            } else {
                                                                "Đã xóa khỏi Danh sách của tôi"
                                                            },
                                                        );
                                                        cx.notify();
                                                    }))
                                            }),
                                    ),
                            ),
                    )
                    // Modal body: Two-column info + Episodes
                    .child(
                        div()
                            .px_8()
                            .py_6()
                            .flex()
                            .flex_col()
                            .gap_6()
                            // Two-column metadata (matching MovieDetailModal.tsx)
                            .child(
                                div()
                                    .flex()
                                    .gap_8()
                                    // Left column: badges + synopsis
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
                                                    .text_xs()
                                                    .child(
                                                        div()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(0x46d369))
                                                            .child(detail.summary.year.clone()),
                                                    )
                                                    .when(!detail.summary.current_episode.is_empty(), |d| {
                                                        d.child(
                                                            div()
                                                                .text_color(hsla(0., 0., 1., 0.85))
                                                                .child(detail.summary.current_episode.clone()),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded_sm()
                                                            .border_1()
                                                            .border_color(hsla(0., 0., 1., 0.35))
                                                            .text_size(px(10.))
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(rgb(0xffffff))
                                                            .child(detail.summary.quality.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(hsla(0., 0., 1., 0.72))
                                                            .child(detail.summary.language.clone()),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(hsla(0., 0., 1., 0.86))
                                                    .child(detail.summary.synopsis.clone()),
                                            ),
                                    )
                                    // Right column: cast, genres, director, country
                                    .child(
                                        div()
                                            .w(px(260.))
                                            .flex_none()
                                            .flex()
                                            .flex_col()
                                            .gap_2()
                                            .text_xs()
                                            .when(!detail.cast.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .text_color(hsla(0., 0., 1., 0.85))
                                                        .child(format!(
                                                            "Diễn viên: {}",
                                                            detail.cast.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                                                        )),
                                                )
                                            })
                                            .when(!detail.genres.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .text_color(hsla(0., 0., 1., 0.85))
                                                        .child(format!("Thể loại: {}", detail.genres.join(", "))),
                                                )
                                            })
                                            .when(!detail.countries.is_empty(), |d| {
                                                d.child(
                                                    div()
                                                        .text_color(hsla(0., 0., 1., 0.85))
                                                        .child(format!("Quốc gia: {}", detail.countries.join(", "))),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_color(hsla(0., 0., 1., 0.72))
                                                    .child(format!("Đạo diễn: {}", detail.director)),
                                            ),
                                    ),
                            )
                            // Episodes section
                            .child(
                                div()
                                    .pt_4()
                                    .border_t_1()
                                    .border_color(hsla(0., 0., 1., 0.1))
                                    .flex()
                                    .flex_col()
                                    .gap_3p5()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::BOLD)
                                                    .text_color(rgb(0xffffff))
                                                    .child("Danh sách tập"),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .gap_1p5()
                                                    .children(detail.servers.iter().enumerate().map(
                                                        |(si, srv)| {
                                                            let active = si == srv_idx;
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "nf-det-srv-{si}"
                                                                )))
                                                                .px_3()
                                                                .py_1()
                                                                .rounded_full()
                                                                .cursor_pointer()
                                                                .text_xs()
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .bg(if active {
                                                                    Hsla::from(rgb(CRIMSON))
                                                                } else {
                                                                    hsla(0., 0., 1., 0.08)
                                                                })
                                                                .text_color(rgb(0xffffff))
                                                                .child(srv.server_name.clone())
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.detail_server_idx = si;
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                        },
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_2()
                                            .children(
                                                cur_srv
                                                    .into_iter()
                                                    .flat_map(|s| s.items.iter().enumerate())
                                                    .map(|(ei, ep)| {
                                                        let d_cl = detail.clone();
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "nf-det-ep-{srv_idx}-{ei}"
                                                            )))
                                                            .min_w(px(64.))
                                                            .px_3()
                                                            .py_2()
                                                            .rounded_lg()
                                                            .cursor_pointer()
                                                            .bg(hsla(0., 0., 1., 0.08))
                                                            .hover(|s| s.bg(rgb(CRIMSON)))
                                                            .text_xs()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(rgb(0xffffff))
                                                            .child(
                                                                if ep.name.to_lowercase().contains("tập")
                                                                    || ep.name.eq_ignore_ascii_case("full")
                                                                {
                                                                    ep.name.clone()
                                                                } else {
                                                                    format!("Tập {}", ep.name)
                                                                },
                                                            )
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.start_episode(
                                                                        d_cl.clone(),
                                                                        srv_idx,
                                                                        ei,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ───────────────────────── Watch / Player View (libmpv) ─────────────────────────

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
        let player_w = (vp_w - 64.0).clamp(480.0, 1140.0);
        let player_h = (player_w * 9.0 / 16.0).min(560.0);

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
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("nf-watch-back")
                            .px_3p5()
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
                                        .px_3p5()
                                        .py_1()
                                        .rounded_full()
                                        .bg(rgb(CRIMSON))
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
                    .child(
                        div()
                            .p_4()
                            .rounded_xl()
                            .bg(rgb(BG_SURFACE))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.08))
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
                                            .children(detail.servers.iter().enumerate().map(
                                                |(si, srv)| {
                                                    let d_cl = detail.clone();
                                                    let active = si == srv_idx;
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "nf-srv-{si}"
                                                        )))
                                                        .px_3()
                                                        .py_1()
                                                        .rounded_full()
                                                        .cursor_pointer()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .bg(if active {
                                                            Hsla::from(rgb(CRIMSON))
                                                        } else {
                                                            hsla(0., 0., 1., 0.08)
                                                        })
                                                        .text_color(rgb(0xffffff))
                                                        .child(srv.server_name.clone())
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.start_episode(
                                                                    d_cl.clone(),
                                                                    si,
                                                                    ep_idx,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap_2()
                                    .children(
                                        cur_srv
                                            .into_iter()
                                            .flat_map(|s| s.items.iter().enumerate())
                                            .map(|(ei, ep)| {
                                                let d_cl = detail.clone();
                                                let active = ei == ep_idx;
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "nf-ep-{srv_idx}-{ei}"
                                                    )))
                                                    .min_w(px(58.))
                                                    .px_3()
                                                    .py_1p5()
                                                    .rounded_lg()
                                                    .cursor_pointer()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .bg(if active {
                                                        Hsla::from(rgb(CRIMSON))
                                                    } else {
                                                        hsla(0., 0., 1., 0.07)
                                                    })
                                                    .hover(|s| s.bg(rgb(CRIMSON)))
                                                    .text_color(rgb(0xffffff))
                                                    .child(
                                                        if ep.name.to_lowercase().contains("tập")
                                                            || ep.name.eq_ignore_ascii_case("full")
                                                        {
                                                            ep.name.clone()
                                                        } else {
                                                            format!("Tập {}", ep.name)
                                                        },
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.start_episode(
                                                                d_cl.clone(),
                                                                srv_idx,
                                                                ei,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .p_4()
                            .rounded_xl()
                            .bg(rgb(BG_SURFACE))
                            .border_1()
                            .border_color(hsla(0., 0., 1., 0.06))
                            .text_xs()
                            .text_color(hsla(0., 0., 1., 0.78))
                            .child(detail.summary.synopsis.clone()),
                    ),
            )
            .into_any_element()
    }
}

impl Render for NetflimView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "macos")]
        {
            const BAR_H: f64 = 38.0;
            crate::apps::netflim::webview_macos::show_and_sync(window, BAR_H);
            let show_traffic_lights = !window.is_fullscreen();

            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(BG_CANVAS))
                .text_color(rgb(0xffffff))
                .child(
                    div()
                        .id("nf-web-chrome")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .h(px(BAR_H as f32))
                        .when(show_traffic_lights, |d| d.pl(px(80.)))
                        .when(!show_traffic_lights, |d| d.pl_3())
                        .pr_3()
                        .bg(rgb(BG_CANVAS))
                        .border_b_1()
                        .border_color(hsla(0., 0., 1., 0.08))
                        // Left: App Hub + WebView nav + NETFLIM home
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .id("nf-web-hub")
                                        .flex()
                                        .items_center()
                                        .gap_1p5()
                                        .px_2()
                                        .py_1()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                                        .child(icon("layout-grid").size_3p5().text_color(hsla(0., 0., 1., 0.85)))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(hsla(0., 0., 1., 0.85))
                                                .child("Apps"),
                                        )
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            crate::apps::netflim::webview_macos::hide();
                                            switch_app(AppId::Hub, cx);
                                        })),
                                )
                                .child(div().w(px(1.)).h(px(14.)).mx_0p5().bg(hsla(0., 0., 1., 0.12)))
                                .child(
                                    div()
                                        .id("nf-web-back")
                                        .size_6()
                                        .rounded_md()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                                        .text_xs()
                                        .text_color(hsla(0., 0., 1., 0.78))
                                        .child("←")
                                        .on_click(cx.listener(|_, _, _, _| {
                                            crate::apps::netflim::webview_macos::go_back();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("nf-web-fwd")
                                        .size_6()
                                        .rounded_md()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                                        .text_xs()
                                        .text_color(hsla(0., 0., 1., 0.78))
                                        .child("→")
                                        .on_click(cx.listener(|_, _, _, _| {
                                            crate::apps::netflim::webview_macos::go_forward();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("nf-web-reload")
                                        .size_6()
                                        .rounded_md()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.1)))
                                        .text_xs()
                                        .text_color(hsla(0., 0., 1., 0.78))
                                        .child("↻")
                                        .on_click(cx.listener(|_, _, _, _| {
                                            crate::apps::netflim::webview_macos::reload();
                                        })),
                                )
                                .child(
                                    div()
                                        .id("nf-web-home")
                                        .ml_1p5()
                                        .px_2()
                                        .py_0p5()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(hsla(0., 0., 1., 0.08)))
                                        .text_xs()
                                        .font_weight(FontWeight::BLACK)
                                        .text_color(rgb(CRIMSON))
                                        .child("NETFLIM")
                                        .on_click(cx.listener(|_, _, _, _| {
                                            crate::apps::netflim::webview_macos::go_home();
                                        })),
                                ),
                        )
                        // Center window drag region
                        .child(
                            div()
                                .id("nf-web-drag")
                                .flex_1()
                                .h_full()
                                .min_w(px(24.))
                                .window_control_area(WindowControlArea::Drag),
                        )
                        // Right: Quick switch to MyTube
                        .child(
                            div()
                                .id("nf-web-mytube")
                                .px_2p5()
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
                                .on_click(cx.listener(|_, _, _, cx| {
                                    crate::apps::netflim::webview_macos::hide();
                                    switch_app(AppId::MyTube, cx);
                                })),
                        ),
                )
                .child(div().flex_1().w_full().bg(rgb(BG_CANVAS)))
                .into_any_element();
        }

        #[cfg(not(target_os = "macos"))]
        {
        let fullscreen = cx.global::<UiState>().fullscreen;
        if fullscreen && self.playing.is_some() {
            return div()
                .size_full()
                .bg(black())
                .child(crate::ui::slot::player_slot(cx))
                .into_any_element();
        }

        let body: AnyElement = if self.playing.is_some() {
            self.render_playing(window, cx)
        } else if self.detail_loading {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(spinner(cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(hsla(0., 0., 1., 0.6))
                        .child("Đang tải thông tin phim & luồng phát..."),
                )
                .into_any_element()
        } else if self.detail.is_some() {
            self.render_detail(cx)
        } else if self.loading {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(spinner(cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(hsla(0., 0., 1., 0.6))
                        .child("Đang tải kho phim NETFLIM..."),
                )
                .into_any_element()
        } else if let Some(err) = self.error.clone() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_sm().text_color(rgb(0xf87171)).child(err))
                .child(
                    div()
                        .id("nf-retry")
                        .px_4()
                        .py_1p5()
                        .rounded_full()
                        .bg(rgb(CRIMSON))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xffffff))
                        .child("Thử lại")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_current_tab(cx);
                        })),
                )
                .into_any_element()
        } else if self.tab == Tab::Home {
            self.render_home(cx)
        } else {
            self.render_category_grid(cx)
        };

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG_CANVAS))
            .text_color(rgb(0xffffff))
            .child(self.render_navbar(window, cx))
            .child(body)
            .children(self.render_switcher_dropdown(cx))
            .into_any_element()
        }
    }
}
