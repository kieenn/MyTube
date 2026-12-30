//! Native macOS `WKWebView` host for NETFLIM (`https://netflim.vercel.app`).
//!
//! Renders the live `kieenn/web-film` web app directly inside NetTube's window
//! with 100% original UI, CSS gradients, seasonal/Tết animations, hover dock
//! effects, Watch Party, notifications, persistent cookies/login, and 1-click
//! default-browser Google OAuth (Supabase callback on `127.0.0.1`).

use crate::apps::AppId;
use block2::Block;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{define_class, msg_send, sel, ClassType};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C" {
    static _dispatch_main_q: std::ffi::c_void;
    fn dispatch_async_f(
        queue: *const std::ffi::c_void,
        context: *mut std::ffi::c_void,
        work: extern "C" fn(*mut std::ffi::c_void),
    );
}

const NETFLIM_URL: &str = "https://netflim.vercel.app";
const SAFARI_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

/// Injects lightweight WebKit-only GPU compositing hints into `netflim.vercel.app`
/// so card dock hover (`scale`, `translate`, `opacity`) runs purely on the GPU
/// compositor instead of triggering per-frame CPU `filter`/`box-shadow` repaints.
const WEBKIT_SMOOTH_HOVER_JS: &str = r##"(function(){
  if (document.getElementById('nettube-webkit-gpu')) return;
  var s = document.createElement('style');
  s.id = 'nettube-webkit-gpu';
  s.textContent = [
    '.group\\/card, [class*="group/card"] {',
    '  -webkit-backface-visibility: hidden;',
    '  backface-visibility: hidden;',
    '  -webkit-transform: translateZ(0);',
    '  transition-property: transform, opacity !important;',
    '  will-change: transform, opacity;',
    '}',
    '.group\\/card img, [class*="group/card"] img {',
    '  -webkit-backface-visibility: hidden;',
    '  backface-visibility: hidden;',
    '  transform: translateZ(0);',
    '}'
  ].join('\n');
  (document.head || document.documentElement).appendChild(s);
})();"##;

// ───────────────────────── WKUIDelegate & WKNavigationDelegate ─────────────────────────

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "NetTubeWebViewUIDelegate"]
    struct WebViewUIDelegate;

    impl WebViewUIDelegate {
        #[unsafe(method(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_webview(
            &self,
            webview: *mut AnyObject,
            _config: *mut AnyObject,
            nav_action: *mut AnyObject,
            _features: *mut AnyObject,
        ) -> *mut AnyObject {
            if !webview.is_null() && !nav_action.is_null() {
                unsafe {
                    let req: *mut AnyObject = msg_send![nav_action, request];
                    if !req.is_null() {
                        let _: *mut AnyObject = msg_send![webview, loadRequest: req];
                    }
                }
            }
            std::ptr::null_mut()
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "NetTubeWebViewNavDelegate"]
    struct WebViewNavDelegate;

    impl WebViewNavDelegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            _webview: *mut AnyObject,
            nav_action: *mut AnyObject,
            decision_handler: &Block<dyn Fn(isize)>,
        ) {
            if !nav_action.is_null() {
                if let Some(url_str) = unsafe { extract_nav_url(nav_action) } {
                    if url_str.contains(".supabase.co/auth/v1/authorize") {
                        // Cancel WebView navigation and hand off OAuth to the default browser
                        // so the user can sign in with 1 click using their existing Google session.
                        launch_browser_oauth(&url_str);
                        decision_handler.call((0,)); // WKNavigationActionPolicyCancel
                        return;
                    }
                }
            }
            decision_handler.call((1,)); // WKNavigationActionPolicyAllow
        }
    }
);

unsafe fn extract_nav_url(nav_action: *mut AnyObject) -> Option<String> {
    let req: *mut AnyObject = msg_send![nav_action, request];
    if req.is_null() {
        return None;
    }
    let url: *mut AnyObject = msg_send![req, URL];
    if url.is_null() {
        return None;
    }
    let abs: *mut NSString = msg_send![url, absoluteString];
    if abs.is_null() {
        return None;
    }
    Some((*abs).to_string())
}

// ───────────────────────── Default-Browser OAuth Callback Flow ─────────────────────────

static PENDING_OAUTH_URL: Mutex<Option<String>> = Mutex::new(None);

