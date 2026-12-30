//! Native macOS `WKWebView` host for NETFLIM (`https://netflim.vercel.app`).
//!
//! Renders the live `kieenn/web-film` web app directly inside MyTube's window
//! with 100% original UI, CSS gradients, seasonal/Tết animations, hover dock
//! effects, Watch Party, notifications, and persistent cookies/login.

use crate::apps::AppId;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{define_class, msg_send, sel, ClassType};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Mutex;

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {}

const NETFLIM_URL: &str = "https://netflim.vercel.app";
const SAFARI_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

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

struct WebViewHandle {
    webview: usize,     // retained *mut AnyObject (WKWebView)
    ui_delegate: usize, // retained *mut AnyObject (WebViewUIDelegate)
    parent: usize,      // *mut AnyObject (NSView)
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

unsafe fn create_webview(parent: *mut AnyObject, frame: NSRect) -> Option<(*mut AnyObject, *mut AnyObject)> {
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

    // Use standard Safari macOS User-Agent so Google/OAuth login is allowed
    let ua = NSString::from_str(SAFARI_UA);
    let _: () = msg_send![webview, setCustomUserAgent: &*ua];

    // Attach UIDelegate so OAuth popups / target="_blank" open inside this WebView
    let ui_delegate: *mut AnyObject = msg_send![WebViewUIDelegate::class(), new];
    if !ui_delegate.is_null() {
        let _: () = msg_send![webview, setUIDelegate: ui_delegate];
    }

    // Prevent white flash before the dark #0d0d10 page paints
    let key = NSString::from_str("drawsBackground");
    let cls_num = AnyClass::get(c"NSNumber");
    if let Some(cls_num) = cls_num {
        let no_num: *mut AnyObject = msg_send![cls_num, numberWithBool: Bool::NO];
        let sel_kv = sel!(setValue:forKey:);
        let responds: Bool = msg_send![webview, respondsToSelector: sel_kv];
        if responds.as_bool() {
            let _: () = msg_send![webview, setValue: no_num, forKey: &*key];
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

    Some((webview, ui_delegate))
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
            }
            if let Some((wv, ui_del)) = create_webview(parent, frame) {
                *guard = Some(WebViewHandle {
                    webview: wv as usize,
                    ui_delegate: ui_del as usize,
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
            if let (Some(cls_url), Some(cls_req)) = (
                AnyClass::get(c"NSURL"),
                AnyClass::get(c"NSURLRequest"),
            ) {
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

/// Pops up a native macOS `NSMenu` directly over the `WKWebView` so the `⊞`
/// App Switcher works identically to MyTube's dropdown without Z-order clipping.
pub fn popup_app_switcher(window: &gpui_kit::Window, x: f64, y: f64) -> Option<AppId> {
    let parent = ns_view_ptr(window)?;
    unsafe {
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
            let item: *mut AnyObject = msg_send![
                cls_item,
                alloc
            ];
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
}
