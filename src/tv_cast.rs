//! YouTube TV Cast receiver (YouTube Lounge protocol + SSDP/DIAL discovery).
//!
//! Lets the official YouTube mobile app (iOS & Android) cast directly to MyTube
//! in two ways:
//!   1. **Link with TV code** (YouTube app → Settings → Watch on TV → Link with TV code)
//!      Works on any network via YouTube's Lounge HTTPS API.
//!   2. **Automatic Wi-Fi Cast (DIAL)** (tap the Cast/TV icon in the YouTube app on
//!      the same Wi-Fi network) via SSDP multicast (`239.255.255.250:1900`) + DIAL HTTP.

use crate::player::controller::player;
use crate::store;
use crate::ui::app::{Route, navigate, play_next, play_previous, restore_window};
use crate::ui::toast;
use anyhow::{Context, Result, anyhow};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{AnyWindowHandle, App, Global};
use parking_lot::Mutex;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

const LOUNGE_BASE: &str = "https://www.youtube.com/api/lounge";
const LOUNGE_APP: &str = "lb-v4";
const LOUNGE_UA: &str = "Mozilla/5.0 (SMART-TV; Linux; Tizen 6.5) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/5.0 Chrome/85.0.4183.93 TV Safari/537.36";

const KV_ENABLED: &str = "tv_cast_enabled";
const KV_SCREEN_ID: &str = "tv_cast_screen_id";
const KV_SCREEN_SECRET: &str = "tv_cast_screen_secret";
const KV_DEVICE_ID: &str = "tv_cast_device_id";

const SSDP_MULTICAST_IP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SSDP_PORT: u16 = 1900;

#[derive(Clone, Debug, Default)]
pub(crate) struct TvCastStatus {
    pub running: bool,
    pub pairing_code: Option<String>,
    pub connected_devices: Vec<String>,
    pub dial_active: bool,
    pub screen_name: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct PlaybackSnapshot {
    video_id: Option<String>,
    time: f64,
    duration: f64,
    paused: bool,
    buffering: bool,
    volume: f64,
    muted: bool,
}

#[derive(Debug)]
enum LoungeCommand {
    SetPlaylist {
        video_id: String,
        list_id: Option<String>,
        start_time: Option<f64>,
    },
    Play,
    Pause,
    SeekTo(f64),
    SetVolume(f64),
    Next,
    Previous,
    StopVideo,
    StatusChanged,
    Toast(String),
}

#[derive(Clone, Debug, Default)]
struct CastQueue {
    list_id: Option<String>,
    video_ids: Vec<String>,
    current_index: usize,
    active_video_id: Option<String>,
    ctt: Option<String>,
    playback_speed: String,
    cpn: String,
    switching_from: Option<String>,
    switching_until: Option<Instant>,
}

struct SharedState {
    stopped: AtomicBool,
    refresh_code_req: AtomicBool,
    status: Mutex<TvCastStatus>,
    playback: Mutex<PlaybackSnapshot>,
    cast_queue: Mutex<CastQueue>,
    post_lock: Mutex<()>,
    lounge_token: Mutex<Option<String>>,
    screen_id: String,
    screen_secret: String,
    device_id: String,
    screen_name: String,
    sid: Mutex<Option<String>>,
    gsessionid: Mutex<Option<String>>,
    rid: AtomicU64,
    ofs: AtomicU64,
}

#[derive(Default)]
struct TvCastGlobal(Option<Arc<SharedState>>);
impl Global for TvCastGlobal {}

fn default_screen_name() -> String {
    if cfg!(target_os = "macos") {
        "MyTube (Mac)".into()
    } else if cfg!(windows) {
        "MyTube (Windows)".into()
    } else {
        "MyTube TV".into()
    }
}

fn random_uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub(crate) fn format_pairing_code(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return raw.trim().to_string();
    }
    digits
        .as_bytes()
        .chunks(3)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn status(cx: &App) -> TvCastStatus {
    cx.try_global::<TvCastGlobal>()
        .and_then(|g| g.0.as_ref())
        .map(|s| s.status.lock().clone())
        .unwrap_or_else(|| TvCastStatus {
            screen_name: default_screen_name(),
            ..Default::default()
        })
}

pub(crate) fn auto_start_if_enabled(window: AnyWindowHandle, cx: &mut App) {
    if store::kv_get(KV_ENABLED).as_deref() == Some("true") {
        start(window, cx);
    }
}

pub(crate) fn stop(cx: &mut App) {
    store::kv_set(KV_ENABLED, "false");
    if let Some(state) = cx.try_global::<TvCastGlobal>().and_then(|g| g.0.clone()) {
        state.stopped.store(true, Ordering::Relaxed);
    }
    cx.set_global(TvCastGlobal(None));
    cx.refresh_windows();
}

pub(crate) fn refresh_code(cx: &mut App) {
    if let Some(state) = cx.try_global::<TvCastGlobal>().and_then(|g| g.0.clone()) {
        state.refresh_code_req.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn start(window: AnyWindowHandle, cx: &mut App) {
    if let Some(existing) = cx.try_global::<TvCastGlobal>().and_then(|g| g.0.as_ref()) {
        if !existing.stopped.load(Ordering::Relaxed) {
            return;
        }
    }
    store::kv_set(KV_ENABLED, "true");

    let device_id = store::kv_get(KV_DEVICE_ID).unwrap_or_else(|| {
        let id = random_uuid_v4();
        store::kv_set(KV_DEVICE_ID, &id);
        id
    });
    let screen_id = store::kv_get(KV_SCREEN_ID).unwrap_or_default();
    let screen_secret = store::kv_get(KV_SCREEN_SECRET).unwrap_or_default();
    let screen_name = default_screen_name();

    let state = Arc::new(SharedState {
        stopped: AtomicBool::new(false),
        refresh_code_req: AtomicBool::new(false),
        status: Mutex::new(TvCastStatus {
            running: true,
            pairing_code: None,
            connected_devices: Vec::new(),
            dial_active: false,
            screen_name: screen_name.clone(),
            error: None,
        }),
        playback: Mutex::new(PlaybackSnapshot::default()),
        cast_queue: Mutex::new(CastQueue::default()),
        post_lock: Mutex::new(()),
        lounge_token: Mutex::new(None),
        screen_id,
        screen_secret,
        device_id,
        screen_name,
        sid: Mutex::new(None),
        gsessionid: Mutex::new(None),
        rid: AtomicU64::new(1),
        ofs: AtomicU64::new(0),
    });

    cx.set_global(TvCastGlobal(Some(state.clone())));
    cx.refresh_windows();

    let (tx, mut rx) = mpsc::channel::<LoungeCommand>(32);

    // Background worker: Lounge session + DIAL/SSDP discovery
    let worker_state = state.clone();
    let worker_tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("tv-cast-lounge".into())
        .spawn(move || run_lounge_worker(worker_state, worker_tx));

    // Main-thread command receiver & playback state sync
    let ui_state = state.clone();
    cx.spawn(async move |cx| {
        let mut sync_state = ui_state.clone();
        // Periodically snapshot MyTube player state for Lounge status reporting
        let snap_state = ui_state.clone();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(800)).await;
                if snap_state.stopped.load(Ordering::Relaxed) {
                    break;
                }
                let _ = cx.update(|cx| {
                    let p = player(cx).read(cx);
                    let mut snap = snap_state.playback.lock();
                    snap.video_id = p.video.as_ref().map(|v| v.id.clone());
                    snap.time = p.time;
                    snap.duration = p.duration;
                    snap.paused = p.paused;
                    snap.buffering = p.buffering;
                    snap.volume = p.volume;
                    snap.muted = p.muted;
                });
            }
        })
        .detach();

        while let Some(cmd) = rx.next().await {
            if sync_state.stopped.load(Ordering::Relaxed) {
                break;
            }
            let _ = cx.update(|cx| {
                match cmd {
                    LoungeCommand::StatusChanged => {
                        cx.refresh_windows();
                    }
                    LoungeCommand::Toast(msg) => {
                        toast(cx, msg);
                        cx.refresh_windows();
                    }
                    LoungeCommand::SetPlaylist { video_id, list_id, start_time } => {
                        let _ = window.update(cx, |_, window, cx| {
                            restore_window(window);
                            window.activate_window();
                            navigate(
                                Route::Watch {
                                    id: video_id,
                                    playlist: list_id,
                                    start: start_time,
                                },
                                window,
                                cx,
                            );
                        });
                    }
                    LoungeCommand::Play => {
                        let p = player(cx);
                        p.update(cx, |pl, cx| pl.set_paused(false, cx));
                    }
                    LoungeCommand::Pause => {
                        let p = player(cx);
                        p.update(cx, |pl, cx| pl.set_paused(true, cx));
                    }
                    LoungeCommand::SeekTo(secs) => {
                        let p = player(cx);
                        p.update(cx, |pl, _| pl.seek_to(secs));
                    }
                    LoungeCommand::SetVolume(vol) => {
                        let p = player(cx);
                        p.update(cx, |pl, _| pl.set_volume(vol.clamp(0.0, 100.0)));
                    }
                    LoungeCommand::Next => {
                        let _ = window.update(cx, |_, window, cx| play_next(window, cx));
                    }
                    LoungeCommand::Previous => {
                        let _ = window.update(cx, |_, window, cx| play_previous(window, cx));
                    }
                    LoungeCommand::StopVideo => {
                        let p = player(cx);
                        p.update(cx, |pl, cx| pl.stop(cx));
                    }
                }
            });
            sync_state = ui_state.clone();
        }
    })
    .detach();
}

