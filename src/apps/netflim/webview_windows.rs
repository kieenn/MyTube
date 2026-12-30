//! Native Windows Edge `WebView2` host (via `wry`) for NETFLIM (`https://netflim.vercel.app`).
//!
//! Renders the live `kieenn/web-film` web app directly inside NetTube's window
//! with 100% original UI, CSS gradients, seasonal/Tết animations, hover dock
//! effects, Watch Party, persistent login, and 1-click default-browser Google OAuth.

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::num::NonZeroIsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, WebContext, WebView, WebViewBuilder};

const NETFLIM_URL: &str = "https://netflim.vercel.app";

/// Lightweight wrapper around a Win32 `HWND` implementing `HasWindowHandle` so
/// `WebViewBuilder::build_as_child` can run on the main STA thread *outside* any
/// `gpui::App` borrow (preventing GPUI `AppCell` re-entrancy panics while
/// WebView2 pumps its nested Win32 creation message loop).
struct RawHwnd(NonZeroIsize);

impl HasWindowHandle for RawHwnd {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let h = Win32WindowHandle::new(self.0);
        // SAFETY: `self.0` is the live parent Win32 HWND obtained from GPUI's window.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(h)) })
    }
}

struct WinWebViewHost {
    webview: WebView,
    _context: WebContext,
    hwnd: isize,
    visible: bool,
    last_bounds: (f64, f64, f64, f64),
}

thread_local! {
    static HOST: RefCell<Option<WinWebViewHost>> = const { RefCell::new(None) };
    /// Guards against Win32 nested message-loop re-entrancy while WebView2 COM
    /// calls (`build_as_child`, `set_visible`, `set_bounds`, `evaluate_script`) run.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static CREATE_QUEUED: Cell<bool> = const { Cell::new(false) };
}

static PENDING_OAUTH_URL: Mutex<Option<String>> = Mutex::new(None);
static HAS_PENDING_OAUTH: AtomicBool = AtomicBool::new(false);

fn hwnd_of(window: &gpui_kit::Window) -> Option<isize> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

fn webview_data_dir() -> std::path::PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("NetTube")
        .join("webview2")
}

/// Schedules creation on the foreground (main STA) executor *outside* any GPUI
/// `App`/`Window` borrow so WebView2's nested Win32 message loop can never panic
/// GPUI's `AppCell`, or syncs bounds/visibility on an existing host.
pub fn show_and_sync(window: &mut gpui_kit::Window, cx: &mut gpui_kit::App, top_inset: f64) {
    if BUSY.with(|b| b.get()) {
        return;
    }
    let Some(hwnd) = hwnd_of(window) else {
        return;
    };
    let vp = window.viewport_size();
    let w = (f32::from(vp.width) as f64).max(1.0);
    let h = ((f32::from(vp.height) as f64) - top_inset).max(1.0);
    let bounds_tuple = (0.0, top_inset, w, h);

    let needs_create = HOST.with(|cell| {
        let Ok(slot) = cell.try_borrow() else {
            return false;
        };
        match slot.as_ref() {
            None => true,
            Some(host) => host.hwnd != hwnd,
        }
    });

    if needs_create {
        if CREATE_QUEUED.with(|q| q.replace(true)) {
            return;
        }
        cx.spawn(async move |cx| {
            // Wait one tick so the current WM_PAINT / draw_window finishes completely
            // and unwinds before WebView2 pumps its Win32 COM initialization loop.
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            CREATE_QUEUED.with(|q| q.set(false));

            // Check active app & release AppCell borrow BEFORE calling build_as_child!
            let still_netflim =
                cx.update(|cx| crate::apps::active_app(cx) == crate::apps::AppId::Netflim);
            if !still_netflim {
                return;
            }

            create_host_raw(hwnd, top_inset, w, h);
            let _ = cx.update(|cx| cx.refresh_windows());
        })
        .detach();
        return;
    }

    // Sync existing host without holding RefCell across WebView2 COM calls.
    let pending_oauth = if HAS_PENDING_OAUTH.swap(false, Ordering::AcqRel) {
        PENDING_OAUTH_URL
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    } else {
        None
    };

    BUSY.with(|b| b.set(true));
    HOST.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(host) = slot.as_mut() {
                if let Some(oauth_url) = pending_oauth {
                    let _ = host.webview.load_url(&oauth_url);
                }

                if (host.last_bounds.0 - bounds_tuple.0).abs() > 0.5
                    || (host.last_bounds.1 - bounds_tuple.1).abs() > 0.5
                    || (host.last_bounds.2 - bounds_tuple.2).abs() > 0.5
                    || (host.last_bounds.3 - bounds_tuple.3).abs() > 0.5
                {
                    let rect = Rect {
                        position: LogicalPosition::new(0.0, top_inset).into(),
                        size: LogicalSize::new(w, h).into(),
                    };
                    let _ = host.webview.set_bounds(rect);
                    host.last_bounds = bounds_tuple;
                }
                if !host.visible {
                    let _ = host.webview.set_visible(true);
                    let _ = host.webview.evaluate_script(
                        "try{document.documentElement.style.animationPlayState='';document.getAnimations().forEach(function(a){try{a.play();}catch(_){}});}catch(_){}",
                    );
                    host.visible = true;
                }
            }
        }
    });
    BUSY.with(|b| b.set(false));
}

