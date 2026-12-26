//! Site checks and sign-ins in a web view inside the main window, with its cookies handed to the extension host.

use crate::catalog::small_button;
use crate::host::Host;
use crate::store::Store;
use crate::{LINE, RULE, TEXT, u};
use futures::channel::oneshot;
use crate::theme::rgb;
use gpui::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Render, Size,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, WindowHandle, div, px, };
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const PAGE_PASSED_JS: &str = r#"(() => {
  const challenge = /just a moment|attention required|un instant/i.test(document.title || '')
    || !!document.querySelector('#challenge-form, #challenge-running, #challenge-stage, #cf-challenge-running, [name="cf-turnstile-response"]');
  return document.readyState === 'complete' && !challenge && !!document.body && document.body.innerText.trim().length > 0;
})()"#;

/// The checkbox as [left, top, width, height], or [] once it's solved.
const WIDGET_JS: &str = r#"(() => {
  const input = document.querySelector('[name="cf-turnstile-response"]');
  if (input?.value) return [];
  const box = input?.parentElement;
  if (!box) return null;
  let r = box.getBoundingClientRect();
  if (r.width < 100 || r.height < 60) return null;
  if (r.top < 0 || r.left < 0 || r.bottom > innerHeight || r.right > innerWidth) {
    box.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
    r = box.getBoundingClientRect();
  }
  // Its frame is hidden from us, so trim a wide box to size.
  const style = getComputedStyle(box);
  const centred = /center|end|right/.test(style.justifyContent + ' ' + style.textAlign);
  const compact = r.height > 100;
  const width = centred ? r.width : Math.min(r.width, compact ? 150 : 300);
  const height = centred ? r.height : Math.min(r.height, compact ? 140 : 65);
  return [r.left, r.top, width, height].map(Math.round);
})()"#;

/// The checkbox alone is small enough to miss, so checks are zoomed in.
const ZOOM: f32 = 1.5;

const TIMEOUT: Duration = Duration::from_secs(120);
/// Most checks pass on their own by now. After this the window shows so you can click.
const SHOW_AFTER: Duration = Duration::from_secs(12);
/// Quick checks pass before this, so the pill only shows for slower ones.
const PILL_AFTER: Duration = Duration::from_secs(2);

/// A check closes itself when passed, a sign-in waits for you to close it.
enum Mode {
    Check(oneshot::Sender<bool>),
    SignIn(oneshot::Sender<()>),
    /// An extension's own view, borrowed while it wants a tap.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    Extension,
}

pub struct Check {
    // Dropped before the view, so it can put the view back first.
    #[cfg(not(target_os = "linux"))]
    crop: Option<crate::webviews::native::Crop>,
    webview: Rc<wry::WebView>,
    extension: bool,
    title: &'static str,
    shown: bool,
    waiting: bool,
    site: String,
    root: WeakEntity<crate::Root>,
    store: Entity<Store>,
    /// Set when the user closes the panel's own window.
    #[cfg(target_os = "linux")]
    closed: Arc<std::sync::atomic::AtomicBool>,
    /// The checkbox as last drawn. Its web view stays offscreen.
    #[cfg(target_os = "linux")]
    picture: Option<Arc<gpui::RenderImage>>,
    /// The checkbox to crop to, once the page has one.
    widget: Option<[f32; 4]>,
    /// Ticked, so it hides while the page finishes.
    solved: bool,
    _sub: Subscription,
}

impl Drop for Check {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        crate::webviews::native::close(&self.webview);
        // Destroying a view that has the keyboard leaves macOS delivering each unused key up to three times
        #[cfg(not(target_os = "linux"))]
        let _ = self.webview.focus_parent();
        // A borrowed view goes back the way it came.
        if self.extension {
            let _ = self.webview.zoom(1.);
        }
    }
}

pub fn browser_user_agent(_extension_agent: String) -> String {
    if cfg!(target_os = "macos") {
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Safari/605.1.15".into()
    } else {
        String::new()
    }
}

fn main_window(cx: &App) -> Option<WindowHandle<crate::Root>> {
    cx.windows().into_iter().find_map(|w| w.downcast::<crate::Root>())
}

/// Resolves true once the clearance cookie reaches the host. Errors if the user closes the panel.
pub fn solve(cx: &mut App, host: Arc<Host>, url: String, user_agent: String) -> oneshot::Receiver<bool> {
    let (tx, rx) = oneshot::channel();
    open(cx, host, url, user_agent, "Verify to continue", Mode::Check(tx));
    rx
}