extern "C" fn apply_oauth_on_main(_ctx: *mut std::ffi::c_void) {
    let url = PENDING_OAUTH_URL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    let Some(target_url) = url else { return };

    let guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = guard.as_ref() {
        unsafe {
            let wv = h.webview as *mut AnyObject;
            if let (Some(cls_url), Some(cls_req)) =
                (AnyClass::get(c"NSURL"), AnyClass::get(c"NSURLRequest"))
            {
                let ns_str = NSString::from_str(&target_url);
                let ns_url: *mut AnyObject = msg_send![cls_url, URLWithString: &*ns_str];
                if !ns_url.is_null() {
                    let req: *mut AnyObject = msg_send![cls_req, requestWithURL: ns_url];
                    if !req.is_null() {
                        let _: *mut AnyObject = msg_send![wv, loadRequest: req];
                    }
                }
            }
            // Bring NetTube back to the foreground automatically
            if let Some(cls_app) = AnyClass::get(c"NSApplication") {
                let app: *mut AnyObject = msg_send![cls_app, sharedApplication];
                if !app.is_null() {
                    let _: () = msg_send![app, activateIgnoringOtherApps: Bool::YES];
                }
            }
        }
    }
}

fn dispatch_oauth_redirect(final_url: String) {
    *PENDING_OAUTH_URL.lock().unwrap_or_else(|e| e.into_inner()) = Some(final_url);
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q),
            std::ptr::null_mut(),
            apply_oauth_on_main,
        );
    }
}