fn create_host_raw(hwnd: isize, top_inset: f64, w: f64, h: f64) {
    if BUSY.with(|b| b.get()) {
        return;
    }
    let Some(nz_hwnd) = NonZeroIsize::new(hwnd) else {
        return;
    };
    let bounds_tuple = (0.0, top_inset, w, h);

    BUSY.with(|b| b.set(true));
    // Drop any stale host before building a new one (outside borrow during build_as_child).
    HOST.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = None;
        }
    });

    let data_dir = webview_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let mut context = WebContext::new(Some(data_dir));
    let rect = Rect {
        position: LogicalPosition::new(0.0, top_inset).into(),
        size: LogicalSize::new(w, h).into(),
    };
    let parent = RawHwnd(nz_hwnd);
    let built = WebViewBuilder::with_web_context(&mut context)
        .with_url(NETFLIM_URL)
        .with_bounds(rect)
        .with_background_color((13, 13, 16, 255))
        .with_autoplay(true)
        .with_navigation_handler(|url| {
            if url.contains(".supabase.co/auth/v1/authorize") {
                launch_browser_oauth(&url);
                return false;
            }
            true
        })
        .with_new_window_req_handler(|url| {
            if url.contains(".supabase.co/auth/v1/authorize") {
                launch_browser_oauth(&url);
            } else {
                let _ = open::that(&url);
            }
            false
        })
        .build_as_child(&parent);

    if let Ok(webview) = built {
        HOST.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                *slot = Some(WinWebViewHost {
                    webview,
                    _context: context,
                    hwnd,
                    visible: true,
                    last_bounds: bounds_tuple,
                });
            }
        });
    }
    BUSY.with(|b| b.set(false));
}

/// Polls for any completed browser OAuth callback and loads it into `WebView2`.
/// Uses a lock-free atomic check so steady-state frames incur zero mutex overhead.
pub fn poll_oauth() {
    if !HAS_PENDING_OAUTH.load(Ordering::Acquire) || BUSY.with(|b| b.get()) {
        return;
    }
    if !HAS_PENDING_OAUTH.swap(false, Ordering::AcqRel) {
        return;
    }
    let pending = PENDING_OAUTH_URL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(oauth_url) = pending {
        BUSY.with(|b| b.set(true));
        HOST.with(|cell| {
            if let Ok(slot) = cell.try_borrow() {
                if let Some(host) = slot.as_ref() {
                    let _ = host.webview.load_url(&oauth_url);
                }
            }
        });
        BUSY.with(|b| b.set(false));
    }
}