/// Opens the site to sign in. Resolves once the panel is closed and its cookies are with the host.
pub fn browse(cx: &mut App, source: &crate::Source) -> oneshot::Receiver<()> {
    let (tx, rx) = oneshot::channel();
    let (host, url) = (source.host.clone(), source.base_url.clone());
    // Callers are click handlers, and the window can't be updated again until theirs returns.
    cx.defer(move |cx| open(cx, host, url, browser_user_agent(String::new()), "Sign in, then close this", Mode::SignIn(tx)));
    rx
}

fn open(cx: &mut App, host: Arc<Host>, url: String, user_agent: String, title: &'static str, mode: Mode) {
    let Some(main) = main_window(cx) else { return };
    let _ = main.update(cx, |root, window, cx| {
        let mut context = crate::webviews::context();
        let mut builder = crate::webviews::builder(&mut context).with_url(&url).with_bounds(rect(crate::titlebar::viewport(window)));
        if !user_agent.is_empty() {
            builder = builder.with_user_agent(&user_agent);
        }
        // Linux can't embed WebKitGTK in gpui's window, so the panel's view lives in its own window.
        #[cfg(target_os = "linux")]
        let built = crate::webviews::native::build(builder, 600., 724.);
        #[cfg(not(target_os = "linux"))]
        let built = builder.build_as_child(window);
        let webview = match built {
            Ok(wv) => wv,
            Err(e) => {
                eprintln!("system webview unavailable: {e}");
                return;
            }
        };
        let root_weak = cx.weak_entity();
        let store = root.store.clone();
        let check = cx.new(|cx| Check::new(Rc::new(webview), host, url, user_agent, title, mode, root_weak, store, window, cx));
        root.check_sub = Some(cx.observe(&check, |_, _, cx| cx.notify()));
        root.check = Some(check);
        cx.notify();
    });
}

/// Shows the extension view that wants a tap, or takes it down.
#[cfg(not(target_os = "linux"))]
pub fn sync_extension(cx: &mut App, shown: Option<(i64, Rc<wry::WebView>, Arc<Host>)>) {
    let Some(main) = main_window(cx) else { return };
    let _ = main.update(cx, |root, window, cx| {
        if root.ext_check.as_ref().map(|c| c.0) == shown.as_ref().map(|s| s.0) {
            return;
        }
        root.ext_check = shown.map(|(id, webview, host)| {
            let (root_weak, store) = (cx.weak_entity(), root.store.clone());
            let check = cx.new(|cx| Check::new(webview, host, String::new(), String::new(), "Verify to continue", Mode::Extension, root_weak, store, window, cx));
            let sub = cx.observe(&check, |_, _, cx| cx.notify());
            (id, check, sub)
        });
        cx.notify();
    });
}

impl Check {
    pub fn is_open(&self) -> bool {
        self.shown && !self.solved
    }

