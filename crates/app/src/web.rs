//! HTML files as a browser shows them, drawn by the Mac's own engine out of sight. Scripts don't run, and nothing goes to
//! the network: a page only gets the files beside it, and gets them from here, which also works for those on servers.

use crate::state::off;
use block2::{DynBlock, RcBlock};
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::{FutureExt, StreamExt};
use gpui::AsyncApp;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSHTTPURLResponse, NSString, NSURL, NSURLComponents, NSURLRequest,
};
use objc2_web_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_char;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Gets a file by its full path. Called away from the window's thread.
pub type Read = Arc<dyn Fn(&str) -> Option<Arc<Vec<u8>>> + Send + Sync>;

const SCHEME: &str = "yonder-page";
/// Nothing from anywhere else, and no scripts, whatever the page says
const RULES: &str = "default-src yonder-page: data: blob:; style-src yonder-page: data: 'unsafe-inline'; \
                     script-src 'none'; connect-src 'none'; object-src 'none'; form-action 'none'";
const PATIENCE: Duration = Duration::from_secs(10);

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_endpoint_create_host(name: *const c_char, port: *const c_char) -> *mut AnyObject;
    fn nw_proxy_config_create_http_connect(to: *mut AnyObject, tls: *mut AnyObject) -> *mut AnyObject;
}

/// Leaves the page no way to the network: all of it would have to go through an address where nobody is. The rules keep
/// it from loading things, but not from calling servers to be quicker later on. Only this computer itself isn't covered.
fn cut_off(store: &WKWebsiteDataStore) {
    if !store.respondsToSelector(sel!(setProxyConfigurations:)) {
        return;
    }
    // SAFETY: both make an object or null, and whoever asks owns it. The method takes a list of such objects.
    unsafe {
        let nowhere = Retained::from_raw(nw_endpoint_create_host(c"127.0.0.1".as_ptr(), c"9".as_ptr()));
        let Some(nowhere) = nowhere else { return };
        let way = nw_proxy_config_create_http_connect(Retained::as_ptr(&nowhere).cast_mut(), std::ptr::null_mut());
        if let Some(way) = Retained::from_raw(way) {
            let all = NSArray::from_retained_slice(&[way]);
            let _: () = msg_send![store, setProxyConfigurations: &*all];
        }
    }
}

type Wish = Retained<ProtocolObject<dyn WKURLSchemeTask>>;

enum Event {
    Wants(usize),
    Got(usize, Option<Arc<Vec<u8>>>),
    /// The page is there, or can't be.
    Loaded(bool),
    Drawn(Option<Vec<u8>>),
}

struct Inside {
    events: UnboundedSender<Event>,
    /// What the page still waits for. Nothing may be said about a file once it was called off.
    wishes: Rc<RefCell<HashMap<usize, Wish>>>,
    main: String,
}