fn launch_browser_oauth(original_url: &str) {
    let Ok(mut parsed) = url::Url::parse(original_url) else {
        let _ = open::that(original_url);
        return;
    };

    let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else {
        let _ = open::that(original_url);
        return;
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(_) => {
            let _ = open::that(original_url);
            return;
        }
    };
    let callback_url = format!("http://127.0.0.1:{port}/auth/callback");

    // Rewrite only `redirect_to` so PKCE `code_challenge`, `provider`, `prompt` remain intact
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

    // Background thread waits up to 5 minutes for the browser callback (supports both PKCE ?code= and Implicit #access_token=)
    let _ = std::thread::Builder::new()
        .name("nettube-oauth-callback".into())
        .spawn(move || {
            let _ = listener.set_nonblocking(false);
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
<title>NetTube × NETFLIM — Đăng nhập thành công</title>
<style>
*{box-sizing:border-box}
body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#09090c;color:#fff;font-family:-apple-system,BlinkMacSystemFont,"SF Pro Display",Inter,sans-serif;overflow:hidden}
.glow{position:fixed;inset:0;pointer-events:none;background:radial-gradient(640px 360px at 50% 42%,rgba(229,9,20,.22),transparent 70%)}
.card{position:relative;width:min(440px,92vw);padding:40px 36px 34px;border-radius:24px;background:linear-gradient(180deg,rgba(26,26,32,.92),rgba(16,16,20,.96));border:1px solid rgba(255,255,255,.1);box-shadow:0 32px 90px rgba(0,0,0,.72),inset 0 1px 0 rgba(255,255,255,.08);text-align:center;animation:pop .35s cubic-bezier(.16,1,.3,1)}
@keyframes pop{from{opacity:0;transform:translateY(14px) scale(.97)}to{opacity:1;transform:none}}
.brand{display:inline-flex;align-items:center;gap:12px;margin-bottom:22px}
.mark{width:54px;height:54px;border-radius:16px;background:linear-gradient(145deg,#19090b,#0d0607);border:1px solid rgba(229,9,20,.38);box-shadow:0 10px 28px rgba(229,9,20,.28);display:flex;align-items:center;justify-content:center;position:relative}
.check{position:absolute;right:-6px;bottom:-6px;width:22px;height:22px;border-radius:999px;background:#22c55e;border:2.5px solid #131318;display:flex;align-items:center;justify-content:center;color:#052e16;font-size:12px;font-weight:900}
.word{font-size:24px;font-weight:900;letter-spacing:.08em;color:#E50914}
h1{font-size:20px;font-weight:700;margin:0 0 8px;letter-spacing:-.01em}
p{font-size:13.5px;line-height:1.55;color:rgba(255,255,255,.64);margin:0}
.pill{display:inline-flex;align-items:center;gap:7px;margin-top:22px;padding:7px 14px;border-radius:999px;background:rgba(34,197,94,.12);border:1px solid rgba(34,197,94,.28);color:#86efac;font-size:12px;font-weight:600}
.dot{width:7px;height:7px;border-radius:999px;background:#22c55e;box-shadow:0 0 8px #22c55e}
</style></head><body><div class="glow"></div><div class="card">
<div class="brand">
  <div class="mark">
    <svg width="21" height="30" viewBox="0 0 28 40" fill="none" xmlns="http://www.w3.org/2000/svg">
      <rect x="0" y="0" width="8.5" height="40" fill="#B20710"/>
      <rect x="19.5" y="0" width="8.5" height="40" fill="#B20710"/>
      <polygon points="0,40 8.5,40 28,0 19.5,0" fill="#E50914"/>
    </svg>
    <span class="check">✓</span>
  </div>
  <span class="word">NETFLIM</span>
</div>
<h1>Đăng nhập thành công!</h1>
<p>Phiên đăng nhập đã được chuyển về ứng dụng <strong>NetTube</strong>.<br>Bạn có thể đóng tab trình duyệt này.</p>
<div class="pill"><span class="dot"></span>Đã đồng bộ với NetTube</div>
</div><script>setTimeout(function(){window.close();},1400);</script></body></html>"##;

const HASH_BRIDGE_HTML: &str = r##"<!doctype html>
<html lang="vi"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>NetTube × NETFLIM — Đăng nhập</title>
<style>
*{box-sizing:border-box}
body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#09090c;color:#fff;font-family:-apple-system,BlinkMacSystemFont,"SF Pro Display",Inter,sans-serif;overflow:hidden}
.glow{position:fixed;inset:0;pointer-events:none;background:radial-gradient(640px 360px at 50% 42%,rgba(229,9,20,.22),transparent 70%)}
.card{position:relative;width:min(440px,92vw);padding:40px 36px 34px;border-radius:24px;background:linear-gradient(180deg,rgba(26,26,32,.92),rgba(16,16,20,.96));border:1px solid rgba(255,255,255,.1);box-shadow:0 32px 90px rgba(0,0,0,.72),inset 0 1px 0 rgba(255,255,255,.08);text-align:center;animation:pop .35s cubic-bezier(.16,1,.3,1)}
@keyframes pop{from{opacity:0;transform:translateY(14px) scale(.97)}to{opacity:1;transform:none}}
.brand{display:inline-flex;align-items:center;gap:12px;margin-bottom:22px}
.mark{width:54px;height:54px;border-radius:16px;background:linear-gradient(145deg,#19090b,#0d0607);border:1px solid rgba(229,9,20,.38);box-shadow:0 10px 28px rgba(229,9,20,.28);display:flex;align-items:center;justify-content:center;position:relative}
.check{position:absolute;right:-6px;bottom:-6px;width:22px;height:22px;border-radius:999px;background:#22c55e;border:2.5px solid #131318;display:flex;align-items:center;justify-content:center;color:#052e16;font-size:12px;font-weight:900}
.word{font-size:24px;font-weight:900;letter-spacing:.08em;color:#E50914}
h1{font-size:20px;font-weight:700;margin:0 0 8px;letter-spacing:-.01em}
p{font-size:13.5px;line-height:1.55;color:rgba(255,255,255,.64);margin:0}
.pill{display:inline-flex;align-items:center;gap:7px;margin-top:22px;padding:7px 14px;border-radius:999px;background:rgba(34,197,94,.12);border:1px solid rgba(34,197,94,.28);color:#86efac;font-size:12px;font-weight:600}
.dot{width:7px;height:7px;border-radius:999px;background:#22c55e;box-shadow:0 0 8px #22c55e}
</style></head><body><div class="glow"></div><div class="card">
<div class="brand">
  <div class="mark">
    <svg width="21" height="30" viewBox="0 0 28 40" fill="none" xmlns="http://www.w3.org/2000/svg">
      <rect x="0" y="0" width="8.5" height="40" fill="#B20710"/>
      <rect x="19.5" y="0" width="8.5" height="40" fill="#B20710"/>
      <polygon points="0,40 8.5,40 28,0 19.5,0" fill="#E50914"/>
    </svg>
    <span class="check">✓</span>
  </div>
  <span class="word">NETFLIM</span>
</div>
<h1 id="t">Đang đồng bộ về NetTube...</h1>
<p id="s">Vui lòng đợi trong giây lát.</p>
<div class="pill" id="p" style="opacity:.7"><span class="dot"></span>Đang kết nối NetTube</div>
</div>
<script>
(function(){
  var h = window.location.hash || '';
  if (h) {
    fetch('/auth/finish?hash=' + encodeURIComponent(h)).then(function(){
      document.getElementById('t').textContent = 'Đăng nhập thành công!';
      document.getElementById('s').innerHTML = 'Phiên đăng nhập đã được chuyển về ứng dụng <strong>NetTube</strong>.<br>Bạn có thể đóng tab trình duyệt này.';
      var p = document.getElementById('p');
      p.style.opacity = '1';
      p.innerHTML = '<span class="dot"></span>Đã đồng bộ với NetTube';
      setTimeout(function(){ window.close(); }, 1200);
    });
  } else {
    document.getElementById('t').textContent = 'Đăng nhập thành công!';
    document.getElementById('s').textContent = 'Bạn có thể quay lại NetTube và đóng tab này.';
  }
})();
</script></body></html>"##;

/// Returns `true` when the OAuth callback has been received and dispatched to NetTube.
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

    // Case 1: Implicit flow hash forwarded by HASH_BRIDGE_HTML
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
            // Adding a cache-busting query param forces WKWebView to perform a full
            // page reload (instead of a same-document hash scroll) so Supabase JS
            // runs `detectSessionInUrl: true` on boot and immediately signs the user in.
            let final_url = if hash.starts_with('#') {
                format!("{NETFLIM_URL}/?nettube_auth={ts}{hash}")
            } else {
                format!("{NETFLIM_URL}/?nettube_auth={ts}#{hash}")
            };
            dispatch_oauth_redirect(final_url);
            return true;
        }
        return false;
    }

    // Case 2: PKCE flow (`?code=...`) or error query on `/auth/callback`
    if let Some((_, query)) = target.split_once('?') {
        if !query.is_empty() {
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SUCCESS_HTML}",
                SUCCESS_HTML.len()
            );
            dispatch_oauth_redirect(format!("{NETFLIM_URL}/?{query}"));
            return true;
        }
    }

    // Case 3: Implicit flow (`#access_token=...` is in browser fragment, serve bridge JS)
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

// ───────────────────────── WKWebView Lifecycle & Controls ─────────────────────────

struct WebViewHandle {
    webview: usize,      // retained *mut AnyObject (WKWebView)
    ui_delegate: usize,  // retained *mut AnyObject (WebViewUIDelegate)
    nav_delegate: usize, // retained *mut AnyObject (WebViewNavDelegate)
    parent: usize,       // *mut AnyObject (NSView)
    visible: bool,
    last_frame: (f64, f64, f64, f64),
}

static HOST: Mutex<Option<WebViewHandle>> = Mutex::new(None);

fn ns_view_ptr(window: &gpui_kit::Window) -> Option<*mut AnyObject> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr().cast()),
        _ => None,
    }
}

unsafe fn compute_frame(parent: *mut AnyObject, top_inset: f64) -> NSRect {
    let bounds: NSRect = msg_send![parent, bounds];
    let flipped: Bool = msg_send![parent, isFlipped];
    let w = bounds.size.width.max(0.0);
    let h = (bounds.size.height - top_inset).max(0.0);
    let y = if flipped.as_bool() { top_inset } else { 0.0 };
    NSRect::new(NSPoint::new(0.0, y), NSSize::new(w, h))
}

unsafe fn create_webview(
    parent: *mut AnyObject,
    frame: NSRect,
) -> Option<(*mut AnyObject, *mut AnyObject, *mut AnyObject)> {
    let cls_config = AnyClass::get(c"WKWebViewConfiguration")?;
    let cls_webview = AnyClass::get(c"WKWebView")?;
    let cls_url = AnyClass::get(c"NSURL")?;
    let cls_req = AnyClass::get(c"NSURLRequest")?;

    let config: *mut AnyObject = msg_send![cls_config, new];
    if config.is_null() {
        return None;
    }

    // Allow media autoplay and AirPlay
    let _: () = msg_send![config, setAllowsAirPlayForMediaPlayback: Bool::YES];
    let _: () = msg_send![config, setMediaTypesRequiringUserActionForPlayback: 0usize];

    // Inject WebKit GPU-compositing CSS hints for silky-smooth card dock hover
    if let Some(cls_script) = AnyClass::get(c"WKUserScript") {
        let ucc: *mut AnyObject = msg_send![config, userContentController];
        if !ucc.is_null() {
            let src = NSString::from_str(WEBKIT_SMOOTH_HOVER_JS);
            let alloc_s: *mut AnyObject = msg_send![cls_script, alloc];
            // injectionTime = 1 (WKUserScriptInjectionTimeAtDocumentEnd), forMainFrameOnly = YES
            let script: *mut AnyObject = msg_send![
                alloc_s,
                initWithSource: &*src,
                injectionTime: 1isize,
                forMainFrameOnly: Bool::YES
            ];
            if !script.is_null() {
                let _: () = msg_send![ucc, addUserScript: script];
                let _: () = msg_send![script, release];
            }
        }
    }

    // Enable HTML5 fullscreen for video players (macOS 12.3+)
    let prefs: *mut AnyObject = msg_send![config, preferences];
    if !prefs.is_null() {
        let sel_fs = sel!(setElementFullscreenEnabled:);
        let responds: Bool = msg_send![prefs, respondsToSelector: sel_fs];
        if responds.as_bool() {
            let _: () = msg_send![prefs, setElementFullscreenEnabled: Bool::YES];
        }
    }

    let alloc: *mut AnyObject = msg_send![cls_webview, alloc];
    let webview: *mut AnyObject = msg_send![alloc, initWithFrame: frame, configuration: config];
    let _: () = msg_send![config, release];
    if webview.is_null() {
        return None;
    }

    // Standard Safari macOS User-Agent
    let ua = NSString::from_str(SAFARI_UA);
    let _: () = msg_send![webview, setCustomUserAgent: &*ua];

    // Attach UIDelegate & NavigationDelegate (for popups + 1-click default-browser OAuth)
    let ui_delegate: *mut AnyObject = msg_send![WebViewUIDelegate::class(), new];
    if !ui_delegate.is_null() {
        let _: () = msg_send![webview, setUIDelegate: ui_delegate];
    }
    let nav_delegate: *mut AnyObject = msg_send![WebViewNavDelegate::class(), new];
    if !nav_delegate.is_null() {
        let _: () = msg_send![webview, setNavigationDelegate: nav_delegate];
    }

    // Keep opaque GPU compositing enabled (drawsBackground = YES) for full
    // 60/120Hz ProMotion smoothness on CSS hover/scale/blur animations, and set
    // the under-page background color to #0d0d10 so there is zero white flash.
    if let Some(cls_color) = AnyClass::get(c"NSColor") {
        let dark_bg: *mut AnyObject = msg_send![
            cls_color,
            colorWithSRGBRed: 13.0f64 / 255.0,
            green: 13.0f64 / 255.0,
            blue: 16.0f64 / 255.0,
            alpha: 1.0f64
        ];
        if !dark_bg.is_null() {
            let sel_under = sel!(setUnderPageBackgroundColor:);
            let responds: Bool = msg_send![webview, respondsToSelector: sel_under];
            if responds.as_bool() {
                let _: () = msg_send![webview, setUnderPageBackgroundColor: dark_bg];
            }
        }
    }

    // Enable smooth back/forward trackpad swipe gestures
    let _: () = msg_send![webview, setAllowsBackForwardNavigationGestures: Bool::YES];

    // NSViewWidthSizable (1 << 1) | NSViewHeightSizable (1 << 4)
    let _: () = msg_send![webview, setAutoresizingMask: (1usize << 1) | (1usize << 4)];

    // Attach to GPUI's NSView
    let _: () = msg_send![parent, addSubview: webview];

    // Load https://netflim.vercel.app
    let url_str = NSString::from_str(NETFLIM_URL);
    let ns_url: *mut AnyObject = msg_send![cls_url, URLWithString: &*url_str];
    if !ns_url.is_null() {
        let req: *mut AnyObject = msg_send![cls_req, requestWithURL: ns_url];
        if !req.is_null() {
            let _: *mut AnyObject = msg_send![webview, loadRequest: req];
        }
    }

    Some((webview, ui_delegate, nav_delegate))
}

/// Ensures the NETFLIM `WKWebView` is attached, visible, and positioned below `top_inset`.
pub fn show_and_sync(window: &gpui_kit::Window, top_inset: f64) {
    let Some(parent) = ns_view_ptr(window) else {
        return;
    };
    let mut guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let frame = compute_frame(parent, top_inset);
        let frame_tuple = (
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        );

        let needs_create = match guard.as_ref() {
            None => true,
            Some(h) => h.parent != parent as usize,
        };

        if needs_create {
            if let Some(old) = guard.take() {
                let wv = old.webview as *mut AnyObject;
                let _: () = msg_send![wv, removeFromSuperview];
                let _: () = msg_send![wv, release];
                if old.ui_delegate != 0 {
                    let del = old.ui_delegate as *mut AnyObject;
                    let _: () = msg_send![del, release];
                }
                if old.nav_delegate != 0 {
                    let del = old.nav_delegate as *mut AnyObject;
                    let _: () = msg_send![del, release];
                }
            }
            if let Some((wv, ui_del, nav_del)) = create_webview(parent, frame) {
                *guard = Some(WebViewHandle {
                    webview: wv as usize,
                    ui_delegate: ui_del as usize,
                    nav_delegate: nav_del as usize,
                    parent: parent as usize,
                    visible: true,
                    last_frame: frame_tuple,
                });
            }
            return;
        }

        if let Some(h) = guard.as_mut() {
            let wv = h.webview as *mut AnyObject;
            if (h.last_frame.0 - frame_tuple.0).abs() > 0.5
                || (h.last_frame.1 - frame_tuple.1).abs() > 0.5
                || (h.last_frame.2 - frame_tuple.2).abs() > 0.5
                || (h.last_frame.3 - frame_tuple.3).abs() > 0.5
            {
                let _: () = msg_send![wv, setFrame: frame];
                h.last_frame = frame_tuple;
            }
            if !h.visible {
                let _: () = msg_send![wv, setHidden: Bool::NO];
                h.visible = true;
            }
        }
    }
}

/// Hides the NETFLIM `WKWebView` and pauses any playing HTML5 media so switching
/// back to MyTube or App Hub is instant and silent.
pub fn hide() {
    let mut guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = guard.as_mut() {
        if h.visible {
            unsafe {
                let wv = h.webview as *mut AnyObject;
                let js = NSString::from_str(
                    "document.querySelectorAll('video,audio').forEach(function(e){try{e.pause();}catch(_){}});",
                );
                let nil: *mut AnyObject = std::ptr::null_mut();
                let _: () = msg_send![wv, evaluateJavaScript: &*js, completionHandler: nil];
                let _: () = msg_send![wv, setHidden: Bool::YES];
            }
            h.visible = false;
        }
    }
}

pub fn go_back() {
    let guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = guard.as_ref() {
        unsafe {
            let wv = h.webview as *mut AnyObject;
            let can: Bool = msg_send![wv, canGoBack];
            if can.as_bool() {
                let _: *mut AnyObject = msg_send![wv, goBack];
            }
        }
    }
}

pub fn go_forward() {
    let guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = guard.as_ref() {
        unsafe {
            let wv = h.webview as *mut AnyObject;
            let can: Bool = msg_send![wv, canGoForward];
            if can.as_bool() {
                let _: *mut AnyObject = msg_send![wv, goForward];
            }
        }
    }
}

pub fn reload() {
    let guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = guard.as_ref() {
        unsafe {
            let wv = h.webview as *mut AnyObject;
            let _: *mut AnyObject = msg_send![wv, reload];
        }
    }
}

pub fn go_home() {
    let guard = HOST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = guard.as_ref() {
        unsafe {
            let wv = h.webview as *mut AnyObject;
            if let (Some(cls_url), Some(cls_req)) =
                (AnyClass::get(c"NSURL"), AnyClass::get(c"NSURLRequest"))
            {
                let url_str = NSString::from_str(NETFLIM_URL);
                let ns_url: *mut AnyObject = msg_send![cls_url, URLWithString: &*url_str];
                if !ns_url.is_null() {
                    let req: *mut AnyObject = msg_send![cls_req, requestWithURL: ns_url];
                    if !req.is_null() {
                        let _: *mut AnyObject = msg_send![wv, loadRequest: req];
                    }
                }
            }
        }
    }
}

// ───────────────────────── Native App Switcher NSMenu ─────────────────────────

static PICKED_APP_TAG: AtomicIsize = AtomicIsize::new(0);

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MyTubeNetflimMenuTarget"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(pickApp:))]
        fn pick_app(&self, sender: *mut AnyObject) {
            if !sender.is_null() {
                let tag: isize = unsafe { msg_send![sender, tag] };
                PICKED_APP_TAG.store(tag, Ordering::SeqCst);
            }
        }
    }
);

struct PopupMenuReq {
    parent: usize,
    x: f64,
    y: f64,
    tx: futures::channel::oneshot::Sender<Option<AppId>>,
}

extern "C" fn run_popup_menu_on_main(ctx: *mut std::ffi::c_void) {
    if ctx.is_null() {
        return;
    }
    let req = unsafe { Box::from_raw(ctx as *mut PopupMenuReq) };
    let picked = unsafe { show_ns_menu(req.parent as *mut AnyObject, req.x, req.y) };
    let _ = req.tx.send(picked);
}

/// Schedules the native macOS `NSMenu` on the next main-queue turn (AFTER GPUI
/// releases its `&mut App` borrow from `on_click`) so background `cx.spawn`
/// tasks (like `tv_cast`) never hit a `RefCell` re-entrancy panic while the
/// menu is open.
pub fn popup_app_switcher_async(
    window: &gpui_kit::Window,
    x: f64,
    y: f64,
) -> Option<futures::channel::oneshot::Receiver<Option<AppId>>> {
    let parent = ns_view_ptr(window)?;
    let (tx, rx) = futures::channel::oneshot::channel();
    let boxed = Box::new(PopupMenuReq {
        parent: parent as usize,
        x,
        y,
        tx,
    });
    unsafe {
        dispatch_async_f(
            std::ptr::addr_of!(_dispatch_main_q),
            Box::into_raw(boxed) as *mut std::ffi::c_void,
            run_popup_menu_on_main,
        );
    }
    Some(rx)
}

unsafe fn show_ns_menu(parent: *mut AnyObject, x: f64, y: f64) -> Option<AppId> {
    if parent.is_null() {
        return None;
    }
    let cls_menu = AnyClass::get(c"NSMenu")?;
    let cls_item = AnyClass::get(c"NSMenuItem")?;

    let menu: *mut AnyObject = msg_send![cls_menu, new];
    if menu.is_null() {
        return None;
    }
    let target: *mut AnyObject = msg_send![MenuTarget::class(), new];
    let empty = NSString::from_str("");

    let add_item = |title: &str, tag: isize, checked: bool| {
        let ns_title = NSString::from_str(title);
        let item: *mut AnyObject = msg_send![cls_item, alloc];
        let item: *mut AnyObject = msg_send![
            item,
            initWithTitle: &*ns_title,
            action: sel!(pickApp:),
            keyEquivalent: &*empty
        ];
        if !item.is_null() {
            let _: () = msg_send![item, setTarget: target];
            let _: () = msg_send![item, setTag: tag];
            if checked {
                let _: () = msg_send![item, setState: 1isize];
            }
            let _: () = msg_send![menu, addItem: item];
            let _: () = msg_send![item, release];
        }
    };

    add_item("MyTube", 1, false);
    add_item("NETFLIM", 2, true);
    let sep: *mut AnyObject = msg_send![cls_item, separatorItem];
    if !sep.is_null() {
        let _: () = msg_send![menu, addItem: sep];
    }
    add_item("Màn hình chọn App (Hub)", 3, false);

    let bounds: NSRect = msg_send![parent, bounds];
    let flipped: Bool = msg_send![parent, isFlipped];
    let pt_y = if flipped.as_bool() {
        y
    } else {
        (bounds.size.height - y).max(0.0)
    };
    let loc = NSPoint::new(x, pt_y);

    PICKED_APP_TAG.store(0, Ordering::SeqCst);
    let nil: *mut AnyObject = std::ptr::null_mut();
    let _: Bool = msg_send![
        menu,
        popUpMenuPositioningItem: nil,
        atLocation: loc,
        inView: parent
    ];

    let _: () = msg_send![menu, release];
    let _: () = msg_send![target, release];

    match PICKED_APP_TAG.swap(0, Ordering::SeqCst) {
        1 => Some(AppId::MyTube),
        2 => Some(AppId::Netflim),
        3 => Some(AppId::Hub),
        _ => None,
    }
}