    #[allow(clippy::too_many_arguments)]
    fn new(webview: Rc<wry::WebView>, host: Arc<Host>, url: String, user_agent: String, title: &'static str, mode: Mode, root: WeakEntity<crate::Root>, store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Kept drawn off to the side so the page runs at full speed.
        crate::webviews::native::keep_running_hidden(&webview);
        #[cfg(not(target_os = "linux"))]
        let crop = crate::webviews::native::Crop::new(&webview, window);
        let sign_in = matches!(mode, Mode::SignIn(_));
        let extension = matches!(mode, Mode::Extension);
        #[cfg(target_os = "linux")]
        let can_crop = true;
        #[cfg(not(target_os = "linux"))]
        let can_crop = crop.is_some();
        if !sign_in && can_crop {
            let _ = webview.zoom(ZOOM.into());
        }
        let site = url.split("//").nth(1).and_then(|r| r.split('/').next()).unwrap_or(&url).to_string();
        let close_root = root.clone();
        #[cfg(target_os = "linux")]
        let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        #[cfg(target_os = "linux")]
        let watch_closed = closed.clone();

        // An extension watches its own page, so there are no cookies to wait for.
        let cookies = cx.spawn_in(window, async move |this, cx| {
            if extension {
                return;
            }
            let (mut tx, signed_in) = match mode {
                Mode::Check(tx) => (Some(tx), None),
                Mode::SignIn(done) => (None, Some(done)),
                Mode::Extension => (None, None),
            };
            // A stale clearance would look like an instant solve, so clear it and reload.
            let mut stale: Option<Vec<String>> = None;
            let started = std::time::Instant::now();
            // Two passing checks in a row count as solved.
            let passed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let agent = Arc::new(std::sync::Mutex::new(user_agent.clone()));
            let mut clear_ticks = 0;
            let mut shown = sign_in;
            let mut last = Vec::new();
            if sign_in {
                let _ = this.update(cx, |this: &mut Check, cx| {
                    this.shown = true;
                    cx.notify();
                });
            }
            let finish = |cx: &mut gpui::AsyncWindowContext| {
                let _ = close_root.update(cx, |r: &mut crate::Root, cx| {
                    r.check = None;
                    cx.notify();
                });
            };
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                #[cfg(target_os = "linux")]
                if watch_closed.load(Ordering::Relaxed) {
                    finish(cx);
                    if sign_in {
                        break;
                    }
                    return;
                }
                if !sign_in && !shown && started.elapsed() > PILL_AFTER {
                    let _ = this.update(cx, |this: &mut Check, cx| {
                        this.waiting = true;
                        cx.notify();
                    });
                }
                if !shown && started.elapsed() > SHOW_AFTER {
                    shown = true;
                    let _ = this.update(cx, |this: &mut Check, cx| {
                        this.shown = true;
                        cx.notify();
                    });
                }
                // Give up eventually, or every queued page waits behind it.
                if !sign_in && started.elapsed() > TIMEOUT {
                    finish(cx);
                    return;
                }
                // This errors once the panel is gone, which means the user closed it.
                let Ok(webview) = this.update(cx, |this: &mut Check, _| this.webview.clone()) else {
                    break;
                };
                // Read with the app unlocked, so it doesn't miss frames
                let cookies = webview.cookies_for_url(&url).unwrap_or_default();
                drop(webview);
                if sign_in {
                    last = cookies;
                    continue;
                }
                let old = cookies.iter().filter(|c| c.name() == "cf_clearance").map(|c| c.value().to_string()).collect::<Vec<_>>();
                let Some(stale) = &stale else {
                    if !old.is_empty() {
                        let _ = this.update(cx, |this: &mut Check, _| {
                            for c in cookies.iter().filter(|c| c.name() == "cf_clearance") {
                                let _ = this.webview.delete_cookie(c);
                            }
                            let _ = this.webview.load_url(&url);
                        });
                    }
                    stale = Some(old);
                    continue;
                };
                // Solved when a new clearance shows up, or the page stops being a challenge.
                clear_ticks = if passed.swap(false, Ordering::Relaxed) { clear_ticks + 1 } else { 0 };
                let p = passed.clone();
                let own_agent = user_agent.is_empty().then(|| agent.clone());
                let _ = this.update(cx, |this: &mut Check, _| {
                    if let Some(agent) = own_agent {
                        let _ = this.webview.evaluate_script_with_callback("navigator.userAgent", move |r| {
                            if let Ok(ua) = serde_json::from_str::<String>(&r) {
                                *agent.lock().unwrap() = ua;
                            }
                        });
                    }
                    crate::webviews::read_page(&this.webview, PAGE_PASSED_JS, move |r| {
                        if r == "true" {
                            p.store(true, Ordering::Relaxed);
                        }
                    })
                });
                if !old.iter().any(|v| !stale.contains(v)) && clear_ticks < 2 {
                    continue;
                }
                let passed_agent = agent.lock().unwrap().clone();
                if passed_agent.is_empty() {
                    continue;
                }
                // The full Set-Cookie form, which the host parses.
                let header_values = cookies.iter().map(|c| c.to_string()).collect();
                let ok = host.set_cookies(&url, header_values).await.is_ok()
                    // The webview passed with this agent, so the host keeps using it for the site.
                    && host.call("setUserAgent", serde_json::json!({ "url": url, "userAgent": passed_agent })).await.is_ok();
                if let Some(tx) = tx.take() {
                    let _ = tx.send(ok);
                }
                finish(cx);
                return;
            }
            // Closing the panel ends a sign-in, so hand over its cookies.
            let header_values = last.iter().map(|c| c.to_string()).collect();
            let _ = host.set_cookies(&url, header_values).await;
            let signed_in_agent = agent.lock().unwrap().clone();
            if !signed_in_agent.is_empty() {
                let _ = host.call("setUserAgent", serde_json::json!({ "url": url, "userAgent": signed_in_agent })).await;
            }
            if let Some(done) = signed_in {
                let _ = done.send(());
            }
        });
        cookies.detach();

        if !sign_in {
            Self::watch_widget(window, cx);
            #[cfg(target_os = "linux")]
            Self::draw_widget(crate::webviews::native::watch_drawing(&webview), window, cx);
        }