fn short_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .http_status_as_error(false)
            .build(),
    )
}

fn long_poll_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(65)))
            .timeout_recv_body(Some(Duration::from_secs(65)))
            .http_status_as_error(false)
            .build(),
    )
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn post_form(agent: &ureq::Agent, url: &str, pairs: &[(&str, &str)]) -> Result<(u16, String)> {
    let body = form_encode(pairs);
    let mut resp = agent
        .post(url)
        .header("User-Agent", LOUNGE_UA)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Origin", "https://www.youtube.com")
        .send(body.as_bytes())
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status().as_u16();
    let mut text = String::new();
    resp.body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .reader()
        .read_to_string(&mut text)?;
    Ok((status, text))
}

fn ensure_screen_identity(
    agent: &ureq::Agent,
    existing_id: &str,
    existing_secret: &str,
) -> Result<(String, String)> {
    if !existing_id.is_empty() && !existing_secret.is_empty() {
        return Ok((existing_id.to_string(), existing_secret.to_string()));
    }
    let (status, text) = post_form(
        agent,
        &format!("{LOUNGE_BASE}/pairing/generate_screen_id?enable_screen_id_secret_generation=true"),
        &[],
    )?;
    if status >= 400 {
        return Err(anyhow!("generate_screen_id failed (HTTP {status})"));
    }
    let json: Value = serde_json::from_str(&text).context("invalid generate_screen_id json")?;
    let id = json["screenId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing screenId"))?
        .to_string();
    let secret = json["screenIdSecret"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("missing screenIdSecret"))?
        .to_string();
    store::kv_set(KV_SCREEN_ID, &id);
    store::kv_set(KV_SCREEN_SECRET, &secret);
    Ok((id, secret))
}

fn fetch_lounge_token(agent: &ureq::Agent, screen_id: &str) -> Result<String> {
    let (status, text) = post_form(
        agent,
        &format!("{LOUNGE_BASE}/pairing/get_lounge_token_batch"),
        &[("screen_ids", screen_id)],
    )?;
    if status >= 400 {
        return Err(anyhow!("get_lounge_token_batch failed (HTTP {status})"));
    }
    let json: Value = serde_json::from_str(&text).context("invalid lounge token json")?;
    json["screens"][0]["loungeToken"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("missing loungeToken in response"))
}

fn fetch_pairing_code(
    agent: &ureq::Agent,
    screen_id: &str,
    screen_secret: &str,
    lounge_token: &str,
    screen_name: &str,
) -> Result<String> {
    let (status, text) = post_form(
        agent,
        &format!("{LOUNGE_BASE}/pairing/get_pairing_code?ctx=pair"),
        &[
            ("access_type", "permanent"),
            ("app", LOUNGE_APP),
            ("lounge_token", lounge_token),
            ("screen_id", screen_id),
            ("screenIdSecret", screen_secret),
            ("screen_name", screen_name),
        ],
    )?;
    let code = text.trim().to_string();
    if status >= 400 || code.is_empty() {
        return Err(anyhow!("get_pairing_code failed (HTTP {status})"));
    }
    Ok(format_pairing_code(&code))
}

fn register_dial_pairing_code(
    agent: &ureq::Agent,
    screen_id: &str,
    screen_secret: &str,
    lounge_token: &str,
    screen_name: &str,
    pairing_code: &str,
) -> Result<()> {
    let (status, _) = post_form(
        agent,
        &format!("{LOUNGE_BASE}/pairing/register_pairing_code"),
        &[
            ("access_type", "permanent"),
            ("app", LOUNGE_APP),
            ("lounge_token", lounge_token),
            ("pairing_code", pairing_code),
            ("screen_id", screen_id),
            ("screenIdSecret", screen_secret),
            ("screen_name", screen_name),
        ],
    )?;
    if status >= 400 {
        return Err(anyhow!("register_pairing_code failed (HTTP {status})"));
    }
    Ok(())
}

