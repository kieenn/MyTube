//! Browser sign-in: the YouTube website's own session cookies.
//!
//! The TV sign-in reads the account (feeds, history, likes) and, through the TV
//! client in `streams`, plays videos as the account when a JavaScript runtime is
//! installed. Without one, the website's cookies are the way to report playback
//! the way youtube.com does: the video lands in the account's watch history and
//! the position you stopped at is what other devices resume from.
//!
//! Signing in happens in a real browser (Edge, Chrome, Brave or Chromium) started
//! with its own empty profile. The app reads that profile's youtube.com cookies over
//! the browser's local debugging pipe once sign-in is done, then closes the browser
//! and deletes the profile. Nothing else from the user's browsers is read.
use super::http;
use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

/// Fallback WEB client version if the live one can't be fetched; the account's
/// calls prefer `reporting::web_client_version()`.
pub(super) const WEB_VERSION: &str = "2.20261125.00.00";
const ORIGIN: &str = "https://www.youtube.com";
// Start on youtube.com itself so YouTube sets its initial cookies before redirecting to
// accounts.google.com — jumping straight to ServiceLogin on an empty profile often lands
// on YouTube's "There was an issue signing you into YouTube" error page.
const SIGN_IN_URL: &str = "https://www.youtube.com/signin?action_handle_signin=true&app=desktop&next=https%3A%2F%2Fwww.youtube.com%2F";

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Session {
    cookies: BTreeMap<String, String>,
    account: Option<String>,
    #[serde(default)]
    page_id: Option<String>,
    #[serde(default)]
    history_key: Option<u64>,
    #[serde(skip)]
    identity: Arc<()>,
}

fn session() -> &'static Mutex<Option<Arc<Session>>> {
    static S: OnceLock<Mutex<Option<Arc<Session>>>> = OnceLock::new();
    S.get_or_init(|| {
        let s: Option<Session> = crate::store::kv_get("web_session").and_then(|s| serde_json::from_str(&s).ok());
        let s = s.filter(|s| has_login(&s.cookies)).map(|mut s| {
            if s.history_key.is_none() {
                s.history_key = Some(rand::random());
                save(Some(&s));
            }
            Arc::new(s)
        });
        Mutex::new(s)
    })
}

fn save(s: Option<&Session>) {
    crate::store::kv_set("web_session", &s.map(|s| serde_json::to_string(s).unwrap_or_default()).unwrap_or_default());
}

fn has_login(c: &BTreeMap<String, String>) -> bool {
    (c.contains_key("SAPISID") || c.contains_key("__Secure-3PAPISID")) && (c.contains_key("SID") || c.contains_key("__Secure-3PSID"))
}

/// Whether a browser sign-in is stored (even if temporarily masked by Incognito).
pub fn has_stored_session() -> bool {
    session().lock().is_some()
}

/// The stored browser session's account name (even if temporarily masked by Incognito).
pub fn stored_account_name() -> Option<String> {
    session().lock().as_ref().and_then(|s| s.account.clone())
}

/// Whether the browser sign-in is connected.
pub fn connected() -> bool {
    !crate::incognito::active() && has_stored_session()
}

/// The account name the browser session belongs to.
pub fn account_name() -> Option<String> {
    if crate::incognito::active() {
        return None;
    }
    stored_account_name()
}

/// YouTube answered the stored browser session as signed out (its cookies expired or
/// were rotated): it still looks connected, but history reporting no longer counts (#519).
static EXPIRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Marks the stored browser session as refused by YouTube until it is connected again.
pub fn mark_expired() {
    if has_stored_session() && !EXPIRED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        eprintln!("streamtube: YouTube refused the browser session; it needs to be connected again");
    }
}

/// Whether YouTube refused the stored browser session (see [`mark_expired`]).
pub fn expired() -> bool {
    EXPIRED.load(std::sync::atomic::Ordering::SeqCst) && has_stored_session()
}

/// Whether a signed-in response says YouTube saw no signed-in account.
pub fn logged_out(response: &Value) -> bool {
    response.pointer("/responseContext/mainAppWebResponseContext/loggedOut").and_then(Value::as_bool) == Some(true)
}