        let sub = cx.observe(&store, |_, _, cx| cx.notify());
        Check {
            webview,
            extension,
            title,
            shown: sign_in,
            waiting: false,
            site,
            root,
            store,
            #[cfg(target_os = "linux")]
            closed,
            #[cfg(not(target_os = "linux"))]
            crop,
            #[cfg(target_os = "linux")]
            picture: None,
            widget: None,
            solved: false,
            _sub: sub,
        }
    }

    /// Copies the checkbox into the app's window whenever it changes.
    #[cfg(target_os = "linux")]
    fn draw_widget(drawn: Rc<std::cell::Cell<bool>>, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_release(|this, cx| crate::drop_images(cx, None, this.picture.take().into_iter().collect())).detach();
        cx.spawn_in(window, async move |this, cx| {
            let mut last = None;
            loop {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                let open = this.update_in(cx, |this: &mut Check, window, cx| {
                    let Some(widget) = this.widget.filter(|_| this.shown && !this.solved) else { return };
                    if !drawn.replace(false) && last == Some(widget) {
                        return;
                    }
                    // None while the page has its own window.
                    let Some(picture) = crate::webviews::native::picture(&this.webview, widget) else {
                        drawn.set(true);
                        return;
                    };
                    last = Some(widget);
                    let old = this.picture.replace(picture);
                    crate::drop_images(cx, Some(window), old.into_iter().collect());
                    cx.notify();
                });
                if open.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The checkbox's picture, which passes the mouse on to the page.
    #[cfg(target_os = "linux")]
    fn drawn_widget(&self, at: (f32, f32), origin: (f32, f32), [ax, ay, aw, ah]: [f32; 4], cx: &mut Context<Self>) -> impl IntoElement {
        let send = move |this: &Self, action: i64, p: gpui::Point<Pixels>| {
            let (x, y) = (f32::from(p.x) - at.0 + ax, f32::from(p.y) - at.1 + ay);
            crate::webviews::native::touch(&this.webview, action, x.into(), y.into());
        };
        div()
            .id("check-widget")
            .occlude()
            .absolute()
            .left(px(at.0 - origin.0))
            .top(px(at.1 - origin.1))
            .w(px(aw))
            .h(px(ah))
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                send(this, 0, e.position);
            }))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(move |this, e: &gpui::MouseUpEvent, _, _| send(this, 1, e.position)))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(move |this, e: &gpui::MouseUpEvent, _, _| send(this, 1, e.position)))
            .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, _| send(this, if e.dragging() { 2 } else { 3 }, e.position)))
            .children(self.picture.clone().map(|p| gpui::img(p).size_full()))
    }

    fn watch_widget(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let answer = Arc::new(std::sync::Mutex::new(None::<Option<Vec<f32>>>));
            let started = std::time::Instant::now();
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let open = this.update(cx, |this: &mut Check, cx| {
                    if let Some(found) = answer.lock().unwrap().take() {
                        this.found(found, cx);
                    }
                    // Waits a moment for the checkbox before falling back to the whole page.
                    if this.extension && !this.shown && (this.widget.is_some() || started.elapsed() > Duration::from_secs(2)) {
                        this.shown = true;
                        cx.notify();
                    }
                    let answer = answer.clone();
                    crate::webviews::read_page(&this.webview, WIDGET_JS, move |r| {
                        *answer.lock().unwrap() = Some(serde_json::from_str(&r).ok().flatten());
                    });
                });
                if open.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn found(&mut self, found: Option<Vec<f32>>, cx: &mut Context<Self>) {
        // The page answers in its own pixels, before the zoom.
        let widget = found.as_deref().and_then(|f| <[f32; 4]>::try_from(f).ok()).map(|r| r.map(|v| v * ZOOM));
        // It drops out of the page while Cloudflare verifies, so the crop stays where it was.
        let widget = widget.or(self.widget);
        // No widget at all means the page is reloading, so a solved one stays solved.
        let solved = found.map_or(self.solved, |f| f.is_empty());
        if (widget, solved) == (self.widget, self.solved) {
            return;
        }
        #[cfg(not(target_os = "linux"))]
        if solved && !self.solved {
            if let Some(crop) = &self.crop {
                crop.give_keys_back();
            }
        }
        (self.widget, self.solved) = (widget, solved);
        cx.notify();
    }

    /// The checkbox to show on its own, if cropping works here.
    fn cropped(&self) -> Option<[f32; 4]> {
        #[cfg(not(target_os = "linux"))]
        if self.crop.is_none() {
            return None;
        }
        self.widget
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "linux"))]
        if self.extension {
            cx.defer(crate::webviews::cancel_shown);
            return;
        }
        let _ = self.root.update(cx, |r, cx| {
            r.check = None;
            cx.notify();
        });
    }

    /// Shows `frame` of the window, with the page's top left `offset` points above and left of it.
    fn place(&self, frame: [f32; 4], offset: (f32, f32), page: (f32, f32)) {
        let [x, y, w, h] = frame;
        #[cfg(not(target_os = "linux"))]
        if let Some(crop) = &self.crop {
            crop.place(&self.webview, frame, offset, page);
            return;
        }
        let _ = (w, h, offset);
        let _ = self.webview.set_bounds(bounds(x, y, page.0, page.1));
    }
}

