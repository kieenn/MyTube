//! NguonC API client, PhimAPI HLS stream resolver, and local HLS ad-filter proxy.
//! Ported directly from `kieenn/web-film` backend services into native Rust.

use crate::store;
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const NGUONC_BASE: &str = "https://phim.nguonc.com/api";
const PHIMAPI_BASE: &str = "https://phimapi.com";

const KV_MYLIST: &str = "netflim_mylist_v1";
const KV_HISTORY: &str = "netflim_history_v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilmSummary {
    pub slug: String,
    pub title: String,
    pub original_title: String,
    pub year: String,
    pub quality: String,
    pub language: String,
    pub current_episode: String,
    pub total_episodes: u32,
    pub duration: String,
    pub synopsis: String,
    pub poster_url: String,
    pub backdrop_url: String,
}

#[derive(Clone, Debug)]
pub struct EpisodeItem {
    pub name: String,
    pub slug: String,
    pub m3u8: String,
    pub embed: String,
}

#[derive(Clone, Debug)]
pub struct ServerGroup {
    pub server_name: String,
    pub is_hls: bool,
    pub items: Vec<EpisodeItem>,
}

#[derive(Clone, Debug)]
pub struct FilmDetail {
    pub summary: FilmSummary,
    pub director: String,
    pub cast: Vec<String>,
    pub genres: Vec<String>,
    pub countries: Vec<String>,
    pub servers: Vec<ServerGroup>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WatchHistoryEntry {
    pub slug: String,
    pub title: String,
    pub poster_url: String,
    #[serde(default)]
    pub backdrop_url: String,
    pub episode_name: String,
    pub server_idx: usize,
    pub episode_idx: usize,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default)]
pub struct BrowseHome {
    pub hero: Option<FilmSummary>,
    pub latest: Vec<FilmSummary>,
    pub top_ten: Vec<FilmSummary>,
    pub series: Vec<FilmSummary>,
    pub movies: Vec<FilmSummary>,
    pub action: Vec<FilmSummary>,
    pub korea: Vec<FilmSummary>,
    pub anime: Vec<FilmSummary>,
}

impl FilmSummary {
    pub fn type_label(&self) -> &'static str {
        let ep = self.current_episode.to_lowercase();
        if self.total_episodes > 1 || ep.contains("tập") || ep.contains("hoàn tất") {
            "PHIM BỘ"
        } else {
            "PHIM LẺ"
        }
    }

    pub fn card_image_url(&self) -> &str {
        if !self.backdrop_url.is_empty() {
            &self.backdrop_url
        } else {
            &self.poster_url
        }
    }
}

struct CacheEntry<T> {
    value: T,
    expires: Instant,
}

static LIST_CACHE: OnceLock<Mutex<HashMap<String, CacheEntry<Vec<FilmSummary>>>>> = OnceLock::new();
static DETAIL_CACHE: OnceLock<Mutex<HashMap<String, CacheEntry<FilmDetail>>>> = OnceLock::new();
static HLS_CACHE: OnceLock<Mutex<HashMap<String, CacheEntry<String>>>> = OnceLock::new();
static PROXY_PORT: OnceLock<u16> = OnceLock::new();

fn http_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build(),
    )
}

fn fetch_json(url: &str) -> Result<Value> {
    let mut resp = http_agent()
        .get(url)
        .header("Accept", "application/json")
        .header("User-Agent", crate::api::http::BROWSER_UA)
        .call()
        .with_context(|| format!("GET {url}"))?;
    let status = resp.status().as_u16();
    let mut text = String::new();
    resp.body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .reader()
        .read_to_string(&mut text)?;
    if status >= 400 {
        return Err(anyhow!("HTTP {status} for {url}"));
    }
    serde_json::from_str(&text).context("invalid JSON")
}