/// Hides the NETFLIM `WebView2`, pauses playing HTML5 media, and suspends CSS
/// animations so WebView2 uses minimal CPU/GPU while in MyTube or App Hub.
pub fn hide() {
    if BUSY.with(|b| b.get()) {
        return;
    }
    BUSY.with(|b| b.set(true));
    HOST.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            if let Some(host) = slot.as_mut() {
                if host.visible {
                    let _ = host.webview.evaluate_script(
                        "try{document.querySelectorAll('video,audio').forEach(function(e){try{e.pause();}catch(_){}});document.documentElement.style.animationPlayState='paused';document.getAnimations().forEach(function(a){try{a.pause();}catch(_){}});}catch(_){}",
                    );
                    let _ = host.webview.set_visible(false);
                    host.visible = false;
                }
            }
        }
    });
    BUSY.with(|b| b.set(false));
}

pub fn go_back() {
    if BUSY.with(|b| b.get()) {
        return;
    }
    HOST.with(|cell| {
        if let Ok(slot) = cell.try_borrow() {
            if let Some(host) = slot.as_ref() {
                let _ = host.webview.evaluate_script("window.history.back();");
            }
        }
    });
}

pub fn go_forward() {
    if BUSY.with(|b| b.get()) {
        return;
    }
    HOST.with(|cell| {
        if let Ok(slot) = cell.try_borrow() {
            if let Some(host) = slot.as_ref() {
                let _ = host.webview.evaluate_script("window.history.forward();");
            }
        }
    });
}

pub fn reload() {
    if BUSY.with(|b| b.get()) {
        return;
    }
    HOST.with(|cell| {
        if let Ok(slot) = cell.try_borrow() {
            if let Some(host) = slot.as_ref() {
                let _ = host.webview.evaluate_script("window.location.reload();");
            }
        }
    });
}

// ───────────────────────── Default-Browser OAuth Callback Flow ─────────────────────────

fn launch_browser_oauth(original_url: &str) {
    let Ok(mut parsed) = url::Url::parse(original_url) else {
        let _ = open::that(original_url);
        return;
    };

    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
        let _ = open::that(original_url);
        return;
    };
    let Ok(addr) = listener.local_addr() else {
        let _ = open::that(original_url);
        return;
    };
    let callback_url = format!("http://127.0.0.1:{}/auth/callback", addr.port());

    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| {
            if k == "redirect_to" {
                (k.into_owned(), callback_url.clone())
            } else {
                (k.into_owned(), v.into_owned())
            }
        })
        .collect();
    let has_redirect = pairs.iter().any(|(k, _)| k == "redirect_to");
    {
        let mut qp = parsed.query_pairs_mut();
        qp.clear();
        for (k, v) in &pairs {
            qp.append_pair(k, v);
        }
        if !has_redirect {
            qp.append_pair("redirect_to", &callback_url);
        }
    }

    let browser_url = parsed.to_string();
    let _ = std::thread::Builder::new()
        .name("nettube-win-oauth".into())
        .spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(300);
            for stream in listener.incoming().flatten() {
                if std::time::Instant::now() > deadline {
                    break;
                }
                if handle_oauth_http(stream) {
                    break;
                }
            }
        });

    let _ = open::that(&browser_url);
}

