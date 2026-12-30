//! Modular Multi-App Shell registry (Hub + MyTube + NETFLIM + future mini-apps).

pub mod hub;
pub mod netflim;
pub mod switcher;

use crate::store;
use gpui_kit::{App, Global};

const KV_STARTUP_APP: &str = "suite_startup_app";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AppId {
    Hub,
    MyTube,
    Netflim,
}

impl AppId {
    pub fn as_str(self) -> &'static str {
        match self {
            AppId::Hub => "hub",
            AppId::MyTube => "mytube",
            AppId::Netflim => "netflim",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "mytube" => AppId::MyTube,
            "netflim" => AppId::Netflim,
            _ => AppId::Hub,
        }
    }
}

pub struct MiniAppMeta {
    pub id: AppId,
    pub name: &'static str,
    pub short_mark: &'static str,
    pub tagline: &'static str,
    pub tags: &'static [&'static str],
    pub accent_rgb: u32,
}

/// Register any new mini-app here — both the Hub launcher grid and the in-app
/// App Switcher menu read from this list automatically.
pub const REGISTERED_APPS: &[MiniAppMeta] = &[
    MiniAppMeta {
        id: AppId::MyTube,
        name: "MyTube",
        short_mark: "▶",
        tagline: "YouTube native 4K 60fps không quảng cáo, Music Mode, SponsorBlock & YouTube TV Cast.",
        tags: &["Video & Shorts", "Music Mode", "TV Cast"],
        accent_rgb: 0xFF0033,
    },
    MiniAppMeta {
        id: AppId::Netflim,
        name: "NETFLIM",
        short_mark: "N",
        tagline: "Rạp phim phong cách Netflix — Phim bộ, Phim lẻ, Hoạt hình, Watch Party & đồng bộ tài khoản.",
        tags: &["Phim bộ / lẻ", "Hoạt hình", "Watch Party"],
        accent_rgb: 0xE50914,
    },
];

pub struct ActiveAppState {
    pub current: AppId,
    pub remember: bool,
}

impl Global for ActiveAppState {}

pub fn init(cx: &mut App) {
    let saved = store::kv_get(KV_STARTUP_APP);
    let (current, remember) = match saved.as_deref() {
        Some("mytube") => (AppId::MyTube, true),
        Some("netflim") => (AppId::Netflim, true),
        _ => (AppId::Hub, false),
    };
    cx.set_global(ActiveAppState { current, remember });
}

pub fn active_app(cx: &App) -> AppId {
    cx.try_global::<ActiveAppState>()
        .map(|s| s.current)
        .unwrap_or(AppId::MyTube)
}

pub fn remember_startup(cx: &App) -> bool {
    cx.try_global::<ActiveAppState>()
        .map(|s| s.remember)
        .unwrap_or(false)
}

pub fn set_remember_startup(on: bool, cx: &mut App) {
    let current = active_app(cx);
    cx.set_global(ActiveAppState { current, remember: on });
    if !on {
        store::kv_set(KV_STARTUP_APP, "hub");
    } else if current != AppId::Hub {
        store::kv_set(KV_STARTUP_APP, current.as_str());
    }
    cx.refresh_windows();
}

pub fn switch_app(target: AppId, cx: &mut App) {
    let remember = remember_startup(cx);
    cx.set_global(ActiveAppState { current: target, remember });
    if remember && target != AppId::Hub {
        store::kv_set(KV_STARTUP_APP, target.as_str());
    }
    cx.refresh_windows();
}