fn clean_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn map_summary(raw: &Value) -> Option<FilmSummary> {
    let slug = str_field(raw, "slug");
    if slug.is_empty() {
        return None;
    }
    let poster = [
        str_field(raw, "thumb_url_webp"),
        str_field(raw, "thumb_url"),
        str_field(raw, "poster_url_webp"),
        str_field(raw, "poster_url"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let backdrop = [
        str_field(raw, "poster_url_webp"),
        str_field(raw, "poster_url"),
        poster.clone(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();

    let year = raw
        .get("year")
        .and_then(|y| y.as_str().map(str::to_string).or_else(|| y.as_u64().map(|n| n.to_string())))
        .unwrap_or_default();
    let total_episodes = raw
        .get("total_episodes")
        .and_then(|t| t.as_u64().or_else(|| t.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(1) as u32;
    let synopsis = {
        let s = clean_html(&str_field(raw, "description"));
        if s.is_empty() {
            "Nội dung đang được cập nhật.".into()
        } else {
            s
        }
    };
    let quality = {
        let q = str_field(raw, "quality");
        if q.is_empty() { "HD".into() } else { q }
    };
    let language = {
        let l = str_field(raw, "language");
        if l.is_empty() { "Vietsub".into() } else { l }
    };

    Some(FilmSummary {
        slug,
        title: str_field(raw, "name"),
        original_title: str_field(raw, "original_name"),
        year,
        quality,
        language,
        current_episode: str_field(raw, "current_episode"),
        total_episodes,
        duration: str_field(raw, "time"),
        synopsis,
        poster_url: poster,
        backdrop_url: backdrop,
    })
}

fn fetch_list_cached(path: &str) -> Result<Vec<FilmSummary>> {
    let cache = LIST_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(entry) = cache.lock().get(path) {
        if Instant::now() < entry.expires {
            return Ok(entry.value.clone());
        }
    }
    let url = format!("{NGUONC_BASE}{path}");
    let json = fetch_json(&url)?;
    let items = json
        .get("items")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(map_summary).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut guard = cache.lock();
    if guard.len() > 80 {
        guard.clear();
    }
    guard.insert(
        path.to_string(),
        CacheEntry {
            value: items.clone(),
            expires: Instant::now() + Duration::from_secs(300),
        },
    );
    Ok(items)
}

pub fn fetch_latest(page: u32) -> Result<Vec<FilmSummary>> {
    fetch_list_cached(&format!("/films/phim-moi-cap-nhat?page={}", page.max(1)))
}

pub fn fetch_category(slug: &str, page: u32) -> Result<Vec<FilmSummary>> {
    let enc: String = url::form_urlencoded::byte_serialize(slug.as_bytes()).collect();
    fetch_list_cached(&format!("/films/danh-sach/{enc}?page={}", page.max(1)))
}

pub fn fetch_genre(slug: &str, page: u32) -> Result<Vec<FilmSummary>> {
    let enc: String = url::form_urlencoded::byte_serialize(slug.as_bytes()).collect();
    fetch_list_cached(&format!("/films/the-loai/{enc}?page={}", page.max(1)))
}

pub fn fetch_country(slug: &str, page: u32) -> Result<Vec<FilmSummary>> {
    let enc: String = url::form_urlencoded::byte_serialize(slug.as_bytes()).collect();
    fetch_list_cached(&format!("/films/quoc-gia/{enc}?page={}", page.max(1)))
}

/// Fetches the multi-row Netflix home page in parallel, matching `web-film`'s `browseService.js`.
pub fn fetch_browse_home() -> Result<BrowseHome> {
    let (latest_res, series_res, movies_res, action_res, korea_res, anime_res) =
        std::thread::scope(|s| {
            let t_latest = s.spawn(|| fetch_latest(1));
            let t_series = s.spawn(|| fetch_category("phim-bo", 1));
            let t_movies = s.spawn(|| fetch_category("phim-le", 1));
            let t_action = s.spawn(|| fetch_genre("hanh-dong", 1));
            let t_korea = s.spawn(|| fetch_country("han-quoc", 1));
            let t_anime = s.spawn(|| fetch_category("hoat-hinh", 1));
            (
                t_latest.join().unwrap_or_else(|_| Err(anyhow!("panic"))),
                t_series.join().unwrap_or_else(|_| Err(anyhow!("panic"))),
                t_movies.join().unwrap_or_else(|_| Err(anyhow!("panic"))),
                t_action.join().unwrap_or_else(|_| Err(anyhow!("panic"))),
                t_korea.join().unwrap_or_else(|_| Err(anyhow!("panic"))),
                t_anime.join().unwrap_or_else(|_| Err(anyhow!("panic"))),
            )
        });

    let latest = latest_res.unwrap_or_default();
    let series = series_res.unwrap_or_default();
    let movies = movies_res.unwrap_or_default();
    let action = action_res.unwrap_or_default();
    let korea = korea_res.unwrap_or_default();
    let anime = anime_res.unwrap_or_default();

    if latest.is_empty() && series.is_empty() && movies.is_empty() {
        return Err(anyhow!("Không kết nối được máy chủ phim NguonC"));
    }

    let hero = latest
        .iter()
        .find(|m| !m.backdrop_url.is_empty())
        .or_else(|| series.first())
        .or_else(|| latest.first())
        .cloned();

    let mut top_ten: Vec<FilmSummary> = Vec::with_capacity(10);
    for item in latest.iter().chain(series.iter()).chain(movies.iter()) {
        if top_ten.len() >= 10 {
            break;
        }
        if !top_ten.iter().any(|x| x.slug == item.slug) {
            top_ten.push(item.clone());
        }
    }

    Ok(BrowseHome {
        hero,
        latest,
        top_ten,
        series,
        movies,
        action,
        korea,
        anime,
    })
}

pub fn search_films(keyword: &str, page: u32) -> Result<Vec<FilmSummary>> {
    let enc: String = url::form_urlencoded::byte_serialize(keyword.trim().as_bytes()).collect();
    fetch_list_cached(&format!("/films/search?keyword={enc}&page={}", page.max(1)))
}

fn extract_cat_group(cat: Option<&Value>, keywords: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let Some(obj) = cat.and_then(|c| c.as_object()) else {
        return out;
    };
    for entry in obj.values() {
        let gname = entry
            .get("group")
            .and_then(|g| g.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or_default()
            .to_lowercase();
        if keywords.iter().any(|k| gname.contains(k)) {
            if let Some(list) = entry.get("list").and_then(|l| l.as_array()) {
                for item in list {
                    if let Some(n) = item.get("name").and_then(|n| n.as_str()) {
                        if !n.is_empty() {
                            out.push(n.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

fn clean_server_label(raw: &str) -> String {
    let s = raw
        .replace("(HLS)", "")
        .replace("(hls)", "")
        .trim_end_matches("#1")
        .trim()
        .to_string();
    if s.is_empty() { "Vietsub".into() } else { s }
}

fn map_phimapi_episodes(episodes: &Value) -> Vec<ServerGroup> {
    let Some(arr) = episodes.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|srv| {
            let name = clean_server_label(&str_field(srv, "server_name"));
            let items: Vec<EpisodeItem> = srv
                .get("server_data")
                .and_then(|d| d.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|ep| {
                            let m3u8 = str_field(ep, "link_m3u8");
                            let embed = str_field(ep, "link_embed");
                            if m3u8.is_empty() && embed.is_empty() {
                                return None;
                            }
                            let ep_name = {
                                let n = str_field(ep, "name");
                                if n.is_empty() { "Full".into() } else { n }
                            };
                            let ep_slug = {
                                let s = str_field(ep, "slug");
                                if s.is_empty() { ep_name.clone() } else { s }
                            };
                            Some(EpisodeItem {
                                name: ep_name,
                                slug: ep_slug,
                                m3u8,
                                embed,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if items.iter().any(|i| !i.m3u8.is_empty()) {
                Some(ServerGroup {
                    server_name: name,
                    is_hls: true,
                    items,
                })
            } else {
                None
            }
        })
        .collect()
}

/// Resolves direct `.m3u8` HLS servers from `phimapi.com` (exact same strategy as `web-film`).
fn resolve_hls_servers(slug: &str, title: &str, original_title: &str) -> Vec<ServerGroup> {
    let enc_slug: String = url::form_urlencoded::byte_serialize(slug.as_bytes()).collect();
    if let Ok(json) = fetch_json(&format!("{PHIMAPI_BASE}/phim/{enc_slug}")) {
        if json.get("status").and_then(|s| s.as_bool()).unwrap_or(false) {
            if let Some(eps) = json.get("episodes") {
                let servers = map_phimapi_episodes(eps);
                if !servers.is_empty() {
                    return servers;
                }
            }
        }
    }

    // Fallback search by title or original title
    for query in [title, original_title] {
        let q = query.trim();
        if q.is_empty() {
            continue;
        }
        let enc_q: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
        if let Ok(res) = fetch_json(&format!("{PHIMAPI_BASE}/v1/api/tim-kiem?keyword={enc_q}&limit=5")) {
            if let Some(items) = res.pointer("/data/items").and_then(|v| v.as_array()) {
                if let Some(matched_slug) = items.first().and_then(|i| i.get("slug")).and_then(|s| s.as_str()) {
                    let enc_m: String = url::form_urlencoded::byte_serialize(matched_slug.as_bytes()).collect();
                    if let Ok(detail) = fetch_json(&format!("{PHIMAPI_BASE}/phim/{enc_m}")) {
                        if let Some(eps) = detail.get("episodes") {
                            let servers = map_phimapi_episodes(eps);
                            if !servers.is_empty() {
                                return servers;
                            }
                        }
                    }
                }
            }
        }
    }
    Vec::new()
}

pub fn fetch_detail(slug: &str) -> Result<FilmDetail> {
    let cache = DETAIL_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(entry) = cache.lock().get(slug) {
        if Instant::now() < entry.expires {
            return Ok(entry.value.clone());
        }
    }

    let enc: String = url::form_urlencoded::byte_serialize(slug.as_bytes()).collect();
    let json = fetch_json(&format!("{NGUONC_BASE}/film/{enc}"))?;
    let raw = json.get("movie").ok_or_else(|| anyhow!("missing movie payload"))?;
    let summary = map_summary(raw).ok_or_else(|| anyhow!("invalid movie summary"))?;

    let genres = extract_cat_group(raw.get("category"), &["thể loại"]);
    let countries = extract_cat_group(raw.get("category"), &["quốc gia"]);
    let director = {
        let d = clean_html(&str_field(raw, "director"));
        if d.is_empty() { "Đang cập nhật".into() } else { d }
    };
    let cast: Vec<String> = str_field(raw, "casts")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    // Prefer direct HLS `.m3u8` servers from PhimAPI so libmpv plays natively without ads
    let mut servers = resolve_hls_servers(&summary.slug, &summary.title, &summary.original_title);

    // Fallback to NguonC embed entries if PhimAPI didn't have HLS
    if servers.is_empty() {
        if let Some(eps) = raw.get("episodes").and_then(|e| e.as_array()) {
            for srv in eps {
                let sname = clean_server_label(&str_field(srv, "server_name"));
                let items: Vec<EpisodeItem> = srv
                    .get("items")
                    .and_then(|i| i.as_array())
                    .map(|list| {
                        list.iter()
                            .filter_map(|ep| {
                                let embed = str_field(ep, "embed");
                                let m3u8 = str_field(ep, "m3u8");
                                if embed.is_empty() && m3u8.is_empty() {
                                    return None;
                                }
                                Some(EpisodeItem {
                                    name: {
                                        let n = str_field(ep, "name");
                                        if n.is_empty() { "Full".into() } else { n }
                                    },
                                    slug: str_field(ep, "slug"),
                                    m3u8,
                                    embed,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !items.is_empty() {
                    let is_hls = items.iter().any(|i| !i.m3u8.is_empty());
                    servers.push(ServerGroup {
                        server_name: sname,
                        is_hls,
                        items,
                    });
                }
            }
        }
    }

    let detail = FilmDetail {
        summary,
        director,
        cast,
        genres,
        countries,
        servers,
    };

    let mut guard = cache.lock();
    if guard.len() > 60 {
        guard.clear();
    }
    guard.insert(
        slug.to_string(),
        CacheEntry {
            value: detail.clone(),
            expires: Instant::now() + Duration::from_secs(900),
        },
    );
    Ok(detail)
}

// ───────────────────────── Local Persistence (SQLite KV) ─────────────────────────

pub fn my_list() -> Vec<FilmSummary> {
    store::kv_get(KV_MYLIST)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn is_in_my_list(slug: &str) -> bool {
    my_list().iter().any(|m| m.slug == slug)
}

pub fn toggle_my_list(film: &FilmSummary) -> bool {
    let mut list = my_list();
    let added = if let Some(pos) = list.iter().position(|m| m.slug == film.slug) {
        list.remove(pos);
        false
    } else {
        list.insert(0, film.clone());
        list.truncate(100);
        true
    };
    if let Ok(json) = serde_json::to_string(&list) {
        store::kv_set(KV_MYLIST, &json);
    }
    added
}

pub fn watch_history() -> Vec<WatchHistoryEntry> {
    store::kv_get(KV_HISTORY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn record_watch(entry: WatchHistoryEntry) {
    let mut list = watch_history();
    list.retain(|e| e.slug != entry.slug);
    list.insert(0, entry);
    list.truncate(30);
    if let Ok(json) = serde_json::to_string(&list) {
        store::kv_set(KV_HISTORY, &json);
    }
}

// ───────────────────────── Local HLS Ad-Filter Proxy ─────────────────────────

fn segment_prefix(uri: &str) -> &str {
    let t = uri.trim();
    match t.rfind('/') {
        Some(idx) if idx > 0 => &t[..=idx],
        _ => "",
    }
}

fn is_ad_block(lines: &[String], block_idx: usize, base_prefix: &str) -> bool {
    if block_idx == 0 {
        return false;
    }
    let segs: Vec<&str> = lines
        .iter()
        .map(String::as_str)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if segs.is_empty() {
        return false;
    }
    // Explicit spliced ad paths (from web-film/backend/src/services/hlsAdFilter.js)
    if segs.iter().any(|s| {
        let low = s.to_ascii_lowercase();
        low.contains("/adjump/")
            || low.contains("/ads/")
            || low.contains("quangcao")
            || low.contains("doubleclick")
            || (low.starts_with("/v") && low.contains("/segment_"))
    }) {
        return true;
    }
    // Preserve convertv9/ transcoded movie chunks
    if segs.iter().any(|s| s.to_ascii_lowercase().starts_with("convertv")) {
        return false;
    }
    // Heuristic for mid-roll ad blocks wrapped in #EXT-X-KEY:METHOD=NONE
    let has_key_none = lines
        .iter()
        .any(|l| l.to_ascii_uppercase().starts_with("#EXT-X-KEY:METHOD=NONE"));
    if has_key_none {
        let total_dur: f64 = lines
            .iter()
            .filter_map(|l| l.strip_prefix("#EXTINF:"))
            .filter_map(|r| r.split(',').next()?.trim().parse::<f64>().ok())
            .sum();
        let first_prefix = segment_prefix(segs[0]);
        if total_dur > 0.0 && total_dur < 95.0 && first_prefix != base_prefix {
            return true;
        }
    }
    false
}

fn resolve_uri(base: &url::Url, rel: &str) -> String {
    base.join(rel).map(|u| u.to_string()).unwrap_or_else(|_| rel.to_string())
}

fn rewrite_uri_attr(line: &str, base: &url::Url, proxy_prefix: Option<&str>) -> String {
    let Some(start) = line.find("URI=\"") else {
        return line.to_string();
    };
    let rest = &line[start + 5..];
    let Some(end) = rest.find('"') else {
        return line.to_string();
    };
    let raw_uri = &rest[..end];
    let abs = resolve_uri(base, raw_uri);
    let final_uri = if let Some(prefix) = proxy_prefix {
        let enc: String = url::form_urlencoded::byte_serialize(abs.as_bytes()).collect();
        format!("{prefix}?url={enc}")
    } else {
        abs
    };
    format!("{}URI=\"{final_uri}\"{}", &line[..start], &rest[end + 1..])
}

fn clean_media_playlist(raw: &str, base: &url::Url) -> String {
    let mut headers = Vec::new();
    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut seen_content = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line == "#EXT-X-ENDLIST" {
            continue;
        }
        if line == "#EXT-X-DISCONTINUITY" {
            seen_content = true;
            blocks.push(Vec::new());
            continue;
        }
        if !seen_content
            && (line.starts_with("#EXTM3U")
                || line.starts_with("#EXT-X-VERSION")
                || line.starts_with("#EXT-X-PLAYLIST-TYPE")
                || line.starts_with("#EXT-X-TARGETDURATION")
                || line.starts_with("#EXT-X-MEDIA-SEQUENCE"))
        {
            headers.push(line.to_string());
            continue;
        }
        seen_content = true;
        if blocks.is_empty() {
            blocks.push(Vec::new());
        }
        blocks.last_mut().unwrap().push(line.to_string());
    }

    let base_prefix = blocks
        .first()
        .and_then(|b| b.iter().find(|l| !l.is_empty() && !l.starts_with('#')))
        .map(|s| segment_prefix(s).to_string())
        .unwrap_or_default();

    let kept: Vec<&Vec<String>> = blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| !b.is_empty() && !is_ad_block(b, *i, &base_prefix))
        .map(|(_, b)| b)
        .collect();

    let mut out = headers;
    for (i, block) in kept.iter().enumerate() {
        if i > 0 {
            out.push("#EXT-X-DISCONTINUITY".into());
        }
        for line in *block {
            if line.starts_with('#') {
                out.push(rewrite_uri_attr(line, base, None));
            } else {
                out.push(resolve_uri(base, line));
            }
        }
    }
    if raw.contains("#EXT-X-ENDLIST") {
        out.push("#EXT-X-ENDLIST".into());
    }
    out.join("\n") + "\n"
}

fn rewrite_master_playlist(raw: &str, base: &url::Url, proxy_prefix: &str) -> String {
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            out.push(rewrite_uri_attr(line, base, Some(proxy_prefix)));
        } else {
            let abs = resolve_uri(base, line);
            let enc: String = url::form_urlencoded::byte_serialize(abs.as_bytes()).collect();
            out.push(format!("{proxy_prefix}?url={enc}"));
        }
    }
    out.join("\n") + "\n"
}

fn fetch_clean_m3u8(raw_url: &str, proxy_prefix: &str) -> Result<String> {
    let parsed = url::Url::parse(raw_url).context("invalid m3u8 url")?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(anyhow!("unsupported scheme"));
    }
    let cache = HLS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(entry) = cache.lock().get(raw_url) {
        if Instant::now() < entry.expires {
            return Ok(entry.value.clone());
        }
    }

    let mut resp = http_agent()
        .get(parsed.as_str())
        .header("Accept", "application/vnd.apple.mpegurl, text/plain, */*")
        .header("User-Agent", crate::api::http::BROWSER_UA)
        .call()?;
    if resp.status().as_u16() >= 400 {
        return Err(anyhow!("upstream HTTP {}", resp.status().as_u16()));
    }
    let mut body = String::new();
    resp.body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .reader()
        .read_to_string(&mut body)?;

    let cleaned = if body.contains("#EXT-X-STREAM-INF") {
        rewrite_master_playlist(&body, &parsed, proxy_prefix)
    } else {
        clean_media_playlist(&body, &parsed)
    };

    let mut guard = cache.lock();
    if guard.len() > 100 {
        guard.clear();
    }
    guard.insert(
        raw_url.to_string(),
        CacheEntry {
            value: cleaned.clone(),
            expires: Instant::now() + Duration::from_secs(600),
        },
    );
    Ok(cleaned)
}

/// Ensures the localhost HLS ad-filter proxy is running and returns a proxied
/// `.m3u8` URL ready for `libmpv`.
pub fn proxied_hls_url(raw_m3u8: &str) -> String {
    let port = *PROXY_PORT.get_or_init(|| {
        let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
            return 0;
        };
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let _ = std::thread::Builder::new()
            .name("netflim-hls-proxy".into())
            .spawn(move || {
                let prefix = format!("http://127.0.0.1:{port}/hls");
                for stream in listener.incoming().flatten() {
                    let p = prefix.clone();
                    std::thread::spawn(move || {
                        let _ = handle_hls_req(stream, &p);
                    });
                }
            });
        port
    });
    if port == 0 {
        return raw_m3u8.to_string();
    }
    let enc: String = url::form_urlencoded::byte_serialize(raw_m3u8.as_bytes()).collect();
    format!("http://127.0.0.1:{port}/hls?url={enc}")
}

fn handle_hls_req(mut stream: TcpStream, proxy_prefix: &str) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    let target = line.split_whitespace().nth(1).unwrap_or_default();
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or_default();
    let raw_url = url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "url")
        .map(|(_, v)| v.into_owned());

    let Some(raw_url) = raw_url else {
        return write!(stream, "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    };

    match fetch_clean_m3u8(&raw_url, proxy_prefix) {
        Ok(body) => write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
        Err(e) => {
            let msg = format!("HLS proxy error: {e}");
            write!(
                stream,
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
                msg.len()
            )
        }
    }
}