const SUCCESS_HTML: &str = r##"<!doctype html>
<html lang="vi"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>NetTube — Đăng nhập thành công</title>
<style>
*{box-sizing:border-box;margin:0;padding:0}
body{min-height:100vh;display:flex;align-items:center;justify-content:center;background:#09090c;color:#fafafa;font-family:"Segoe UI",Inter,sans-serif;overflow:hidden}
.bg{position:fixed;inset:0;pointer-events:none;background:radial-gradient(560px 320px at 50% 38%,rgba(229,9,20,.15),transparent 72%)}
.card{position:relative;width:min(420px,90vw);padding:40px 32px 32px;border-radius:24px;background:rgba(20,20,24,.92);border:1px solid rgba(255,255,255,.09);box-shadow:0 32px 80px rgba(0,0,0,.72);text-align:center}
.link-row{display:flex;align-items:center;justify-content:center;gap:14px;margin-bottom:26px}
.app-tile{width:54px;height:54px;border-radius:15px;background:#121216;border:1px solid rgba(255,255,255,.1);display:flex;align-items:center;justify-content:center}
.conn{display:flex;align-items:center;gap:8px}
.line{width:22px;height:1.5px;background:linear-gradient(90deg,rgba(255,255,255,.12),rgba(34,197,94,.65))}
.line.r{background:linear-gradient(90deg,rgba(34,197,94,.65),rgba(255,255,255,.12))}
.ok{width:28px;height:28px;border-radius:999px;background:rgba(34,197,94,.16);border:1.5px solid rgba(34,197,94,.6);display:flex;align-items:center;justify-content:center;color:#4ade80}
h1{font-size:21px;font-weight:700;margin-bottom:10px}
p{font-size:13.5px;line-height:1.6;color:#a1a1aa;margin-bottom:24px}
strong{color:#f4f4f5;font-weight:600}
.btn{appearance:none;border:1px solid rgba(255,255,255,.12);background:rgba(255,255,255,.06);color:#e4e4e7;font-size:13px;font-weight:600;padding:10px 22px;border-radius:999px;cursor:pointer}
</style></head><body><div class="bg"></div><div class="card">
<div class="link-row">
  <div class="app-tile"><svg width="34" height="24" viewBox="0 0 34 24" fill="none"><rect width="34" height="24" rx="7" fill="#E50914"/><polygon points="14,7.5 14,16.5 22.5,12" fill="#FFFFFF"/></svg></div>
  <div class="conn"><span class="line"></span><span class="ok">✓</span><span class="line r"></span></div>
  <div class="app-tile"><svg width="20" height="29" viewBox="0 0 28 40" fill="none"><rect x="0" y="0" width="8.5" height="40" fill="#B20710"/><rect x="19.5" y="0" width="8.5" height="40" fill="#B20710"/><polygon points="0,40 8.5,40 28,0 19.5,0" fill="#E50914"/></svg></div>
</div>
<h1>Đăng nhập thành công</h1>
<p>Tài khoản <strong>NETFLIM</strong> đã được đồng bộ vào ứng dụng <strong>NetTube</strong>. Hãy quay lại NetTube và đóng tab này.</p>
<button class="btn" onclick="window.close()">Đóng tab</button>
</div><script>setTimeout(function(){window.close();},1600);</script></body></html>"##;

const HASH_BRIDGE_HTML: &str = r##"<!doctype html>
<html lang="vi"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>NetTube — Đăng nhập NETFLIM</title>
<style>
*{box-sizing:border-box;margin:0;padding:0}
body{min-height:100vh;display:flex;align-items:center;justify-content:center;background:#09090c;color:#fafafa;font-family:"Segoe UI",Inter,sans-serif;overflow:hidden}
.bg{position:fixed;inset:0;pointer-events:none;background:radial-gradient(560px 320px at 50% 38%,rgba(229,9,20,.15),transparent 72%)}
.card{position:relative;width:min(420px,90vw);padding:40px 32px 32px;border-radius:24px;background:rgba(20,20,24,.92);border:1px solid rgba(255,255,255,.09);box-shadow:0 32px 80px rgba(0,0,0,.72);text-align:center}
.link-row{display:flex;align-items:center;justify-content:center;gap:14px;margin-bottom:26px}
.app-tile{width:54px;height:54px;border-radius:15px;background:#121216;border:1px solid rgba(255,255,255,.1);display:flex;align-items:center;justify-content:center}
.conn{display:flex;align-items:center;gap:8px}
.line{width:22px;height:1.5px;background:linear-gradient(90deg,rgba(255,255,255,.12),rgba(34,197,94,.65))}
.line.r{background:linear-gradient(90deg,rgba(34,197,94,.65),rgba(255,255,255,.12))}
.ok{width:28px;height:28px;border-radius:999px;background:rgba(34,197,94,.16);border:1.5px solid rgba(34,197,94,.6);display:flex;align-items:center;justify-content:center;color:#4ade80}
h1{font-size:21px;font-weight:700;margin-bottom:10px}
p{font-size:13.5px;line-height:1.6;color:#a1a1aa;margin-bottom:24px}
strong{color:#f4f4f5;font-weight:600}
.btn{appearance:none;border:1px solid rgba(255,255,255,.12);background:rgba(255,255,255,.06);color:#e4e4e7;font-size:13px;font-weight:600;padding:10px 22px;border-radius:999px;cursor:pointer}
</style></head><body><div class="bg"></div><div class="card">
<div class="link-row">
  <div class="app-tile"><svg width="34" height="24" viewBox="0 0 34 24" fill="none"><rect width="34" height="24" rx="7" fill="#E50914"/><polygon points="14,7.5 14,16.5 22.5,12" fill="#FFFFFF"/></svg></div>
  <div class="conn"><span class="line"></span><span class="ok">✓</span><span class="line r"></span></div>
  <div class="app-tile"><svg width="20" height="29" viewBox="0 0 28 40" fill="none"><rect x="0" y="0" width="8.5" height="40" fill="#B20710"/><rect x="19.5" y="0" width="8.5" height="40" fill="#B20710"/><polygon points="0,40 8.5,40 28,0 19.5,0" fill="#E50914"/></svg></div>
</div>
<h1 id="t">Đang đồng bộ về NetTube...</h1>
<p id="s">Vui lòng đợi trong giây lát.</p>
<button class="btn" onclick="window.close()">Đóng tab</button>
</div><script>
(function(){
  var h = window.location.hash || '';
  if (h) {
    fetch('/auth/finish?hash=' + encodeURIComponent(h)).then(function(){
      document.getElementById('t').textContent = 'Đăng nhập thành công';
      document.getElementById('s').innerHTML = 'Tài khoản <strong>NETFLIM</strong> đã được đồng bộ vào ứng dụng <strong>NetTube</strong>. Hãy quay lại NetTube và đóng tab này.';
      setTimeout(function(){ window.close(); }, 1500);
    });
  }
})();
</script></body></html>"##;

fn handle_oauth_http(mut stream: TcpStream) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(cloned) = stream.try_clone() else {
        return false;
    };
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return false;
    }
    let target = req_line.split_whitespace().nth(1).unwrap_or_default();

    if let Some(q) = target.strip_prefix("/auth/finish?") {
        let hash = url::form_urlencoded::parse(q.as_bytes())
            .find(|(k, _)| k == "hash")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK"
        );
        if !hash.is_empty() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(1);
            let final_url = if hash.starts_with('#') {
                format!("{NETFLIM_URL}/?nettube_auth={ts}{hash}")
            } else {
                format!("{NETFLIM_URL}/?nettube_auth={ts}#{hash}")
            };
            *PENDING_OAUTH_URL.lock().unwrap_or_else(|e| e.into_inner()) = Some(final_url);
            HAS_PENDING_OAUTH.store(true, Ordering::Release);
            return true;
        }
        return false;
    }

    if let Some((_, query)) = target.split_once('?') {
        if !query.is_empty() {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SUCCESS_HTML}",
                SUCCESS_HTML.len()
            );
            *PENDING_OAUTH_URL.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(format!("{NETFLIM_URL}/?{query}"));
            HAS_PENDING_OAUTH.store(true, Ordering::Release);
            return true;
        }
    }

    if target.starts_with("/auth/callback") {
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{HASH_BRIDGE_HTML}",
            HASH_BRIDGE_HTML.len()
        );
        return false;
    }

    let _ = write!(
        stream,
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    false
}