/// Reads the next BrowserChannel JSON frame from a streaming `BufRead`.
///
/// YouTube's BrowserChannel frames are prefixed with a decimal length line
/// (`<utf16_len>\n<json_array>\n`), where `<utf16_len>` is counted in UTF-16
/// code units (smaller than UTF-8 bytes whenever Vietnamese/Unicode/emoji
/// characters appear, e.g. `"iPhone của Kiên"`). Reading by UTF-8 byte count
/// truncates the JSON and corrupts the stream. Instead, after seeing a length
/// line we read lines until the accumulated JSON array parses cleanly.
fn read_next_bc_chunk<R: BufRead>(reader: &mut R) -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(len) = trimmed.parse::<usize>() {
                    if len == 0 || len > 512 * 1024 {
                        continue;
                    }
                    let mut acc = String::new();
                    while acc.len() < 1024 * 1024 {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                acc.push_str(&line);
                                if let Ok(v) = serde_json::from_str::<Value>(acc.trim()) {
                                    return Some(v);
                                }
                            }
                        }
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(acc.trim()) {
                        return Some(v);
                    }
                } else if trimmed.starts_with('[') {
                    // Fallback if a JSON array appears without a length line
                    let mut acc = line.clone();
                    if let Ok(v) = serde_json::from_str::<Value>(acc.trim()) {
                        return Some(v);
                    }
                    while acc.len() < 1024 * 1024 {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                acc.push_str(&line);
                                if let Ok(v) = serde_json::from_str::<Value>(acc.trim()) {
                                    return Some(v);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Parses YouTube BrowserChannel length-prefixed JSON chunks:
/// `<utf16_len>\n<json_array>\n...`
fn parse_bc_chunks(raw: &str) -> Vec<Value> {
    let mut reader = BufReader::new(raw.as_bytes());
    let mut out = Vec::new();
    while let Some(v) = read_next_bc_chunk(&mut reader) {
        out.push(v);
    }
    out
}

fn bind_lounge_session(
    agent: &ureq::Agent,
    state: &SharedState,
    screen_secret: &str,
    lounge_token: &str,
) -> Result<(String, String, u64)> {
    let rid = state.rid.fetch_add(1, Ordering::Relaxed);
    let qs = form_encode(&[
        ("device", "LOUNGE_SCREEN"),
        ("id", &state.device_id),
        ("name", &state.screen_name),
        ("app", LOUNGE_APP),
        ("theme", "cl"),
        ("capabilities", "que,dsdtr,atp,vsp,mus"),
        ("mdx-version", "3"),
        ("loungeIdToken", lounge_token),
        ("screenIdSecret", screen_secret),
        ("VER", "8"),
        ("v", "2"),
        ("RID", &rid.to_string()),
        ("CVER", "1"),
        ("ui", "1"),
    ]);
    let url = format!("{LOUNGE_BASE}/bc/bind?{qs}");
    let (status, text) = post_form(agent, &url, &[("count", "0")])?;
    if status >= 400 {
        return Err(anyhow!("bc/bind init failed (HTTP {status})"));
    }

    let mut sid = None;
    let mut gsessionid = None;
    let mut last_aid = 0u64;

    for chunk in parse_bc_chunks(&text) {
        if let Some(arr) = chunk.as_array() {
            for entry in arr {
                if let Some(pair) = entry.as_array() {
                    if let Some(aid) = pair.first().and_then(|v| v.as_u64()) {
                        last_aid = last_aid.max(aid);
                    }
                    if let Some(ev) = pair.get(1).and_then(|v| v.as_array()) {
                        match ev.first().and_then(|v| v.as_str()) {
                            Some("c") => {
                                if let Some(s) = ev.get(1).and_then(|v| v.as_str()) {
                                    sid = Some(s.to_string());
                                }
                            }
                            Some("S") => {
                                if let Some(g) = ev.get(1).and_then(|v| v.as_str()) {
                                    gsessionid = Some(g.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    let sid = sid.ok_or_else(|| anyhow!("missing SID from bc/bind"))?;
    let gsessionid = gsessionid.ok_or_else(|| anyhow!("missing gsessionid from bc/bind"))?;
    *state.sid.lock() = Some(sid.clone());
    *state.gsessionid.lock() = Some(gsessionid.clone());
    state.ofs.store(0, Ordering::Relaxed);
    Ok((sid, gsessionid, last_aid))
}

fn random_cpn() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
    let bytes: [u8; 16] = rand::random();
    bytes
        .iter()
        .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
        .collect()
}

fn log_cast(msg: &str) {
    if std::env::var_os("MYTUBE_CAST_LOG").is_none() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/mytube-cast.log")
    {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn send_lounge_event(
    agent: &ureq::Agent,
    state: &SharedState,
    screen_secret: &str,
    lounge_token: &str,
    sid: &str,
    gsessionid: &str,
    event_name: &str,
    params: &[(&str, String)],
) {
    // Serialize BrowserChannel POSTs so ofs & RID arrive strictly in order.
    let _guard = state.post_lock.lock();
    let rid = state.rid.fetch_add(1, Ordering::Relaxed);
    let ofs = state.ofs.fetch_add(1, Ordering::Relaxed);
    let qs = form_encode(&[
        ("device", "LOUNGE_SCREEN"),
        ("id", &state.device_id),
        ("name", &state.screen_name),
        ("app", LOUNGE_APP),
        ("mdx-version", "3"),
        ("loungeIdToken", lounge_token),
        ("screenIdSecret", screen_secret),
        ("VER", "8"),
        ("v", "2"),
        ("SID", sid),
        ("gsessionid", gsessionid),
        ("RID", &rid.to_string()),
        ("CVER", "1"),
    ]);
    let mut form: Vec<(String, String)> = vec![
        ("count".into(), "1".into()),
        ("ofs".into(), ofs.to_string()),
        ("req0__sc".into(), event_name.into()),
    ];
    for (k, v) in params {
        form.push((format!("req0_{k}"), v.clone()));
    }
    let refs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    match post_form(agent, &format!("{LOUNGE_BASE}/bc/bind?{qs}"), &refs) {
        Ok((st, _)) => {
            let extra: String = params
                .iter()
                .filter(|(k, _)| matches!(*k, "videoId" | "state" | "duration" | "currentTime"))
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ");
            log_cast(&format!("OUT {event_name} ofs={ofs} {extra} -> HTTP {st}"));
        }
        Err(e) => log_cast(&format!("OUT {event_name} ofs={ofs} -> ERR {e}")),
    }
}

fn report_now_playing(
    agent: &ureq::Agent,
    state: &SharedState,
    screen_secret: &str,
    lounge_token: &str,
    sid: &str,
    gsessionid: &str,
    include_now_playing: bool,
) {
    let snap = state.playback.lock().clone();
    let q = state.cast_queue.lock().clone();
    let switching = q
        .switching_until
        .map(|t| Instant::now() < t)
        .unwrap_or(false);

    // During a track switch, report the requested video as buffering (state=3)
    // instead of unstarted (-1) so the phone YouTube app keeps the cast session alive.
    let effective_vid = if switching {
        q.active_video_id.clone().or_else(|| snap.video_id.clone())
    } else {
        snap.video_id.clone().or_else(|| q.active_video_id.clone())
    };

    let state_code = if effective_vid.is_none() {
        "-1"
    } else if switching || snap.buffering {
        "3"
    } else if snap.paused {
        "2"
    } else {
        "1"
    };

    let (time_val, dur_val) = if switching && snap.video_id.as_deref() != effective_vid.as_deref() {
        (0.0, 0.0)
    } else {
        (snap.time, snap.duration)
    };

    let cpn = if q.cpn.is_empty() {
        let mut ql = state.cast_queue.lock();
        if ql.cpn.is_empty() {
            ql.cpn = random_cpn();
        }
        ql.cpn.clone()
    } else {
        q.cpn.clone()
    };

    if include_now_playing {
        if let Some(vid) = &effective_vid {
            let mut np_params: Vec<(&str, String)> = vec![
                ("videoId", vid.clone()),
                ("currentTime", format!("{time_val:.1}")),
                ("duration", format!("{dur_val:.1}")),
                ("loadedTime", format!("{dur_val:.1}")),
                ("seekableStartTime", "0".into()),
                ("seekableEndTime", format!("{dur_val:.1}")),
                ("state", state_code.into()),
                ("cpn", cpn.clone()),
            ];
            if let Some(ctt) = &q.ctt {
                np_params.push(("ctt", ctt.clone()));
            }
            if let Some(lid) = &q.list_id {
                np_params.push(("listId", lid.clone()));
                np_params.push(("currentIndex", q.current_index.to_string()));
            }
            send_lounge_event(
                agent,
                state,
                screen_secret,
                lounge_token,
                sid,
                gsessionid,
                "nowPlaying",
                &np_params,
            );
            send_lounge_event(
                agent,
                state,
                screen_secret,
                lounge_token,
                sid,
                gsessionid,
                "onHasPreviousNextChanged",
                &[("hasPrevious", "true".into()), ("hasNext", "true".into())],
            );
        }
    }
    send_lounge_event(
        agent,
        state,
        screen_secret,
        lounge_token,
        sid,
        gsessionid,
        "onStateChange",
        &[
            ("currentTime", format!("{time_val:.1}")),
            ("duration", format!("{dur_val:.1}")),
            ("loadedTime", format!("{dur_val:.1}")),
            ("seekableStartTime", "0".into()),
            ("seekableEndTime", format!("{dur_val:.1}")),
            ("state", state_code.into()),
            ("cpn", cpn),
        ],
    );
}

fn report_volume(
    agent: &ureq::Agent,
    state: &SharedState,
    screen_secret: &str,
    lounge_token: &str,
    sid: &str,
    gsessionid: &str,
) {
    let snap = state.playback.lock().clone();
    send_lounge_event(
        agent,
        state,
        screen_secret,
        lounge_token,
        sid,
        gsessionid,
        "onVolumeChanged",
        &[
            ("volume", format!("{}", snap.volume.round() as i32)),
            ("muted", if snap.muted { "true" } else { "false" }.into()),
        ],
    );
}

fn parse_video_ids(obj: &Value) -> Vec<String> {
    if let Some(s) = obj["videoIds"].as_str() {
        s.split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect()
    } else if let Some(arr) = obj["videoIds"].as_array() {
        arr.iter()
            .filter_map(|v| v.as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    }
}

fn handle_lounge_event(
    event_name: &str,
    payload: Option<&Value>,
    agent: &ureq::Agent,
    state: &SharedState,
    screen_secret: &str,
    lounge_token: &str,
    sid: &str,
    gsessionid: &str,
    tx: &mut mpsc::Sender<LoungeCommand>,
) {
    let summary = payload
        .map(|v| {
            let s = v.to_string();
            let short: String = s.chars().take(240).collect();
            if s.len() > short.len() { format!("{short}...") } else { short }
        })
        .unwrap_or_default();
    log_cast(&format!("IN {event_name} {summary}"));
    match event_name {
        "setPlaylist" | "setVideo" | "updatePlaylist" => {
            if let Some(obj) = payload {
                {
                    let mut st = state.status.lock();
                    if st.connected_devices.is_empty() {
                        st.connected_devices.push("YouTube App".into());
                    }
                }
                let mut video_ids = parse_video_ids(obj);
                let current_index = obj["currentIndex"]
                    .as_str()
                    .and_then(|s| s.parse::<usize>().ok())
                    .or_else(|| obj["currentIndex"].as_u64().map(|n| n as usize))
                    .unwrap_or(0);
                let mut video_id = obj["videoId"].as_str().unwrap_or_default().to_string();
                if video_id.is_empty() {
                    if let Some(id) = video_ids.get(current_index).or_else(|| video_ids.first()) {
                        video_id = id.clone();
                    }
                }
                if !video_id.is_empty() {
                    if video_ids.is_empty() {
                        video_ids.push(video_id.clone());
                    }
                    let idx = video_ids
                        .iter()
                        .position(|id| id == &video_id)
                        .unwrap_or(current_index.min(video_ids.len().saturating_sub(1)));
                    let list_id = obj["listId"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let start_time = obj["currentTime"]
                        .as_str()
                        .and_then(|s| s.parse::<f64>().ok())
                        .or_else(|| obj["currentTime"].as_f64())
                        .filter(|&t| t > 1.0);
                    let ctt = obj["ctt"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    {
                        let mut q = state.cast_queue.lock();
                        if event_name == "setPlaylist" || list_id.is_some() {
                            q.list_id = list_id.clone();
                            q.video_ids = video_ids;
                            q.current_index = idx;
                        }
                        if ctt.is_some() {
                            q.ctt = ctt;
                        }
                        q.switching_from = q.active_video_id.clone();
                        q.active_video_id = Some(video_id.clone());
                        q.cpn = random_cpn();
                        q.switching_until = Some(Instant::now() + Duration::from_secs(6));
                    }
                    let _ = tx.try_send(LoungeCommand::SetPlaylist {
                        video_id,
                        list_id,
                        start_time,
                    });
                    report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, true);
                }
            }
        }
        "addVideo" => {
            if let Some(vid) = payload.and_then(|o| o["videoId"].as_str()).filter(|s| !s.is_empty()) {
                state.cast_queue.lock().video_ids.push(vid.to_string());
            }
        }
        "insertVideo" => {
            if let Some(vid) = payload.and_then(|o| o["videoId"].as_str()).filter(|s| !s.is_empty()) {
                let mut q = state.cast_queue.lock();
                let pos = (q.current_index + 1).min(q.video_ids.len());
                q.video_ids.insert(pos, vid.to_string());
            }
        }
        "removeVideo" => {
            if let Some(vid) = payload.and_then(|o| o["videoId"].as_str()).filter(|s| !s.is_empty()) {
                let mut q = state.cast_queue.lock();
                if let Some(pos) = q.video_ids.iter().position(|id| id == vid) {
                    q.video_ids.remove(pos);
                    if pos < q.current_index {
                        q.current_index = q.current_index.saturating_sub(1);
                    }
                }
            }
        }
        "clearPlaylist" => {
            let mut q = state.cast_queue.lock();
            q.video_ids.clear();
            q.current_index = 0;
            q.list_id = None;
        }
        "play" => {
            let _ = tx.try_send(LoungeCommand::Play);
            report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, false);
        }
        "pause" => {
            let _ = tx.try_send(LoungeCommand::Pause);
            report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, false);
        }
        "seekTo" => {
            if let Some(obj) = payload {
                let new_time = obj["newTime"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| obj["newTime"].as_f64());
                if let Some(t) = new_time {
                    let _ = tx.try_send(LoungeCommand::SeekTo(t));
                }
            }
        }
        "setVolume" => {
            if let Some(obj) = payload {
                let vol = obj["volume"]
                    .as_str()
                    .and_then(|s| s.parse::<f64>().ok())
                    .or_else(|| obj["volume"].as_f64());
                if let Some(v) = vol {
                    let _ = tx.try_send(LoungeCommand::SetVolume(v));
                }
            }
            report_volume(agent, state, screen_secret, lounge_token, sid, gsessionid);
        }
        "getVolume" => {
            report_volume(agent, state, screen_secret, lounge_token, sid, gsessionid);
        }
        "setPlaybackSpeed" => {
            let speed = payload
                .and_then(|o| o["playbackSpeed"].as_str())
                .unwrap_or("1")
                .to_string();
            state.cast_queue.lock().playback_speed = speed.clone();
            send_lounge_event(
                agent,
                state,
                screen_secret,
                lounge_token,
                sid,
                gsessionid,
                "onPlaybackSpeedChanged",
                &[("playbackSpeed", speed)],
            );
        }
        "getPlaybackSpeed" => {
            let speed = {
                let s = state.cast_queue.lock().playback_speed.clone();
                if s.is_empty() { "1".into() } else { s }
            };
            send_lounge_event(
                agent,
                state,
                screen_secret,
                lounge_token,
                sid,
                gsessionid,
                "onPlaybackSpeedChanged",
                &[("playbackSpeed", speed)],
            );
        }
        "next" => {
            let next_from_cast = {
                let mut q = state.cast_queue.lock();
                q.switching_from = q.active_video_id.clone();
                q.switching_until = Some(Instant::now() + Duration::from_secs(6));
                if q.current_index + 1 < q.video_ids.len() {
                    q.current_index += 1;
                    let vid = q.video_ids[q.current_index].clone();
                    q.active_video_id = Some(vid.clone());
                    q.cpn = random_cpn();
                    Some((vid, q.list_id.clone()))
                } else {
                    None
                }
            };
            if let Some((video_id, list_id)) = next_from_cast {
                let _ = tx.try_send(LoungeCommand::SetPlaylist {
                    video_id,
                    list_id,
                    start_time: None,
                });
                report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, true);
            } else {
                let _ = tx.try_send(LoungeCommand::Next);
            }
        }
        "previous" => {
            let prev_from_cast = {
                let mut q = state.cast_queue.lock();
                q.switching_from = q.active_video_id.clone();
                q.switching_until = Some(Instant::now() + Duration::from_secs(6));
                if q.current_index > 0 && q.current_index - 1 < q.video_ids.len() {
                    q.current_index -= 1;
                    let vid = q.video_ids[q.current_index].clone();
                    q.active_video_id = Some(vid.clone());
                    q.cpn = random_cpn();
                    Some((vid, q.list_id.clone()))
                } else {
                    None
                }
            };
            if let Some((video_id, list_id)) = prev_from_cast {
                let _ = tx.try_send(LoungeCommand::SetPlaylist {
                    video_id,
                    list_id,
                    start_time: None,
                });
                report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, true);
            } else {
                let _ = tx.try_send(LoungeCommand::Previous);
            }
        }
        "stopVideo" => {
            {
                let mut q = state.cast_queue.lock();
                q.active_video_id = None;
                q.switching_until = None;
            }
            let _ = tx.try_send(LoungeCommand::StopVideo);
            report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, false);
        }
        "getNowPlaying" => {
            report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, true);
        }
        "remoteConnected" => {
            let name = payload
                .and_then(|o| o["name"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Phone")
                .to_string();
            let added = {
                let mut st = state.status.lock();
                st.connected_devices.retain(|n| n != "YouTube App");
                if !st.connected_devices.contains(&name) {
                    st.connected_devices.push(name.clone());
                    true
                } else {
                    false
                }
            };
            if added {
                let _ = tx.try_send(LoungeCommand::Toast(format!("Connected: {name}")));
            } else {
                let _ = tx.try_send(LoungeCommand::StatusChanged);
            }
            report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, true);
            report_volume(agent, state, screen_secret, lounge_token, sid, gsessionid);
        }
        "remoteDisconnected" => {
            let name = payload
                .and_then(|o| o["name"].as_str())
                .unwrap_or_default();
            {
                let mut st = state.status.lock();
                if !name.is_empty() {
                    st.connected_devices.retain(|n| n != name);
                } else {
                    st.connected_devices.clear();
                }
            }
            let _ = tx.try_send(LoungeCommand::StatusChanged);
        }
        "loungeStatus" => {
            if let Some(obj) = payload {
                let devices_val = obj["devices"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .or_else(|| obj.get("devices").cloned());
                let mut remotes = Vec::new();
                if let Some(list) = devices_val.and_then(|v| v.as_array().cloned()) {
                    for d in list {
                        if d["type"].as_str() == Some("REMOTE_CONTROL") {
                            let name = d["name"].as_str().unwrap_or("Phone").to_string();
                            remotes.push(name);
                        }
                    }
                }
                let prev = {
                    let mut st = state.status.lock();
                    let prev = st.connected_devices.clone();
                    st.connected_devices = remotes.clone();
                    prev
                };
                if remotes.len() > prev.len() {
                    if let Some(added) = remotes.iter().find(|n| !prev.contains(n)) {
                        let _ = tx.try_send(LoungeCommand::Toast(format!("Connected: {added}")));
                    }
                } else {
                    let _ = tx.try_send(LoungeCommand::StatusChanged);
                }
                if !remotes.is_empty() {
                    report_now_playing(agent, state, screen_secret, lounge_token, sid, gsessionid, true);
                }
            }
        }
        _ => {}
    }
}

fn run_lounge_worker(state: Arc<SharedState>, mut tx: mpsc::Sender<LoungeCommand>) {
    let agent = short_agent();
    let poll_agent = long_poll_agent();

    let (screen_id, screen_secret) =
        match ensure_screen_identity(&agent, &state.screen_id, &state.screen_secret) {
            Ok(pair) => pair,
            Err(e) => {
                state.status.lock().error = Some(format!("TV Cast init failed: {e}"));
                let _ = tx.try_send(LoungeCommand::StatusChanged);
                return;
            }
        };

    // Start local DIAL + SSDP discovery server so the YouTube mobile app sees MyTube on Wi-Fi
    let dial_state = state.clone();
    let dial_screen_id = screen_id.clone();
    let dial_screen_secret = screen_secret.clone();
    let dial_tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("tv-cast-dial".into())
        .spawn(move || run_dial_and_ssdp(dial_state, dial_screen_id, dial_screen_secret, dial_tx));

    // Background heartbeat thread: keeps the connected phone's YouTube app synced
    // with current video, playback state, and progress even while long-poll is idle.
    let hb_state = state.clone();
    let hb_secret = screen_secret.clone();
    let _ = std::thread::Builder::new()
        .name("tv-cast-sync".into())
        .spawn(move || {
            let hb_agent = short_agent();
            let mut last_vid: Option<String> = None;
            let mut last_paused: Option<bool> = None;
            let mut last_buffering: Option<bool> = None;
            let mut last_had_dur = false;
            let mut last_report = Instant::now();
            while !hb_state.stopped.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(400));
                if hb_state.status.lock().connected_devices.is_empty() {
                    continue;
                }
                let snap = hb_state.playback.lock().clone();
                // Keep cast_queue synced with MyTube player without clobbering an in-flight switch
                if let Some(vid) = &snap.video_id {
                    let mut q = hb_state.cast_queue.lock();
                    let still_switching = q
                        .switching_until
                        .map(|t| Instant::now() < t)
                        .unwrap_or(false);
                    if still_switching {
                        let reached_target = q.active_video_id.as_deref() == Some(vid.as_str())
                            && q.switching_from.as_deref() != Some(vid.as_str());
                        let moved_off_old = q.switching_from.as_deref() != Some(vid.as_str());
                        if reached_target || (q.active_video_id == q.switching_from && moved_off_old) {
                            if let Some(idx) = q.video_ids.iter().position(|id| id == vid) {
                                q.current_index = idx;
                            } else {
                                q.list_id = None;
                            }
                            q.active_video_id = Some(vid.clone());
                            q.cpn = random_cpn();
                            q.switching_until = None;
                            q.switching_from = None;
                        }
                    } else if q.active_video_id.as_deref() != Some(vid.as_str()) {
                        if let Some(idx) = q.video_ids.iter().position(|id| id == vid) {
                            q.current_index = idx;
                        } else {
                            q.list_id = None;
                        }
                        q.active_video_id = Some(vid.clone());
                        q.cpn = random_cpn();
                        q.switching_until = None;
                        q.switching_from = None;
                    }
                }
                let has_dur = snap.duration > 0.5;
                let vid_changed = last_vid != snap.video_id;
                let pause_changed = last_paused != Some(snap.paused);
                let buf_changed = last_buffering != Some(snap.buffering);
                let dur_ready = !last_had_dur && has_dur;
                if vid_changed
                    || pause_changed
                    || buf_changed
                    || dur_ready
                    || last_report.elapsed() >= Duration::from_secs(5)
                {
                    let token = hb_state.lounge_token.lock().clone();
                    let sid = hb_state.sid.lock().clone();
                    let gsid = hb_state.gsessionid.lock().clone();
                    if let (Some(token), Some(sid), Some(gsid)) = (token, sid, gsid) {
                        report_now_playing(
                            &hb_agent,
                            &hb_state,
                            &hb_secret,
                            &token,
                            &sid,
                            &gsid,
                            vid_changed || dur_ready,
                        );
                        last_vid = snap.video_id;
                        last_paused = Some(snap.paused);
                        last_buffering = Some(snap.buffering);
                        last_had_dur = has_dur;
                        last_report = Instant::now();
                    }
                }
            }
        });

    let mut backoff = Duration::from_secs(2);

    while !state.stopped.load(Ordering::Relaxed) {
        let lounge_token = match fetch_lounge_token(&agent, &screen_id) {
            Ok(t) => {
                *state.lounge_token.lock() = Some(t.clone());
                t
            }
            Err(e) => {
                state.status.lock().error = Some(format!("Lounge token error: {e}"));
                let _ = tx.try_send(LoungeCommand::StatusChanged);
                sleep_interruptible(&state.stopped, backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };

        if let Ok(code) = fetch_pairing_code(
            &agent,
            &screen_id,
            &screen_secret,
            &lounge_token,
            &state.screen_name,
        ) {
            let mut st = state.status.lock();
            st.pairing_code = Some(code);
            st.error = None;
            drop(st);
            let _ = tx.try_send(LoungeCommand::StatusChanged);
        }

        let (sid, gsessionid, mut aid) =
            match bind_lounge_session(&agent, &state, &screen_secret, &lounge_token) {
                Ok(s) => {
                    backoff = Duration::from_secs(2);
                    s
                }
                Err(e) => {
                    state.status.lock().error = Some(format!("Lounge bind error: {e}"));
                    let _ = tx.try_send(LoungeCommand::StatusChanged);
                    sleep_interruptible(&state.stopped, backoff);
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    continue;
                }
            };

        let mut last_state_sync = Instant::now();
        let mut consecutive_poll_errs = 0u32;

        // Long-poll loop — keep the SAME SID/gsessionid across normal timeouts/EOF
        // so connected phones are never kicked off the Lounge session!
        while !state.stopped.load(Ordering::Relaxed) {
            if state.refresh_code_req.swap(false, Ordering::Relaxed) {
                if let Ok(code) = fetch_pairing_code(
                    &agent,
                    &screen_id,
                    &screen_secret,
                    &lounge_token,
                    &state.screen_name,
                ) {
                    state.status.lock().pairing_code = Some(code);
                    let _ = tx.try_send(LoungeCommand::StatusChanged);
                }
            }

            if last_state_sync.elapsed() >= Duration::from_secs(10)
                && !state.status.lock().connected_devices.is_empty()
            {
                report_now_playing(&agent, &state, &screen_secret, &lounge_token, &sid, &gsessionid, false);
                last_state_sync = Instant::now();
            }

            let qs = form_encode(&[
                ("device", "LOUNGE_SCREEN"),
                ("id", &state.device_id),
                ("name", &state.screen_name),
                ("app", LOUNGE_APP),
                ("mdx-version", "3"),
                ("loungeIdToken", &lounge_token),
                ("screenIdSecret", &screen_secret),
                ("VER", "8"),
                ("v", "2"),
                ("RID", "rpc"),
                ("SID", &sid),
                ("CI", "0"),
                ("AID", &aid.to_string()),
                ("TYPE", "xmlhttp"),
                ("gsessionid", &gsessionid),
                ("CVER", "1"),
            ]);
            let url = format!("{LOUNGE_BASE}/bc/bind?{qs}");
            let resp = match poll_agent
                .get(&url)
                .header("User-Agent", LOUNGE_UA)
                .header("Origin", "https://www.youtube.com")
                .call()
            {
                Ok(r) => {
                    consecutive_poll_errs = 0;
                    r
                }
                Err(ureq::Error::Timeout(_)) => {
                    // Normal idle long-poll timeout: stay on the same SID!
                    consecutive_poll_errs = 0;
                    continue;
                }
                Err(_) => {
                    consecutive_poll_errs += 1;
                    if consecutive_poll_errs >= 3 {
                        break;
                    }
                    sleep_interruptible(&state.stopped, Duration::from_secs(1));
                    continue;
                }
            };

            let status_code = resp.status().as_u16();
            if status_code == 400 || status_code == 401 || status_code == 403 || status_code == 410 {
                // Session expired — re-bind
                break;
            }
            if status_code >= 500 {
                sleep_interruptible(&state.stopped, Duration::from_secs(2));
                break;
            }

            let mut reader = BufReader::new(resp.into_body().into_reader());
            while !state.stopped.load(Ordering::Relaxed) {
                let Some(chunk) = read_next_bc_chunk(&mut reader) else {
                    break;
                };
                if let Some(arr) = chunk.as_array() {
                    for entry in arr {
                        if let Some(pair) = entry.as_array() {
                            if let Some(id) = pair.first().and_then(|v| v.as_u64()) {
                                aid = aid.max(id);
                            }
                            if let Some(ev) = pair.get(1).and_then(|v| v.as_array()) {
                                if let Some(name) = ev.first().and_then(|v| v.as_str()) {
                                    handle_lounge_event(
                                        name,
                                        ev.get(1),
                                        &agent,
                                        &state,
                                        &screen_secret,
                                        &lounge_token,
                                        &sid,
                                        &gsessionid,
                                        &mut tx,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn sleep_interruptible(stopped: &AtomicBool, total: Duration) {
    let start = Instant::now();
    while start.elapsed() < total && !stopped.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(150));
    }
}

// ───────────────────────── SSDP + DIAL Discovery ─────────────────────────

fn primary_lan_ipv4() -> Option<Ipv4Addr> {
    let mut addrs: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .ok()?
        .into_iter()
        .filter(|iface| iface.is_oper_up() && !iface.is_p2p())
        .filter_map(|iface| match iface.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(ip),
            _ => None,
        })
        .collect();
    // Prefer 192.168.x.x (home/office Wi-Fi) over 10.x.x.x and 172.16-31.x.x (Docker/VPN)
    addrs.sort_by_key(|ip| match ip.octets() {
        [192, 168, ..] => (0u8, *ip),
        [10, ..] => (1u8, *ip),
        _ => (2u8, *ip),
    });
    addrs.into_iter().next()
}

fn build_device_description_xml(friendly_name: &str, device_id: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?>\r\n\
         <root xmlns=\"urn:schemas-upnp-org:device-1-0\">\r\n\
           <specVersion><major>1</major><minor>0</minor></specVersion>\r\n\
           <device>\r\n\
             <deviceType>urn:dial-multiscreen-org:device:dial:1</deviceType>\r\n\
             <friendlyName>{friendly_name}</friendlyName>\r\n\
             <manufacturer>MyTube</manufacturer>\r\n\
             <modelName>MyTube Desktop</modelName>\r\n\
             <UDN>uuid:{device_id}</UDN>\r\n\
           </device>\r\n\
         </root>"
    )
}

fn build_dial_youtube_xml(screen_id: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\
         <service xmlns=\"urn:dial-multiscreen-org:schemas:dial\" dialVer=\"2.1\">\r\n\
           <name>YouTube</name>\r\n\
           <options allowStop=\"true\"/>\r\n\
           <state>running</state>\r\n\
           <link rel=\"run\" href=\"run\"/>\r\n\
           <additionalData>\r\n\
             <screenId>{screen_id}</screenId>\r\n\
           </additionalData>\r\n\
         </service>"
    )
}

fn build_ssdp_response(location: &str, device_id: &str, st: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\n\
         LOCATION: {location}\r\n\
         CACHE-CONTROL: max-age=1800\r\n\
         EXT:\r\n\
         BOOTID.UPNP.ORG: 1\r\n\
         SERVER: OS/1.0 UPnP/1.1 MyTube/1.0\r\n\
         ST: {st}\r\n\
         USN: uuid:{device_id}::{st}\r\n\r\n"
    )
}

fn run_dial_and_ssdp(
    state: Arc<SharedState>,
    screen_id: String,
    screen_secret: String,
    mut tx: mpsc::Sender<LoungeCommand>,
) {
    let Some(lan_ip) = primary_lan_ipv4() else {
        return;
    };
    let listener = match TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        Ok(l) => l,
        Err(_) => return,
    };
    let Ok(local_addr) = listener.local_addr() else {
        return;
    };
    let dial_port = local_addr.port();
    let _ = listener.set_nonblocking(true);

    // Start SSDP multicast responder on a sibling thread
    let ssdp_state = state.clone();
    let ssdp_location = format!("http://{lan_ip}:{dial_port}/dd.xml");
    let _ = std::thread::Builder::new()
        .name("tv-cast-ssdp".into())
        .spawn(move || run_ssdp_responder(ssdp_state, lan_ip, ssdp_location));

    state.status.lock().dial_active = true;
    let _ = tx.try_send(LoungeCommand::StatusChanged);

    let agent = short_agent();
    let apps_url = format!("http://{lan_ip}:{dial_port}/apps/");

    while !state.stopped.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = handle_dial_http(
                    stream,
                    &agent,
                    &state,
                    &screen_id,
                    &screen_secret,
                    &apps_url,
                    &mut tx,
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(_) => break,
        }
    }
}

fn handle_dial_http(
    mut stream: TcpStream,
    agent: &ureq::Agent,
    state: &SharedState,
    screen_id: &str,
    screen_secret: &str,
    apps_url: &str,
    tx: &mut mpsc::Sender<LoungeCommand>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().split('?').next().unwrap_or_default().to_string();

    let mut content_length = 0usize;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0).min(8192);
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body);
    }

    match (method.as_str(), path.as_str()) {
        ("GET", "/dd.xml") => {
            let xml = build_device_description_xml(&state.screen_name, &state.device_id);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: application/xml; charset=utf-8\r\n\
                 Application-URL: {apps_url}\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n{xml}",
                xml.len()
            )
        }
        ("GET", "/apps/YouTube") => {
            let xml = build_dial_youtube_xml(screen_id);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: application/xml; charset=utf-8\r\n\
                 Access-Control-Allow-Origin: *\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n{xml}",
                xml.len()
            )
        }
        ("POST", "/apps/YouTube") => {
            let body_str = String::from_utf8_lossy(&body);
            let pairing_code = url::form_urlencoded::parse(body_str.as_bytes())
                .find(|(k, _)| k == "pairingCode")
                .map(|(_, v)| v.into_owned());
            if let Some(code) = pairing_code {
                if let Some(token) = state.lounge_token.lock().clone() {
                    let _ = register_dial_pairing_code(
                        agent,
                        screen_id,
                        screen_secret,
                        &token,
                        &state.screen_name,
                        &code,
                    );
                }
            }
            let run_url = format!("{apps_url}YouTube/run");
            write!(
                stream,
                "HTTP/1.1 201 Created\r\n\
                 LOCATION: {run_url}\r\n\
                 Content-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
        }
        ("DELETE", "/apps/YouTube/run") => {
            let _ = tx.try_send(LoungeCommand::StopVideo);
            write!(
                stream,
                "HTTP/1.1 200 OK\r\n\
                 Content-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
        }
        _ => write!(
            stream,
            "HTTP/1.1 404 Not Found\r\n\
             Content-Length: 0\r\n\
             Connection: close\r\n\r\n"
        ),
    }
}

fn run_ssdp_responder(state: Arc<SharedState>, lan_ip: Ipv4Addr, location: String) {
    let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, SSDP_PORT)) else {
        return;
    };
    let _ = sock.join_multicast_v4(&SSDP_MULTICAST_IP, &lan_ip);
    let _ = sock.join_multicast_v4(&SSDP_MULTICAST_IP, &Ipv4Addr::UNSPECIFIED);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));

    let mut buf = [0u8; 2048];
    while !state.stopped.load(Ordering::Relaxed) {
        let Ok((n, peer)) = sock.recv_from(&mut buf) else {
            continue;
        };
        let msg = String::from_utf8_lossy(&buf[..n]);
        if !msg.starts_with("M-SEARCH") {
            continue;
        }
        let lower = msg.to_ascii_lowercase();
        let st = if lower.contains("urn:dial-multiscreen-org:service:dial:1") {
            "urn:dial-multiscreen-org:service:dial:1"
        } else if lower.contains("ssdp:all") || lower.contains("upnp:rootdevice") {
            "urn:dial-multiscreen-org:service:dial:1"
        } else {
            continue;
        };
        let resp = build_ssdp_response(&location, &state.device_id, st);
        let _ = sock.send_to(resp.as_bytes(), peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_12_digit_tv_code_in_groups_of_three() {
        assert_eq!(format_pairing_code("123456789012"), "123 456 789 012");
        assert_eq!(format_pairing_code("123-456-789-012"), "123 456 789 012");
    }

    #[test]
    fn parses_length_prefixed_browserchannel_chunks() {
        let chunk1 = r#"[[0,["c","SID123","",8]],[1,["S","GSID456"]]]"#;
        // Simulate UTF-16 length prefix with Vietnamese Unicode characters (UTF-8 bytes > UTF-16 len)
        let chunk2 = "[[2,[\"remoteConnected\",{\"name\":\"iPhone của Kiên\"}]]\n,[3,[\"setPlaylist\",{\"videoId\":\"dQw4w9WgXcQ\"}]]]";
        let wire = format!(
            "{}\n{}\n{}\n{}\n",
            chunk1.encode_utf16().count(),
            chunk1,
            chunk2.encode_utf16().count(),
            chunk2
        );
        let parsed = parse_bc_chunks(&wire);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0][0][1][1], "SID123");
        assert_eq!(parsed[0][1][1][1], "GSID456");
        assert_eq!(parsed[1][0][1][0], "remoteConnected");
        assert_eq!(parsed[1][0][1][1]["name"], "iPhone của Kiên");
        assert_eq!(parsed[1][1][1][0], "setPlaylist");
        assert_eq!(parsed[1][1][1][1]["videoId"], "dQw4w9WgXcQ");
    }

    #[test]
    fn dial_xml_embeds_screen_id_and_running_state() {
        let xml = build_dial_youtube_xml("scr-abc-123");
        assert!(xml.contains("<state>running</state>"));
        assert!(xml.contains("<screenId>scr-abc-123</screenId>"));
    }

    #[test]
    fn ssdp_response_includes_location_and_dial_st() {
        let resp = build_ssdp_response(
            "http://192.168.1.10:8008/dd.xml",
            "dev-uuid",
            "urn:dial-multiscreen-org:service:dial:1",
        );
        assert!(resp.contains("LOCATION: http://192.168.1.10:8008/dd.xml"));
        assert!(resp.contains("ST: urn:dial-multiscreen-org:service:dial:1"));
    }
}