define_class!(
    // SAFETY: NSObject has no rules for those built on it, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Inside]
    struct Helper;

    unsafe impl NSObjectProtocol for Helper {}

    unsafe impl WKURLSchemeHandler for Helper {
        #[unsafe(method(webView:startURLSchemeTask:))]
        unsafe fn start(&self, _: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            let key = std::ptr::from_ref(task).addr();
            let inside = self.ivars();
            inside.wishes.borrow_mut().insert(key, objc2::rc::Retained::from(task));
            let _ = inside.events.unbounded_send(Event::Wants(key));
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        unsafe fn stop(&self, _: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            self.ivars().wishes.borrow_mut().remove(&std::ptr::from_ref(task).addr());
        }
    }

    unsafe impl WKNavigationDelegate for Helper {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        unsafe fn decide(
            &self,
            _: &WKWebView,
            action: &WKNavigationAction,
            answer: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: plain questions about what the page wants
            let (url, main) = unsafe { (action.request().URL(), action.targetFrame().is_none_or(|f| f.isMainFrame())) };
            let ours = url.as_ref().and_then(|u| u.scheme()).is_some_and(|s| s.to_string() == SCHEME);
            // The page itself, and pages inside of it. It can't go anywhere else by itself.
            let allowed = ours && (!main || path_of(url.as_deref()) == self.ivars().main);
            answer.call((if allowed { WKNavigationActionPolicy::Allow } else { WKNavigationActionPolicy::Cancel },));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        unsafe fn finished(&self, _: &WKWebView, _: Option<&WKNavigation>) {
            let _ = self.ivars().events.unbounded_send(Event::Loaded(true));
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        unsafe fn failed(&self, _: &WKWebView, _: Option<&WKNavigation>, _: &NSError) {
            let _ = self.ivars().events.unbounded_send(Event::Loaded(false));
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        unsafe fn failed_early(&self, _: &WKWebView, _: Option<&WKNavigation>, _: &NSError) {
            let _ = self.ivars().events.unbounded_send(Event::Loaded(false));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        unsafe fn died(&self, _: &WKWebView) {
            let _ = self.ivars().events.unbounded_send(Event::Loaded(false));
        }
    }
);

impl Helper {
    fn new(inside: Inside, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(inside);
        // SAFETY: the usual way to make an object
        unsafe { msg_send![super(this), init] }
    }
}

fn path_of(url: Option<&NSURL>) -> String {
    url.and_then(|u| u.path()).map(|p| p.to_string()).unwrap_or_default()
}

fn kind(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "xhtml" => "application/xhtml+xml",
        "css" => "text/css; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

/// Answers what the page asked for. `None` is for files that aren't there.
fn answer(wish: &ProtocolObject<dyn WKURLSchemeTask>, kind: &str, data: Option<&[u8]>) {
    // SAFETY: the page still waits for this file, so it may be told about it, in this order.
    unsafe {
        let Some(url) = wish.request().URL() else { return };
        let all = [
            ("Content-Type", kind),
            ("Content-Security-Policy", RULES),
            ("X-DNS-Prefetch-Control", "off"),
            ("Cache-Control", "no-store"),
        ];
        let (names, values): (Vec<_>, Vec<_>) =
            all.iter().map(|(n, v)| (NSString::from_str(n), NSString::from_str(v))).unzip();
        let names: Vec<&NSString> = names.iter().map(|n| &**n).collect();
        let headers = NSDictionary::from_retained_objects(&names, &values);
        let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            if data.is_some() { 200 } else { 404 },
            None,
            Some(&headers),
        );
        let Some(response) = response else { return };
        wish.didReceiveResponse(&response);
        wish.didReceiveData(&NSData::with_bytes(data.unwrap_or_default()));
        wish.didFinish();
    }
}

/// Leaves out all lines like `<link rel="preconnect" …>`, which only tell the engine whom to call early. Those with
/// styles and icons stay, if they say so in plain words.
fn without_calls(page: &str) -> String {
    let mut out = String::with_capacity(page.len());
    let mut rest = page;
    while let Some(at) = rest.as_bytes().windows(5).position(|w| w.eq_ignore_ascii_case(b"<link")) {
        // Its end is the first `>` that isn't inside of quotes.
        let mut quote = None;
        let end = rest[at..].char_indices().find(|(_, c)| {
            match quote {
                Some(q) if q == *c => quote = None,
                None if matches!(c, '"' | '\'') => quote = Some(*c),
                None => return *c == '>',
                _ => {}
            }
            false
        });
        let end = end.map_or(rest.len(), |(e, _)| at + e + 1);
        let line = rest[at..end].to_lowercase();
        let plain = (line.contains("stylesheet") || line.contains("icon")) && !line.contains("&#");
        let calls = ["connect", "fetch", "preload", "render"].iter().any(|w| line.contains(w));
        out.push_str(&rest[..if plain && !calls { end } else { at }]);
        rest = &rest[end..];
    }
    out + rest
}

/// The page with the rules in it, for engines that don't take them from the answer
fn guarded(page: &str) -> String {
    let page = without_calls(page);
    let rules = format!("<meta http-equiv=\"Content-Security-Policy\" content=\"{RULES}\">");
    // In front of its first line, the page would be drawn like those of the nineties.
    let start = page.trim_start_matches('\u{feff}').trim_start();
    let named = start.get(..9).is_some_and(|s| s.eq_ignore_ascii_case("<!doctype"));
    match start.find('>').filter(|_| named) {
        Some(end) => format!("{}{rules}{}", &start[..=end], &start[end + 1..]),
        None => rules + start,
    }
}

/// The whole page as a PDF. `path` is where the page lies, and `width` how wide the window would be.
pub async fn pdf(page: &str, path: &Path, read: Read, width: f64, cx: &mut AsyncApp) -> Option<Vec<u8>> {
    let main = MainThreadMarker::new()?;
    let path = path.to_str().filter(|p| p.starts_with('/'))?.to_string();
    let page = guarded(page);
    let (events, mut coming) = unbounded();
    let wishes = Rc::new(RefCell::new(HashMap::new()));
    let inside = Inside { events: events.clone(), wishes: wishes.clone(), main: path.clone() };
    let helper = Helper::new(inside, main);
    let address = NSURLComponents::new();
    address.setScheme(Some(&NSString::from_str(SCHEME)));
    address.setHost(Some(&NSString::from_str("page")));
    address.setPath(Some(&NSString::from_str(&path)));
    let address = address.URL()?;
    // SAFETY: all of it happens on the main thread, and the helper lives until the end of this function.
    let view = unsafe {
        let how = WKWebViewConfiguration::new(main);
        let store = WKWebsiteDataStore::nonPersistentDataStore(main);
        cut_off(&store);
        how.setWebsiteDataStore(&store);
        how.setURLSchemeHandler_forURLScheme(Some(ProtocolObject::from_ref(&*helper)), &NSString::from_str(SCHEME));
        let page = WKWebpagePreferences::new(main);
        page.setAllowsContentJavaScript(false);
        how.setDefaultWebpagePreferences(Some(&page));
        let place = CGRect::new(CGPoint::new(0., 0.), CGSize::new(width, width * 0.75));
        let view = WKWebView::initWithFrame_configuration(WKWebView::alloc(main), place, &how);
        view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*helper)));
        view.setAppearance(NSAppearance::appearanceNamed(NSAppearanceNameAqua).as_deref());
        view.loadRequest(&NSURLRequest::requestWithURL(&address));
        view
    };
    let mut patience = cx.background_executor().timer(PATIENCE).fuse();
    let mut made = None;
    loop {
        let event = futures::select_biased! {
            event = coming.next() => event,
            _ = patience => None,
        };
        match event {
            Some(Event::Wants(key)) => {
                let wish: Option<Wish> = wishes.borrow().get(&key).cloned();
                let Some(wish) = wish else { continue };
                // SAFETY: a plain question
                let wanted = path_of(unsafe { wish.request() }.URL().as_deref());
                if wanted == path {
                    wishes.borrow_mut().remove(&key);
                    answer(&wish, "text/html; charset=utf-8", Some(page.as_bytes()));
                    continue;
                }
                let (read, events) = (read.clone(), events.clone());
                let work = off(move || read(&wanted));
                cx.spawn(async move |_| {
                    let data = work.await;
                    let _ = events.unbounded_send(Event::Got(key, data));
                })
                .detach();
            }
            Some(Event::Got(key, data)) => {
                let wish = wishes.borrow_mut().remove(&key);
                if let Some(wish) = wish {
                    // SAFETY: a plain question
                    let kind = kind(&path_of(unsafe { wish.request() }.URL().as_deref()));
                    // What holds for the page holds for pages inside of it.
                    let page = data.as_ref().filter(|_| kind.contains("html"));
                    let page = page.map(|d| guarded(&String::from_utf8_lossy(d)));
                    let data = data.as_ref().map(|d| &d[..]);
                    answer(&wish, kind, page.as_ref().map(|p| p.as_bytes()).or(data));
                }
            }
            Some(Event::Loaded(true)) => {
                let events = events.clone();
                let done = RcBlock::new(move |data: *mut NSData, _: *mut NSError| {
                    // SAFETY: it is there or null, and copied before this ends.
                    let data = unsafe { data.as_ref() }.map(|d| d.to_vec());
                    let _ = events.unbounded_send(Event::Drawn(data));
                });
                // SAFETY: called on the main thread. Without a configuration it takes all of the page.
                unsafe { view.createPDFWithConfiguration_completionHandler(None, &done) };
            }
            Some(Event::Drawn(data)) => {
                made = data;
                break;
            }
            Some(Event::Loaded(false)) | None => break,
        }
    }
    // SAFETY: called on the main thread. Afterwards nobody waits for files.
    unsafe {
        view.stopLoading();
        view.setNavigationDelegate(None);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::guarded;

    #[test]
    fn rules_come_first_but_after_the_kind_of_page() {
        assert!(guarded("\n<!DOCTYPE html><html>").starts_with("<!DOCTYPE html><meta http-equiv"));
        assert!(guarded("<p>x").starts_with("<meta") && guarded("<p>x").ends_with("<p>x"));
        assert!(guarded("ü<ü").ends_with("ü<ü"));
        let page = "<LINK rel='preconnect' href=x>a<link rel=stylesheet href=y>b<link";
        assert!(guarded(page).ends_with(">a<link rel=stylesheet href=y>b"));
        for hidden in ["rel='pre&#99;onnect'", "title='stylesheet>' rel=preconnect", "title='>' rel=preload"] {
            assert!(!guarded(&format!("<link {hidden} href=x>")).contains("<link"), "{hidden}");
        }
    }
}