pub fn disconnect() {
    let mut s = session().lock();
    *s = None;
    save(None);
    EXPIRED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Stores a set of youtube.com cookies and checks they belong to a signed-in account.
fn connect(cookies: BTreeMap<String, String>, page_id: Option<String>) -> Result<String> {
    if !has_login(&cookies) {
        return Err(anyhow!("These cookies aren't from a signed-in YouTube session."));
    }
    let mut candidate = Session { cookies, page_id, history_key: Some(rand::random()), ..Default::default() };
    let name = fetch_account_name(&candidate).context("YouTube didn't accept the session")?;
    candidate.account = Some(name.clone());
    let mut s = session().lock();
    save(Some(&candidate));
    *s = Some(Arc::new(candidate));
    EXPIRED.store(false, std::sync::atomic::Ordering::SeqCst);
    Ok(name)
}

/// Writes the browser sign-in's youtube.com cookies as a Netscape cookies.txt for
/// yt-dlp, in the private profile folder under a name of its own. The caller
/// deletes it when yt-dlp is done. None when the browser sign-in isn't connected.
pub fn write_cookies_file() -> Option<PathBuf> {
    if crate::incognito::active() {
        return None;
    }
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    let text = {
        let s = session().lock();
        let s = s.as_ref()?;
        let mut t = String::from("# Netscape HTTP Cookie File\n");
        for (k, v) in &s.cookies {
            // domain, include subdomains, path, secure, expiry, name, value
            t.push_str(&format!(".youtube.com\tTRUE\t/\tTRUE\t2147483647\t{k}\t{v}\n"));
        }
        t
    };
    let path = crate::store::data_dir().join(format!("yt-dlp-cookies-{}-{}.txt", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    if opts.open(&path).ok()?.write_all(text.as_bytes()).is_err() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(path)
}

/// Deletes cookie files a crashed run left behind (they hold the sign-in).
pub fn sweep_cookie_files() {
    let Ok(dir) = std::fs::read_dir(crate::store::data_dir()) else { return };
    for e in dir.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        let Some(rest) = name.strip_prefix("yt-dlp-cookies-").filter(|_| name.ends_with(".txt")) else { continue };
        // a file of another window that is still running stays
        let pid = rest.split('-').next().and_then(|p| p.parse::<u32>().ok());
        if pid.is_none_or(|p| p == std::process::id() || !crate::links::process_alive(p)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn cookie_header(session: &Session) -> String {
    session.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
}

fn sha1_hex(s: &str) -> String {
    use sha1::{Digest, Sha1};
    Sha1::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The `Authorization` header youtube.com sends with its API calls.
fn sapisid_auth(session: &Session) -> Option<String> {
    let c = &session.cookies;
    let ts = chrono::Utc::now().timestamp();
    let parts: Vec<String> = [("SAPISIDHASH", "SAPISID"), ("SAPISID1PHASH", "__Secure-1PAPISID"), ("SAPISID3PHASH", "__Secure-3PAPISID")]
        .iter()
        .filter_map(|(scheme, name)| {
            let v = c.get(*name).or_else(|| if *name == "SAPISID" { c.get("__Secure-3PAPISID") } else { None })?;
            Some(format!("{scheme} {ts}_{}", sha1_hex(&format!("{ts} {v} {ORIGIN}"))))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// A call to the YouTube website's API as the signed-in user.
pub(crate) fn session_identity() -> Option<Arc<()>> {
    if crate::incognito::active() {
        return None;
    }
    session().lock().as_ref().map(|connected| connected.identity.clone())
}

pub(crate) fn is_current_session(identity: &Arc<()>) -> bool {
    session_identity().is_some_and(|current| Arc::ptr_eq(&current, identity))
}

pub(crate) fn web_call_for_session(identity: &Arc<()>, endpoint: &str, body: Value) -> Result<Value> {
    if crate::incognito::active() {
        return Err(anyhow!("browser sign-in not connected"));
    }
    let connected = session().lock().clone().filter(|connected| Arc::ptr_eq(&connected.identity, identity))
        .ok_or_else(|| anyhow!("browser session changed"))?;
    web_call_with_session(&connected, endpoint, body)
}

pub fn web_call(endpoint: &str, body: Value) -> Result<Value> {
    let connected = active_session().ok_or_else(|| anyhow!("browser sign-in not connected"))?;
    web_call_with_session(&connected, endpoint, body)
}

fn web_call_with_session(session: &Session, endpoint: &str, mut body: Value) -> Result<Value> {
    let cookie = cookie_header(session);
    let auth = sapisid_auth(session).ok_or_else(|| anyhow!("browser sign-in not connected"))?;
    let st = crate::store::settings_snapshot();
    let cver = reporting::web_client_version();
    body["context"] = json!({ "client": { "clientName": "WEB", "clientVersion": cver, "hl": st.language, "gl": st.region } });
    let mut headers: Vec<(&str, &str)> = vec![
        ("Cookie", &cookie),
        ("Authorization", &auth),
        ("Origin", ORIGIN),
        ("X-Origin", ORIGIN),
        ("Referer", "https://www.youtube.com/"),
        ("X-Goog-AuthUser", "0"),
        ("X-Youtube-Bootstrap-Logged-In", "true"),
        ("X-Youtube-Client-Name", "1"),
        ("X-Youtube-Client-Version", cver),
    ];
    add_page_id(&mut headers, session);
    let (status, v) = http::post_session_json(
        &format!("https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false"), &body, &headers,
    )?;
    if status == 401 || status == 403 {
        return Err(anyhow!("YouTube refused the browser session (HTTP {status}). Connect it again."));
    }
    if !(200..300).contains(&status) {
        return Err(anyhow!("HTTP {status}"));
    }
    anyhow::ensure!(v.is_object(), "invalid YouTube response");
    Ok(v)
}

fn valid_page_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_digit())
}

fn add_page_id<'a>(headers: &mut Vec<(&'static str, &'a str)>, session: &'a Session) {
    if let Some(id) = session.page_id.as_deref().filter(|id| valid_page_id(id)) {
        headers.push(("X-Goog-PageId", id));
    }
}

fn fetch_account_name(session: &Session) -> Result<String> {
    let r = web_call_with_session(session, "account/account_menu", json!({}))?;
    let header = crate::api::json::find(&r, "activeAccountHeaderRenderer").ok_or_else(|| anyhow!("not signed in"))?;
    let name = header.get("accountName").map(crate::api::json::text).filter(|s| !s.is_empty());
    let handle = header.get("channelHandle").map(crate::api::json::text).filter(|s| !s.is_empty());
    name.or(handle).ok_or_else(|| anyhow!("not signed in"))
}

fn active_session() -> Option<Arc<Session>> {
    if crate::incognito::active() {
        return None;
    }
    session().lock().clone()
}

pub(super) fn if_disconnected<T>(f: impl FnOnce() -> T) -> Option<T> {
    let active = session().lock();
    active.is_none().then(f)
}

#[derive(Clone)]
pub(super) struct HistorySession(Arc<Session>);

impl HistorySession {
    pub(super) fn current() -> Option<Self> {
        active_session().map(Self)
    }

    pub(super) fn key(&self) -> u64 {
        self.0.history_key.expect("connected browser session has a history key")
    }

    pub(super) fn if_current<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        if crate::incognito::active() {
            return None;
        }
        let active = session().lock();
        active.as_ref().filter(|s| Arc::ptr_eq(s, &self.0)).map(|_| f())
    }

    pub(super) fn call(&self, endpoint: &str, body: Value) -> Result<Value> {
        anyhow::ensure!(self.if_current(|| ()).is_some(), "YouTube history account changed");
        web_call_with_session(&self.0, endpoint, body)
    }

    pub(super) fn cookie_header(&self) -> String {
        cookie_header(&self.0)
    }
}

/// Regular videos of a page, without the Shorts shelf (its items carry no channel or length).
fn long_videos(p: crate::api::types::Page) -> crate::api::types::Page {
    use crate::api::types::Item;
    let mut seen = std::collections::HashSet::new();
    crate::api::types::Page {
        items: p.items.into_iter().filter(|i| matches!(i, Item::Video(v) if !v.is_short && !v.channel_name.is_empty() && seen.insert(v.id.clone()))).collect(),
        continuation: p.continuation,
    }
}

/// The account's own home feed, the same one youtube.com shows.
pub fn home() -> Result<crate::api::types::Page> {
    let r = web_call("browse", json!({ "browseId": "FEwhat_to_watch" }))?;
    Ok(long_videos(crate::api::innertube::collect_items(&r)))
}

/// Next page of a feed loaded with the browser session.
pub fn browse_continue(token: &str) -> Result<crate::api::types::Page> {
    let r = web_call("browse", json!({ "continuation": token }))?;
    Ok(long_videos(crate::api::innertube::collect_items(&r)))
}

// ───────────── sign-in through a browser ─────────────

/// Identifies a supported Chromium-based browser from an executable path.
#[cfg(any(windows, test))]
fn known_chromium_browser(path: &std::path::Path) -> Option<&'static str> {
    let full = path.to_string_lossy().to_ascii_lowercase();
    let file = full.rsplit(['/', '\\']).next()?;
    match file {
        "brave.exe" | "brave-browser" | "brave" => Some("Brave"),
        "msedge.exe" | "microsoft-edge" | "microsoft-edge-stable" => Some("Microsoft Edge"),
        "vivaldi.exe" | "vivaldi" | "vivaldi-stable" => Some("Vivaldi"),
        "chromium.exe" | "chromium" | "chromium-browser" => Some("Chromium"),
        "chrome.exe" if full.contains("chromium") => Some("Chromium"),
        "chrome.exe" | "google-chrome" | "google-chrome-stable" => Some("Google Chrome"),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
fn desktop_id_to_browser(desktop_id: &str) -> Option<(&'static str, &'static [&'static str])> {
    let id = desktop_id.trim().to_ascii_lowercase();
    if id.contains("brave") {
        Some(("Brave", &["brave-browser", "brave"]))
    } else if id.contains("google-chrome") || id.contains("com.google.chrome") {
        Some(("Google Chrome", &["google-chrome", "google-chrome-stable"]))
    } else if id.contains("chromium") {
        Some(("Chromium", &["chromium", "chromium-browser"]))
    } else if id.contains("edge") {
        Some(("Microsoft Edge", &["microsoft-edge", "microsoft-edge-stable"]))
    } else if id.contains("vivaldi") {
        Some(("Vivaldi", &["vivaldi", "vivaldi-stable"]))
    } else {
        None
    }
}

#[cfg(windows)]
fn default_browser_exe() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocQueryStringW};
    use windows::core::{PCWSTR, PWSTR, w};
    let mut len: u32 = 0;
    // SAFETY: standard Win32 two-call buffer query for the default `https` handler.
    let hr = unsafe { AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, w!("https"), PCWSTR::null(), None, &mut len) };
    if hr.is_err() || len <= 1 || len > 32_768 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            w!("https"),
            PCWSTR::null(),
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if hr.is_err() {
        return None;
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..nul]));
    path.is_file().then_some(path)
}

/// Chromium-based browsers the sign-in can use, preferring the system default when supported.
fn find_browser() -> Option<(String, PathBuf)> {
    #[cfg(windows)]
    {
        if let Some(exe) = default_browser_exe()
            && let Some(name) = known_chromium_browser(&exe)
        {
            return Some((name.to_string(), exe));
        }
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let candidates = [
            ("Google Chrome", format!(r"{pf}\Google\Chrome\Application\chrome.exe")),
            ("Google Chrome", format!(r"{pf86}\Google\Chrome\Application\chrome.exe")),
            ("Google Chrome", format!(r"{local}\Google\Chrome\Application\chrome.exe")),
            ("Microsoft Edge", format!(r"{pf86}\Microsoft\Edge\Application\msedge.exe")),
            ("Microsoft Edge", format!(r"{pf}\Microsoft\Edge\Application\msedge.exe")),
            ("Brave", format!(r"{pf}\BraveSoftware\Brave-Browser\Application\brave.exe")),
            ("Brave", format!(r"{local}\BraveSoftware\Brave-Browser\Application\brave.exe")),
            ("Vivaldi", format!(r"{local}\Vivaldi\Application\vivaldi.exe")),
            ("Vivaldi", format!(r"{pf}\Vivaldi\Application\vivaldi.exe")),
            ("Chromium", format!(r"{local}\Chromium\Application\chrome.exe")),
        ];
        candidates.into_iter().map(|(n, p)| (n.to_string(), PathBuf::from(p))).find(|(_, p)| p.is_file())
    }
    #[cfg(target_os = "macos")]
    {
        let home = dirs::home_dir().unwrap_or_default();
        let apps = [
            ("Google Chrome", "Google Chrome.app/Contents/MacOS/Google Chrome"),
            ("Brave", "Brave Browser.app/Contents/MacOS/Brave Browser"),
            ("Microsoft Edge", "Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
            ("Vivaldi", "Vivaldi.app/Contents/MacOS/Vivaldi"),
            ("Chromium", "Chromium.app/Contents/MacOS/Chromium"),
        ];
        for (name, rel) in apps {
            let sys = PathBuf::from("/Applications").join(rel);
            if sys.is_file() {
                return Some((name.to_string(), sys));
            }
            let user = home.join("Applications").join(rel);
            if user.is_file() {
                return Some((name.to_string(), user));
            }
        }
        None
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let path = std::env::var_os("PATH")?;
        let find_in_path = |bin: &str| {
            std::env::split_paths(&path).map(|dir| dir.join(bin)).find(|p| p.is_file())
        };
        #[cfg(target_os = "linux")]
        if let Ok(out) = std::process::Command::new("xdg-settings").args(["get", "default-web-browser"]).output() {
            if out.status.success() {
                if let Some((name, bins)) = desktop_id_to_browser(&String::from_utf8_lossy(&out.stdout)) {
                    for bin in bins {
                        if let Some(p) = find_in_path(bin) {
                            return Some((name.to_string(), p));
                        }
                    }
                }
            }
        }
        let names = [
            ("Google Chrome", "google-chrome"),
            ("Google Chrome", "google-chrome-stable"),
            ("Chromium", "chromium"),
            ("Chromium", "chromium-browser"),
            ("Brave", "brave-browser"),
            ("Brave", "brave"),
            ("Microsoft Edge", "microsoft-edge"),
            ("Microsoft Edge", "microsoft-edge-stable"),
            ("Vivaldi", "vivaldi"),
            ("Vivaldi", "vivaldi-stable"),
        ];
        for (n, bin) in names {
            if let Some(p) = find_in_path(bin) {
                return Some((n.to_string(), p));
            }
        }
        None
    }
}

/// Name of the browser the sign-in will open, if there is one.
pub fn browser_name() -> Option<String> {
    find_browser().map(|(n, _)| n)
}

/// The sign-in browser's DevTools connection. It runs over a pair of pipes that
/// only this process holds (`--remote-debugging-pipe`), not a loopback port that
/// any local process could connect to and read the fresh Google cookies from.
struct Cdp {
    to_browser: std::io::PipeWriter,
    replies: mpsc::Receiver<Value>,
    next_id: i64,
}

impl Cdp {
    /// Adds the pipe flags to the browser's command line. Call `spawn` on the
    /// command, then `Cdp::started` with what this returns.
    fn attach(cmd: &mut std::process::Command) -> Result<(Self, ChildEnds)> {
        // the browser reads commands from the first pipe and writes replies to the second
        let (browser_in, to_browser) = std::io::pipe()?;
        let (from_browser, browser_out) = std::io::pipe()?;
        cmd.arg("--remote-debugging-pipe");
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::process::CommandExt;
            let (r, w) = (browser_in.as_raw_fd(), browser_out.as_raw_fd());
            unsafe extern "C" {
                fn dup(fd: i32) -> i32;
                fn dup2(from: i32, to: i32) -> i32;
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
            }
            const F_SETFD: i32 = 2;
            // SAFETY: only async-signal-safe calls between fork and exec. Chromium
            // expects its input on fd 3 and its output on fd 4.
            unsafe {
                cmd.pre_exec(move || {
                    let (mut r, mut w) = (r, w);
                    if w == 3 {
                        w = dup(w);
                    }
                    if r == 4 {
                        r = dup(r);
                    }
                    if r < 0 || w < 0 || dup2(r, 3) < 0 || dup2(w, 4) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // dup2 onto the same number keeps close-on-exec; clear it
                    fcntl(3, F_SETFD, 0);
                    fcntl(4, F_SETFD, 0);
                    Ok(())
                });
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
            }
            const HANDLE_FLAG_INHERIT: u32 = 1;
            let (r, w) = (browser_in.as_raw_handle(), browser_out.as_raw_handle());
            // SAFETY: plain Win32 calls on handles this process owns. Only the
            // browser's ends become inheritable; ours stay private.
            unsafe {
                if SetHandleInformation(r, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0
                    || SetHandleInformation(w, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0
                {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
            cmd.arg(format!("--remote-debugging-io-pipes={},{}", r as usize, w as usize));
        }
        let (tx, replies) = mpsc::channel();
        std::thread::Builder::new().name("signin-devtools".into()).spawn(move || {
            use std::io::BufRead;
            let mut reader = std::io::BufReader::new(from_browser);
            let mut buf = Vec::new();
            // messages are JSON, each ended by a NUL byte
            while reader.read_until(0, &mut buf).is_ok_and(|n| n > 0) {
                if buf.last() == Some(&0) {
                    buf.pop();
                }
                if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
                    if tx.send(v).is_err() {
                        break;
                    }
                }
                buf.clear();
            }
        })?;
        Ok((Self { to_browser, replies, next_id: 0 }, ChildEnds(browser_in, browser_out)))
    }

    fn call(&mut self, method: &str) -> Result<Value> {
        self.request(method, json!({}), None)
    }

    fn request(&mut self, method: &str, params: Value, session_id: Option<&str>) -> Result<Value> {
        use std::io::Write;
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session_id) = session_id {
            message["sessionId"] = json!(session_id);
        }
        let mut msg = message.to_string().into_bytes();
        msg.push(0);
        self.to_browser.write_all(&msg)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.checked_duration_since(Instant::now()).ok_or_else(|| anyhow!("devtools: no reply"))?;
            let v = self.replies.recv_timeout(left).map_err(|_| anyhow!("devtools: no reply"))?;
            if v.get("id").and_then(Value::as_i64) == Some(id) {
                anyhow::ensure!(v.get("error").is_none(), "DevTools rejected {method}");
                return Ok(v);
            }
        }
    }

    /// Asks the browser for its cookies.
    fn cookies(&mut self) -> Result<Vec<Value>> {
        let v = self.call("Storage.getCookies").or_else(|_| self.call("Network.getAllCookies"))?;
        Ok(v.pointer("/result/cookies").and_then(Value::as_array).cloned().unwrap_or_default())
    }

    /// The selected channel comes from the YouTube page in this temporary profile.
    fn selected_page_id(&mut self) -> Result<Option<String>> {
        let tabs = self.call("Target.getTargets")?;
        let target = tabs.pointer("/result/targetInfos").and_then(Value::as_array)
            .and_then(|tabs| tabs.iter().find(|tab| {
                tab.get("type").and_then(Value::as_str) == Some("page")
                    && tab.get("url").and_then(Value::as_str).is_some_and(|url| url == ORIGIN || url.starts_with("https://www.youtube.com/"))
            }))
            .and_then(|tab| tab.get("targetId")).and_then(Value::as_str)
            .ok_or_else(|| anyhow!("Waiting for the YouTube page"))?;
        let attached = self.request("Target.attachToTarget", json!({ "targetId": target, "flatten": true }), None)?;
        let target_session = attached.pointer("/result/sessionId").and_then(Value::as_str).ok_or_else(|| anyhow!("YouTube page closed"))?;
        let evaluated = self.request("Runtime.evaluate", json!({
            "expression": "(location.origin === 'https://www.youtube.com' && window.ytcfg?.get('LOGGED_IN') === true) ? (window.ytcfg.get('DELEGATED_SESSION_ID') || '') : null",
            "returnByValue": true,
        }), Some(target_session));
        let _ = self.request("Target.detachFromTarget", json!({ "sessionId": target_session }), None);
        let evaluated = evaluated?;
        let id = evaluated.pointer("/result/result/value").and_then(Value::as_str)
            .ok_or_else(|| anyhow!("Waiting for the signed-in YouTube page"))?;
        anyhow::ensure!(id.is_empty() || valid_page_id(id), "Invalid YouTube page ID");
        Ok((!id.is_empty()).then(|| id.to_string()))
    }

    fn close_browser(&mut self) {
        let _ = self.call("Browser.close");
    }
}

/// The browser's ends of the pipes. Dropped once it has started, so that only the
/// browser holds them.
struct ChildEnds(#[allow(dead_code)] std::io::PipeReader, #[allow(dead_code)] std::io::PipeWriter);

fn youtube_cookies(list: &[Value]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for c in list {
        let domain = c.get("domain").and_then(Value::as_str).unwrap_or("");
        if !(domain == "youtube.com" || domain.ends_with(".youtube.com")) {
            continue;
        }
        if let (Some(n), Some(v)) = (c.get("name").and_then(Value::as_str), c.get("value").and_then(Value::as_str)) {
            out.insert(n.to_string(), v.to_string());
        }
    }
    out
}

/// Opens a browser window for the user to sign in to YouTube and waits until they
/// have. Returns the account name. `cancel` stops waiting and closes the browser.
///
/// Google refuses to sign in a browser that is controlled over DevTools ("This
/// browser or app may not be secure"), so this is done in two steps on the same
/// temporary profile: the user signs in in a plain browser window, and once that
/// window is closed a hidden (headless) copy of the browser reads the cookies and
/// the selected channel over the private DevTools pipes.
pub fn browser_sign_in(cancel: Arc<AtomicBool>, ready: Arc<AtomicBool>, confirmed: Arc<AtomicBool>) -> Result<String> {
    let (_, exe) = find_browser().ok_or_else(|| {
        anyhow!("No supported browser found. Install Google Chrome, Microsoft Edge, Brave, Vivaldi or Chromium, or import a cookies.txt file instead.")
    })?;
    // the profile folder older versions used
    let _ = std::fs::remove_dir_all(crate::store::data_dir().join("signin-browser"));
    let profile = crate::store::data_dir().join(format!("signin-browser-{:016x}", rand::random::<u64>()));
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(&profile)?;
    let result = sign_in_window(&exe, &profile, &cancel, &ready, &confirmed).and_then(|()| read_signed_in_profile(&exe, &profile, &cancel));
    for _ in 0..8 {
        if std::fs::remove_dir_all(&profile).is_ok() || !profile.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let (cookies, page_id) = result?;
    anyhow::ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
    connect(cookies, page_id)
}

fn sign_in_args(profile: &std::path::Path) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-sync".into(),
        "--disable-features=SignInProfileCreation,UnoDesktop".into(),
    ];
    // the window and the headless copy must encrypt cookies with the same key
    #[cfg(target_os = "linux")]
    args.push("--password-store=basic".into());
    #[cfg(target_os = "macos")]
    args.push("--use-mock-keychain".into());
    if let Some(p) = crate::store::proxy_setting() {
        args.push(format!("--proxy-server={}", proxy_without_login(&p)));
    }
    args
}

fn sign_in_command(exe: &std::path::Path, profile: &std::path::Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(sign_in_args(profile));
    cmd
}

#[cfg(target_os = "macos")]
fn macos_app_bundle(exe: &std::path::Path) -> Option<&std::path::Path> {
    let app = exe.parent()?.parent()?.parent()?;
    if app.extension().and_then(|e| e.to_str()) == Some("app") {
        Some(app)
    } else {
        None
    }
}

fn spawn_sign_in_window(exe: &std::path::Path, profile: &std::path::Path) -> Result<std::process::Child> {
    // On macOS, spawning Chrome's inner binary directly while another Chrome instance is
    // already running creates a window that LaunchServices never activates (grey traffic
    // lights, keyboard input blocked). Launching the .app bundle with `open -n -a` starts
    // a properly activated independent instance that accepts typing immediately.
    #[cfg(target_os = "macos")]
    if let Some(app) = macos_app_bundle(exe) {
        let mut cmd = std::process::Command::new("open");
        cmd.arg("-n")
            .arg("-a")
            .arg(app)
            .arg("--args")
            .args(sign_in_args(profile))
            .args(["--new-window", SIGN_IN_URL]);
        return cmd.spawn().context("couldn't start the browser");
    }
    sign_in_command(exe, profile)
        .args(["--new-window", SIGN_IN_URL])
        .spawn()
        .context("couldn't start the browser")
}

/// Chrome refuses a proxy address with a user name and password in it, and asks for
/// them in the window instead (#676). It also doesn't know curl's `socks5h://` and
/// opened no page at all with it (#568); its own `socks5://` already looks names up
/// through the proxy.
fn proxy_without_login(proxy: &str) -> String {
    let proxy = proxy.trim();
    let (scheme, rest) = proxy.split_once("://").map_or(("", proxy), |(s, r)| (s, r));
    let host = rest.split('/').next().unwrap_or(rest);
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "socks" | "socks5h" => "socks5".to_string(),
        "socks4a" => "socks4".to_string(),
        other => other.to_string(),
    };
    if scheme.is_empty() { host.to_string() } else { format!("{scheme}://{host}") }
}

#[cfg(test)]
mod proxy_tests {
    #[test]
    fn the_browser_gets_the_proxy_without_its_login() {
        let f = super::proxy_without_login;
        assert_eq!(f("http://user:p@ss@10.0.0.1:9788"), "http://10.0.0.1:9788");
        assert_eq!(f("socks5://127.0.0.1:1080/"), "socks5://127.0.0.1:1080");
        assert_eq!(f("user:pass@proxy.example:80"), "proxy.example:80");
        assert_eq!(f("socks5h://user:pass@10.0.0.1:1080"), "socks5://10.0.0.1:1080");
        assert_eq!(f("SOCKS4a://10.0.0.1:1080"), "socks4://10.0.0.1:1080");
    }
}

fn profile_in_use(profile: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = profile.join("lockfile");
        if !lock.exists() {
            return false;
        }
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&lock)
            .is_err()
    }
    #[cfg(unix)]
    {
        profile.join("SingletonLock").symlink_metadata().is_ok()
    }
}