/// The panel's rectangle, centred.
fn panel(viewport: Size<Pixels>) -> (f32, f32, f32, f32) {
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    let w = f32::from(u(600.)).min(vw - f32::from(u(48.)));
    let h = f32::from(u(780.)).min(vh - f32::from(u(48.)));
    ((vw - w) / 2., (vh - h) / 2., w, h)
}

impl Render for Check {
    #[allow(refining_impl_trait)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (x, y, w, h) = panel(crate::titlebar::viewport(window));
        let (left, top) = crate::titlebar::origin(window);
        let head = f32::from(u(56.));
        // Without a checkbox it still needs a window.
        #[cfg(target_os = "linux")]
        if !self.shown || self.solved || self.widget.is_some() {
            crate::webviews::native::hide_window(&self.webview);
        } else {
            let closed = self.closed.clone();
            crate::webviews::native::present(&self.webview, self.title, move || closed.store(true, Ordering::Relaxed));
        }
        let page = (w, h - head);
        let cropped = self.cropped();
        if self.shown && !self.solved {
            match cropped {
                Some([ax, ay, aw, ah]) => {
                    let view = crate::titlebar::viewport(window);
                    let box_x = left + (f32::from(view.width) - aw) / 2.;
                    let box_y = top + (f32::from(view.height) - ah) / 2.;
                    self.place([box_x.round(), box_y.round(), aw, ah], (ax, ay), page);
                    // Only a dim behind it, and a click there closes it.
                    let outside = div()
                        .id("check-outside")
                        .occlude()
                        .absolute()
                        .inset_0()
                        .bg(gpui::rgba(0x000000CC))
                        .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
                    #[cfg(target_os = "linux")]
                    let outside = outside.child(self.drawn_widget((box_x.round(), box_y.round()), (left, top), [ax, ay, aw, ah], cx));
                    return outside.into_any_element();
                }
                None => self.place([left + x, top + y + head, w, h - head], (0., 0.), page),
            }
        } else {
            // Off to the side at full size so the page lays out normally.
            self.place([-10000., 0., w, h - head], (0., 0.), page);
            if !self.waiting || self.solved {
                return div().into_any_element();
            }
            return div()
                .id("check-pill")
                .occlude()
                .absolute()
                .bottom(u(if crate::update::pending(self.store.read(cx)).is_some() || crate::ext_banner_visible() { 24. + 52. } else { 24. }))
                .right(u(24.))
                .h(u(40.))
                .pl(u(16.))
                .pr(u(5.))
                .gap(u(12.))
                .flex()
                .items_center()
                .rounded(u(20.))
                .bg(rgb(crate::SURFACE))
                .border_1()
                .border_color(rgb(LINE))
                .text_size(u(13.))
                .text_color(rgb(crate::MUTED))
                .child(format!("Checking {}…", self.site))
                .child(small_button("check-show", "Show now", false).on_click(cx.listener(|this, _, _, cx| {
                    this.shown = true;
                    cx.notify();
                })))
                .into_any_element();
        }
        div()
            .id("check-scrim")
            .occlude()
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x0000008C))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(w))
                    .h(px(h))
                    .flex()
                    .flex_col()
                    .bg(rgb(crate::SURFACE))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded(u(12.))
                    .overflow_hidden()
                    .child(
                        div()
                            .h(px(head))
                            .flex_none()
                            .px(u(20.))
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(rgb(RULE))
                            .child(div().flex_1().min_w_0().truncate().text_size(u(16.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(TEXT)).child(self.title))
                            .child(small_button("check-close", "Close", false).on_click(cx.listener(|this, _, _, cx| this.close(cx)))),
                    ),
            )
            .into_any_element()
    }
}

fn bounds(x: f32, y: f32, w: f32, h: f32) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::LogicalPosition::new(f64::from(x), f64::from(y)).into(),
        size: wry::dpi::LogicalSize::new(f64::from(w), f64::from(h)).into(),
    }
}

fn rect(s: Size<Pixels>) -> wry::Rect {
    bounds(0., 0., f32::from(s.width), f32::from(s.height))
}