/// Step one: a plain browser window, with nothing attached to it, for the user to
/// sign in. Returns once they have signed in and chose the channel (or closed the
/// window after signing in); the window is closed so the browser saves its cookies.
fn sign_in_window(exe: &std::path::Path, profile: &std::path::Path, cancel: &AtomicBool, ready: &AtomicBool, confirmed: &AtomicBool) -> Result<()> {
    let mut child = spawn_sign_in_window(exe, profile)?;
    let started = Instant::now();
    let mut detached = false;
    let result = loop {
        std::thread::sleep(Duration::from_millis(1000));
        if cancel.load(Ordering::Relaxed) {
            break Err(anyhow!("cancelled"));
        }
        if confirmed.load(Ordering::Relaxed) {
            break Ok(());
        }
        let signed_in = profile_has_login(profile);
        // On Windows, Chromium locks Default/Network/Cookies exclusively while running (#348),
        // so fall back to detecting that the empty sign-in profile has reached youtube.com.
        if signed_in || profile_reached_youtube(profile) {
            ready.store(true, Ordering::Relaxed);
        }
        if !detached {
            if let Ok(Some(_)) = child.try_wait() {
                // Some browsers (e.g. macOS `open -n -a`, Edge with Startup Boost, or
                // wrapper launchers) hand off to a background process and exit the initial
                // PID right after opening the window (#436). Wait briefly for the profile
                // lock to appear before assuming the user closed the window.
                if started.elapsed() < Duration::from_secs(6) {
                    let wait_until = Instant::now() + Duration::from_secs(5);
                    while !profile_in_use(profile) && Instant::now() < wait_until && !cancel.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                if profile_in_use(profile) {
                    detached = true;
                    continue;
                }
                // closing the window after signing in is as good as confirming
                break if signed_in || wait_for_profile_login(profile) {
                    Ok(())
                } else {
                    Err(anyhow!("The browser was closed before sign-in finished."))
                };
            }
        } else if !profile_in_use(profile) {
            break if signed_in || wait_for_profile_login(profile) {
                Ok(())
            } else {
                Err(anyhow!("The browser was closed before sign-in finished."))
            };
        }
        if started.elapsed() > Duration::from_secs(20 * 60) {
            break Err(anyhow!("Sign-in timed out."));
        }
    };
    if !detached {
        close_gracefully(&mut child);
        wait_for_profile_release(profile);
    } else if profile_in_use(profile) {
        close_detached_profile(profile);
        wait_for_profile_release(profile);
    }
    // youtube.com can open without a signed-in account, so check the real cookies once the
    // browser has let go of them.
    if result.is_ok() && !profile_in_use(profile) && !wait_for_profile_login(profile) {
        return Err(anyhow!("YouTube opened without a signed-in account. Sign in to Google in the browser window, then try again."));
    }
    result
}

/// Gracefully closes a detached browser instance that was launched for `profile`
/// (e.g. via `open -n -a` on macOS) so it flushes cookies and releases `SingletonLock`.
fn close_detached_profile(profile: &std::path::Path) {
    #[cfg(unix)]
    {
        // Chromium's `SingletonLock` symlink points to `<hostname>-<pid>`. Sending SIGTERM
        // directly to that exact browser PID cleanly closes the window, flushes cookies,
        // and removes `SingletonLock` without touching the user's main Chrome instance.
        if let Ok(target) = std::fs::read_link(profile.join("SingletonLock"))
            && let Some(pid) = target.to_string_lossy().rsplit('-').next()
            && !pid.is_empty()
            && pid.chars().all(|c| c.is_ascii_digit())
        {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", pid])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            return;
        }
        let marker = format!("--user-data-dir={}", profile.display());
        let _ = std::process::Command::new("pkill")
            .args(["-TERM", "-f", "--", &marker])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    let _ = profile;
}

/// Asks the browser to close its windows, as clicking X would, so it writes its
/// cookies to disk; it is killed if it hasn't gone after a few seconds.
fn close_gracefully(child: &mut std::process::Child) {
    if !matches!(child.try_wait(), Ok(Some(_))) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let _ = std::process::Command::new("taskkill")
                .args(["/PID", &child.id().to_string()])
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        #[cfg(unix)]
        {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
    wait_for_browser_exit(child);
}

fn wait_for_browser_exit(child: &mut std::process::Child) {
    for _ in 0..40 {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Waits briefly for Chromium's background/network subprocesses to release the profile
/// lock after the main browser window closes, so cookies are flushed and readable.
fn wait_for_profile_release(profile: &std::path::Path) {
    for _ in 0..65 {
        if !profile_in_use(profile) {
            return;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Retries reading the cookie store briefly after browser exit while the Network Service
/// finishes flushing and unlocking `Default/Network/Cookies`.
fn wait_for_profile_login(profile: &std::path::Path) -> bool {
    for i in 0..15 {
        if profile_has_login(profile) {
            return true;
        }
        if i + 1 < 15 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    false
}

/// Whether the temporary sign-in profile has landed on `https://www.youtube.com/`.
///
/// The browser starts on `accounts.google.com/ServiceLogin` in an empty profile and only
/// navigates to `www.youtube.com` once sign-in redirects there. Unlike `Cookies`, these
/// storage markers remain readable on Windows while the browser is open (#348).
fn profile_reached_youtube(profile: &std::path::Path) -> bool {
    if profile.join("Default/IndexedDB/https_www.youtube.com_0.indexeddb.leveldb").is_dir() {
        return true;
    }
    let sw_dir = profile.join("Default/Service Worker/Database");
    let Ok(entries) = std::fs::read_dir(sw_dir) else { return false };
    const NEEDLE: &[u8] = b"https://www.youtube.com/";
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == "LOCK" {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            continue;
        }
        if let Ok(bytes) = std::fs::read(entry.path())
            && bytes.windows(NEEDLE.len()).any(|w| w == NEEDLE)
        {
            return true;
        }
    }
    false
}

/// Whether the profile's cookie store holds a signed-in YouTube session. Only the
/// cookie names are read; the values stay encrypted on disk.
fn profile_has_login(profile: &std::path::Path) -> bool {
    ["Default/Network/Cookies", "Default/Cookies"].iter().any(|file| {
        let path = profile.join(file);
        if !path.is_file() {
            return false;
        }
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let Ok(db) = rusqlite::Connection::open_with_flags(&path, flags) else { return false };
        let _ = db.busy_timeout(Duration::from_millis(200));
        let Ok(mut query) = db.prepare("SELECT name FROM cookies WHERE host_key IN ('.youtube.com', 'youtube.com', 'www.youtube.com')") else {
            return false;
        };
        let Ok(rows) = query.query_map([], |r| r.get::<_, String>(0)) else { return false };
        let names: Vec<String> = rows.filter_map(Result::ok).collect();
        cookie_names_signed_in(&names)
    })
}

fn cookie_names_signed_in(names: &[String]) -> bool {
    let has = |name: &str| names.iter().any(|n| n == name);
    has("LOGIN_INFO") && (has("SAPISID") || has("__Secure-3PAPISID")) && (has("SID") || has("__Secure-3PSID"))
}

/// Step two: the same profile in a headless browser, which DevTools may control,
/// reads the cookies and the channel the user picked on youtube.com.
fn read_signed_in_profile(exe: &std::path::Path, profile: &std::path::Path, cancel: &AtomicBool) -> Result<(BTreeMap<String, String>, Option<String>)> {
    let mut cmd = sign_in_command(exe, profile);
    cmd.args(["--headless=new", ORIGIN]);
    let (mut cdp, browser_ends) = Cdp::attach(&mut cmd)?;
    let mut child = cmd.spawn().context("couldn't start the browser")?;
    drop(browser_ends);
    let started = Instant::now();
    let mut found: Option<BTreeMap<String, String>> = None;
    let mut last_diag = String::new();
    let result = loop {
        std::thread::sleep(Duration::from_millis(500));
        if cancel.load(Ordering::Relaxed) {
            break Err(anyhow!("cancelled"));
        }
        if let Ok(Some(_)) = child.try_wait() {
            break Err(anyhow!("The browser closed before the sign-in could be read."));
        }
        if found.is_none() {
            match cdp.cookies() {
                Ok(list) => {
                    let cookies = youtube_cookies(&list);
                    if has_login(&cookies) {
                        found = Some(cookies);
                    } else {
                        let names: Vec<&str> = cookies.keys().map(String::as_str).collect();
                        last_diag = format!("youtube cookies: [{}]", names.join(", "));
                    }
                }
                Err(e) => {
                    last_diag = format!("cdp: {e}");
                }
            }
        }
        if let Some(cookies) = &found {
            // the channel picked in the window; the account's default if the page won't say
            match cdp.selected_page_id() {
                Ok(page_id) => break Ok((cookies.clone(), page_id)),
                Err(_) if started.elapsed() > Duration::from_secs(20) => break Ok((cookies.clone(), None)),
                Err(_) => {}
            }
        }
        if started.elapsed() > Duration::from_secs(30) {
            eprintln!("nettube: read_signed_in_profile timed out ({last_diag})");
            break Err(anyhow!(
                "Couldn't read the YouTube sign-in from the browser ({last_diag}). Try again, or import a cookies.txt file instead."
            ));
        }
    };
    cdp.close_browser();
    wait_for_browser_exit(&mut child);
    result
}

#[cfg(test)]
mod sign_in_cookie_tests {
    use std::path::Path;

    #[test]
    fn needs_login_info_and_both_session_cookies() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(super::cookie_names_signed_in(&names(&["LOGIN_INFO", "SAPISID", "SID", "PREF"])));
        assert!(super::cookie_names_signed_in(&names(&["LOGIN_INFO", "__Secure-3PAPISID", "__Secure-3PSID"])));
        assert!(!super::cookie_names_signed_in(&names(&["SAPISID", "SID"])));
        assert!(!super::cookie_names_signed_in(&names(&["LOGIN_INFO", "PREF", "VISITOR_INFO1_LIVE"])));
    }

    #[test]
    fn detects_youtube_navigation_in_profile_markers() {
        let base = std::env::temp_dir().join(format!("st-yt-marker-{}-{:016x}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&base).unwrap();
        assert!(!super::profile_reached_youtube(&base));

        // Service Worker database referencing YouTube
        let sw = base.join("Default/Service Worker/Database");
        std::fs::create_dir_all(&sw).unwrap();
        std::fs::write(sw.join("000003.log"), b"origin: https://accounts.google.com/").unwrap();
        assert!(!super::profile_reached_youtube(&base));
        std::fs::write(sw.join("000004.log"), b"scope: https://www.youtube.com/sw.js").unwrap();
        assert!(super::profile_reached_youtube(&base));
        let _ = std::fs::remove_dir_all(&sw);
        assert!(!super::profile_reached_youtube(&base));

        // IndexedDB directory for www.youtube.com
        std::fs::create_dir_all(base.join("Default/IndexedDB/https_www.youtube.com_0.indexeddb.leveldb")).unwrap();
        assert!(super::profile_reached_youtube(&base));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn reads_signed_in_cookie_names_from_temp_profile() {
        let base = std::env::temp_dir().join(format!("st-cookies-{}-{:016x}", std::process::id(), rand::random::<u64>()));
        let net = base.join("Default/Network");
        std::fs::create_dir_all(&net).unwrap();
        let db = rusqlite::Connection::open(net.join("Cookies")).unwrap();
        db.execute("CREATE TABLE cookies (host_key TEXT, name TEXT)", []).unwrap();
        db.execute("INSERT INTO cookies VALUES ('.youtube.com', 'PREF')", []).unwrap();
        assert!(!super::profile_has_login(&base));
        db.execute("INSERT INTO cookies VALUES ('.youtube.com', 'LOGIN_INFO')", []).unwrap();
        db.execute("INSERT INTO cookies VALUES ('.youtube.com', '__Secure-3PAPISID')", []).unwrap();
        db.execute("INSERT INTO cookies VALUES ('.youtube.com', '__Secure-3PSID')", []).unwrap();
        drop(db);
        assert!(super::profile_has_login(&base));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn identifies_supported_chromium_browsers_only() {
        assert_eq!(super::known_chromium_browser(Path::new(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe")), Some("Brave"));
        assert_eq!(super::known_chromium_browser(Path::new(r"C:\Program Files\Google\Chrome\Application\chrome.exe")), Some("Google Chrome"));
        assert_eq!(super::known_chromium_browser(Path::new(r"C:\Users\me\AppData\Local\Chromium\Application\chrome.exe")), Some("Chromium"));
        assert_eq!(super::known_chromium_browser(Path::new(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe")), Some("Microsoft Edge"));
        assert_eq!(super::known_chromium_browser(Path::new(r"C:\Users\me\AppData\Local\Vivaldi\Application\vivaldi.exe")), Some("Vivaldi"));
        assert_eq!(super::known_chromium_browser(Path::new(r"C:\Program Files\Mozilla Firefox\firefox.exe")), None);
        assert_eq!(super::desktop_id_to_browser("brave-browser.desktop").map(|(n, _)| n), Some("Brave"));
        assert_eq!(super::desktop_id_to_browser("firefox.desktop"), None);
    }
}

/// Reads a Netscape-format cookies.txt (as saved by "Get cookies.txt" style
/// browser extensions) and connects with its youtube.com cookies.
pub fn import_cookies_txt(path: &std::path::Path) -> Result<String> {
    let text = std::fs::read_to_string(path)?;
    let mut cookies = BTreeMap::new();
    for line in text.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 7 {
            continue;
        }
        let domain = f[0].trim_start_matches('.');
        if domain == "youtube.com" || domain.ends_with(".youtube.com") {
            cookies.insert(f[5].to_string(), f[6].trim_end_matches('\r').to_string());
        }
    }
    if cookies.is_empty() {
        return Err(anyhow!("No youtube.com cookies in that file."));
    }
    connect(cookies, None)
}

/// An installed browser profile that NetTube can import a YouTube session from in 1 click
/// (without opening a separate guest browser window or re-typing Google passwords/2FA).
#[derive(Clone, Debug)]
pub struct BrowserProfile {
    pub browser: String,
    pub label: String,
    pub email: Option<String>,
    pub cookies_path: PathBuf,
    /// macOS Keychain service name (e.g. `"Chrome Safe Storage"`), or `None` for Firefox.
    pub keychain_service: Option<String>,
}

/// Lists installed browser profiles that have a YouTube cookie store on this machine.
pub fn list_browser_profiles() -> Vec<BrowserProfile> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
            return out;
        };
        let app_support = home.join("Library/Application Support");
        let chromium_browsers = [
            ("Google Chrome", "Google/Chrome", "Chrome Safe Storage"),
            ("Brave", "BraveSoftware/Brave-Browser", "Brave Safe Storage"),
            ("Microsoft Edge", "Microsoft Edge", "Microsoft Edge Safe Storage"),
            ("Vivaldi", "Vivaldi", "Vivaldi Safe Storage"),
            ("Arc", "Arc/User Data", "Arc Safe Storage"),
            ("Chromium", "Chromium", "Chromium Safe Storage"),
        ];
        for (browser, rel, service) in chromium_browsers {
            let root = app_support.join(rel);
            if !root.is_dir() {
                continue;
            }
            let mut entries: Vec<(String, String, Option<String>)> = Vec::new();
            if let Ok(text) = std::fs::read_to_string(root.join("Local State"))
                && let Ok(v) = serde_json::from_str::<Value>(&text)
                && let Some(cache) = v.pointer("/profile/info_cache").and_then(Value::as_object)
            {
                for (dir_name, info) in cache {
                    let name = info
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(dir_name)
                        .to_string();
                    let email = info
                        .get("user_name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    entries.push((dir_name.clone(), name, email));
                }
            }
            if entries.is_empty() && root.join("Default/Cookies").is_file() {
                entries.push(("Default".into(), "Default".into(), None));
            }
            entries.sort_by(|a, b| {
                let a_def = a.0 != "Default";
                let b_def = b.0 != "Default";
                a_def.cmp(&b_def).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            });
            for (dir_name, label, email) in entries {
                let cookies_path = root.join(&dir_name).join("Cookies");
                if cookies_path.is_file() {
                    out.push(BrowserProfile {
                        browser: browser.into(),
                        label,
                        email,
                        cookies_path,
                        keychain_service: Some(service.into()),
                    });
                }
            }
        }
        // Firefox on macOS (unencrypted cookies.sqlite)
        let ff_root = app_support.join("Firefox/Profiles");
        if let Ok(rd) = std::fs::read_dir(&ff_root) {
            for entry in rd.flatten() {
                let cookies_path = entry.path().join("cookies.sqlite");
                if cookies_path.is_file() {
                    let raw = entry.file_name().to_string_lossy().to_string();
                    let label = raw.split_once('.').map(|(_, n)| n).unwrap_or(&raw).to_string();
                    out.push(BrowserProfile {
                        browser: "Firefox".into(),
                        label,
                        email: None,
                        cookies_path,
                        keychain_service: None,
                    });
                }
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            let ff_root = appdata.join(r"Mozilla\Firefox\Profiles");
            if let Ok(rd) = std::fs::read_dir(&ff_root) {
                for entry in rd.flatten() {
                    let cookies_path = entry.path().join("cookies.sqlite");
                    if cookies_path.is_file() {
                        let raw = entry.file_name().to_string_lossy().to_string();
                        let label = raw.split_once('.').map(|(_, n)| n).unwrap_or(&raw).to_string();
                        out.push(BrowserProfile {
                            browser: "Firefox".into(),
                            label,
                            email: None,
                            cookies_path,
                            keychain_service: None,
                        });
                    }
                }
            }
        }
    }
    out
}

/// Copies a browser's SQLite cookie DB (plus any `-wal`/`-shm` sidecars) into a temp
/// directory so reading never locks or interferes with a running browser.
fn copy_sqlite_to_temp(src: &std::path::Path) -> Result<(PathBuf, PathBuf)> {
    let dir = std::env::temp_dir().join(format!("nettube-cookies-{}-{:016x}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&dir)?;
    let file_name = src.file_name().ok_or_else(|| anyhow!("invalid cookies path"))?;
    let dst = dir.join(file_name);
    std::fs::copy(src, &dst).context("couldn't copy browser cookie store")?;
    for suffix in ["-wal", "-shm"] {
        let mut s = src.as_os_str().to_os_string();
        s.push(suffix);
        let sidecar = PathBuf::from(s);
        if sidecar.is_file() {
            let mut d = dst.as_os_str().to_os_string();
            d.push(suffix);
            let _ = std::fs::copy(&sidecar, PathBuf::from(d));
        }
    }
    Ok((dir, dst))
}

#[cfg(target_os = "macos")]
fn macos_decrypt_chromium_cookie(key: &[u8; 16], encrypted: &[u8], meta_version: i64) -> Option<String> {
    if encrypted.len() <= 3 || &encrypted[..3] != b"v10" {
        return None;
    }
    let ciphertext = &encrypted[3..];
    if ciphertext.is_empty() {
        return None;
    }
    unsafe extern "C" {
        fn CCCrypt(
            op: u32,
            alg: u32,
            options: u32,
            key: *const u8,
            key_len: usize,
            iv: *const u8,
            data_in: *const u8,
            data_in_len: usize,
            data_out: *mut u8,
            data_out_avail: usize,
            data_out_moved: *mut usize,
        ) -> i32;
    }
    const K_CC_DECRYPT: u32 = 1;
    const K_CC_ALG_AES128: u32 = 0;
    const K_CC_OPT_PKCS7: u32 = 1;
    let iv = [b' '; 16];
    let mut out = vec![0u8; ciphertext.len() + 16];
    let mut moved: usize = 0;
    let status = unsafe {
        CCCrypt(
            K_CC_DECRYPT,
            K_CC_ALG_AES128,
            K_CC_OPT_PKCS7,
            key.as_ptr(),
            key.len(),
            iv.as_ptr(),
            ciphertext.as_ptr(),
            ciphertext.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut moved,
        )
    };
    if status != 0 || moved == 0 {
        return None;
    }
    out.truncate(moved);
    // Chrome 130+ (cookie DB schema version >= 24) prepends a 32-byte SHA-256 hash of host_key.
    let slice = if meta_version >= 24 && out.len() >= 32 { &out[32..] } else { &out[..] };
    std::str::from_utf8(slice).ok().map(str::to_string)
}

#[cfg(target_os = "macos")]
fn macos_chromium_key(service: &str) -> Result<[u8; 16]> {
    let out = std::process::Command::new("security")
        .args(["find-generic-password", "-w", "-s", service])
        .output()
        .context("couldn't query macOS Keychain")?;
    if !out.status.success() {
        return Err(anyhow!(
            "Không thể đọc khóa '{}' từ macOS Keychain (bạn cần bấm Cho phép / Allow trên hộp thoại macOS).",
            service
        ));
    }
    let password = String::from_utf8_lossy(&out.stdout).trim_end_matches(&['\r', '\n'][..]).to_string();
    unsafe extern "C" {
        fn CCKeyDerivationPBKDF(
            algorithm: u32,
            password: *const u8,
            password_len: usize,
            salt: *const u8,
            salt_len: usize,
            prf: u32,
            rounds: u32,
            derived_key: *mut u8,
            derived_key_len: usize,
        ) -> i32;
    }
    const K_CC_PBKDF2: u32 = 2;
    const K_CC_PRF_HMAC_SHA1: u32 = 1;
    let salt = b"saltysalt";
    let mut key = [0u8; 16];
    let status = unsafe {
        CCKeyDerivationPBKDF(
            K_CC_PBKDF2,
            password.as_ptr(),
            password.len(),
            salt.as_ptr(),
            salt.len(),
            K_CC_PRF_HMAC_SHA1,
            1003,
            key.as_mut_ptr(),
            key.len(),
        )
    };
    anyhow::ensure!(status == 0, "macOS PBKDF2 key derivation failed");
    Ok(key)
}

/// Imports youtube.com cookies from an existing browser profile in 1 click.
pub fn import_from_browser_profile(profile: &BrowserProfile) -> Result<String> {
    let (tmp_dir, db_path) = copy_sqlite_to_temp(&profile.cookies_path)?;
    let res = (|| -> Result<BTreeMap<String, String>> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = rusqlite::Connection::open_with_flags(&db_path, flags).context("couldn't open copied cookie store")?;
        let mut cookies = BTreeMap::new();
        if let Some(service) = &profile.keychain_service {
            #[cfg(target_os = "macos")]
            {
                let key = macos_chromium_key(service)?;
                let meta_version: i64 = db
                    .query_row("SELECT value FROM meta WHERE key = 'version'", [], |r| r.get::<_, String>(0))
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let mut stmt = db.prepare(
                    "SELECT name, value, encrypted_value FROM cookies WHERE host_key IN ('.youtube.com', 'youtube.com', 'www.youtube.com')",
                )?;
                let rows = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1).unwrap_or_default(),
                        r.get::<_, Vec<u8>>(2).unwrap_or_default(),
                    ))
                })?;
                for row in rows.flatten() {
                    let (name, plain, enc) = row;
                    let val = if !plain.is_empty() {
                        Some(plain)
                    } else {
                        macos_decrypt_chromium_cookie(&key, &enc, meta_version)
                    };
                    if let Some(v) = val.filter(|v| !v.is_empty()) {
                        cookies.insert(name, v);
                    }
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = service;
                return Err(anyhow!("Direct Chromium cookie import is only supported on macOS."));
            }
        } else {
            let mut stmt = db.prepare(
                "SELECT name, value FROM moz_cookies WHERE host IN ('.youtube.com', 'youtube.com', 'www.youtube.com')",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for (name, val) in rows.flatten() {
                if !val.is_empty() {
                    cookies.insert(name, val);
                }
            }
        }
        Ok(cookies)
    })();
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let cookies = res?;
    if !has_login(&cookies) {
        return Err(anyhow!(
            "Profile '{}' chưa đăng nhập YouTube. Hãy chọn profile khác đã đăng nhập youtube.com.",
            profile.label
        ));
    }
    connect(cookies, None)
}

#[cfg(test)]
mod page_id_tests {
    use super::*;
    #[test]
    fn devtools_uses_the_youtube_tab_and_keeps_its_page_id() {
        use std::io::{BufRead, BufReader};

        let (input, output) = std::io::pipe().unwrap();
        let (send, replies) = mpsc::channel();
        let mut cdp = Cdp { to_browser: output, replies, next_id: 0 };
        let browser = std::thread::spawn(move || {
            let mut reader = BufReader::new(input);
            for step in 0..4 {
                let mut bytes = Vec::new();
                reader.read_until(0, &mut bytes).unwrap();
                assert_eq!(bytes.pop(), Some(0));
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                let result = match step {
                    0 => {
                        assert_eq!(request["method"], "Target.getTargets");
                        json!({"targetInfos": [
                            {"type": "page", "url": "https://www.youtube.com.example.org/", "targetId": "unrelated"},
                            {"type": "page", "url": "https://www.youtube.com/", "targetId": "youtube"}
                        ]})
                    }
                    1 => {
                        assert_eq!(request["params"]["targetId"], "youtube");
                        json!({"sessionId": "tube-tab"})
                    }
                    2 => {
                        assert_eq!(request["sessionId"], "tube-tab");
                        let expression = request["params"]["expression"].as_str().unwrap();
                        assert!(expression.contains("DELEGATED_SESSION_ID"));
                        json!({"result": { "value": "12345678901234567890" }})
                    }
                    _ => {
                        assert_eq!(request["method"], "Target.detachFromTarget");
                        json!({})
                    }
                };
                send.send(json!({"id": request["id"], "result": result})).unwrap();
            }
        });
        let page_id = cdp.selected_page_id().unwrap();
        let connected = Session { page_id, ..Default::default() };
        let mut headers = Vec::new();
        add_page_id(&mut headers, &connected);
        assert_eq!(headers, vec![("X-Goog-PageId", "12345678901234567890")]);
        browser.join().unwrap();
    }

    #[::core::prelude::v1::test]
    fn old_session_without_a_page_id_remains_valid() {
        let old: Session = serde_json::from_value(json!({"cookies": {}, "account": "Test"})).unwrap();
        let mut headers = Vec::new();
        add_page_id(&mut headers, &old);
        assert!(headers.is_empty());
    }
}
pub(in crate::api) mod reporting;
pub use reporting::{PlaybackReport, pending_reports};

#[cfg(test)]
mod devtools_pipe_tests {
    /// Starts the real browser (headless) and talks to it over the private pipes.
    #[test]
    #[ignore = "needs Chrome, Edge, Brave or Chromium installed"]
    fn talks_to_the_browser_over_pipes() {
        let (_, exe) = super::find_browser().expect("a browser");
        let profile = std::env::temp_dir().join(format!("st-cdp-test-{}", std::process::id()));
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg(format!("--user-data-dir={}", profile.display()))
            .args(["--headless=new", "--no-first-run", "--no-default-browser-check", "about:blank"]);
        let (mut cdp, ends) = super::Cdp::attach(&mut cmd).unwrap();
        let mut child = cmd.spawn().unwrap();
        drop(ends);
        let mut ok = None;
        for _ in 0..20 {
            if let Ok(c) = cdp.cookies() {
                ok = Some(c);
                break;
            }
        }
        cdp.close_browser();
        std::thread::sleep(std::time::Duration::from_secs(1));
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&profile);
        assert!(ok.is_some(), "no reply over the DevTools pipe");
    }
}
