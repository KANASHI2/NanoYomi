// No terminal beside the window in Windows release builds
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod browse;
mod catalog;
mod challenge;
mod cache_db;
mod covers;
mod downloads;
mod ext_settings;
mod extensions;
mod filters;
mod flow;
mod fonts;
mod glide;
mod global;
mod history;
mod host;
mod images;
mod input;
mod library;
mod manga;
mod menu;
mod migrate;
mod page_cache;
mod palette;
mod place;
mod portable;
mod reader;
mod registry;
mod rich;
mod saved;
mod scrollbar;
mod segmented;
mod settings;
mod sidebar;
mod solver;
mod store;
mod sync;
mod theme;
mod titlebar;
mod track;
mod tracking;
mod update;
mod webviews;

use browse::{Browse, OpenManga};
use catalog::Catalog;
use history::History;
use library::{GoBrowse, Library, Resume};
use registry::Registry;
use scrollbar::scrollbar;
use store::Store;
use gpui::{
    AnyElement, App, AppContext, AsyncApp, Bounds, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, RenderImage, SharedString, StatefulInteractiveElement, Styled, Subscription,
    Window, WindowBounds, WindowOptions, div, prelude::FluentBuilder, px, size,
};
use host::{Host, HostError};
use images::ImageCache;
use manga::{MangaEvent, MangaView};
use reader::{Reader, ReaderEvent};
use theme::rgb;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// mimalloc hands freed decode buffers back to macOS. The system allocator sat on 341 MB.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub use theme::{ACCENT, ACCENT_TEXT, BG, BODY, BORDER, FAINT, HOVER, LINE, MUTED, PANEL_BG, RULE, SURFACE, TEXT};

/// UI zoom. Every UI size goes through `u`. Reader pages use real pixels and don't zoom.
static ZOOM: AtomicU32 = AtomicU32::new(1f32.to_bits());

pub fn zoom() -> f32 {
    f32::from_bits(ZOOM.load(Ordering::Relaxed))
}

fn set_zoom(z: f32) {
    ZOOM.store(((z * 10.).round() / 10.).clamp(0.7, 2.0).to_bits(), Ordering::Relaxed);
}

pub fn u(v: f32) -> gpui::Pixels {
    px(v * zoom())
}

static SIDEBAR: AtomicU32 = AtomicU32::new(sidebar::WIDE.to_bits());

fn set_sidebar_width(w: f32) {
    SIDEBAR.store(w.to_bits(), Ordering::Relaxed);
}

/// The series panel's width once it stops sliding
static PANEL: AtomicU32 = AtomicU32::new(0);

static EXT_BANNER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn ext_banner_visible() -> bool {
    EXT_BANNER.load(Ordering::Relaxed)
}

/// The page width after a slide, so grids reflow once
pub fn content_width(window: &Window) -> f32 {
    let panel = f32::from_bits(PANEL.load(Ordering::Relaxed));
    let gaps = if theme::floating() { theme::MARGIN * (1. + panel / manga::PANEL) } else { 0. };
    let taken = f32::from_bits(SIDEBAR.load(Ordering::Relaxed)) + panel + gaps;
    f32::from(titlebar::viewport(window).width) - taken * zoom()
}

struct Assets;

const ICONS: [(&str, &[u8]); 38] = [
    ("icons/arrow-down.svg", include_bytes!("../assets/icons/arrow-down.svg")),
    ("icons/grid.svg", include_bytes!("../assets/icons/grid.svg")),
    ("icons/rows.svg", include_bytes!("../assets/icons/rows.svg")),
    ("icons/archive.svg", include_bytes!("../assets/icons/archive.svg")),
    ("icons/minus.svg", include_bytes!("../assets/icons/minus.svg")),
    ("icons/pause.svg", include_bytes!("../assets/icons/pause.svg")),
    ("icons/plus.svg", include_bytes!("../assets/icons/plus.svg")),
    ("icons/upload.svg", include_bytes!("../assets/icons/upload.svg")),
    ("icons/eye.svg", include_bytes!("../assets/icons/eye.svg")),
    ("icons/eye-off.svg", include_bytes!("../assets/icons/eye-off.svg")),
    ("icons/tracker-anilist-color.svg", include_bytes!("../assets/icons/tracker-anilist-color.svg")),
    ("icons/tracker-kitsu-color.svg", include_bytes!("../assets/icons/tracker-kitsu-color.svg")),
    ("icons/tracker-mangabaka-color.png", include_bytes!("../assets/icons/tracker-mangabaka-color.png")),
    ("icons/tracker-mangaupdates-color.svg", include_bytes!("../assets/icons/tracker-mangaupdates-color.svg")),
    ("icons/tracker-myanimelist-color.svg", include_bytes!("../assets/icons/tracker-myanimelist-color.svg")),
    ("icons/tracker-anilist.svg", include_bytes!("../assets/icons/tracker-anilist.svg")),
    ("icons/tracker-kitsu.svg", include_bytes!("../assets/icons/tracker-kitsu.svg")),
    ("icons/tracker-mangabaka.png", include_bytes!("../assets/icons/tracker-mangabaka.png")),
    ("icons/tracker-mangaupdates.svg", include_bytes!("../assets/icons/tracker-mangaupdates.svg")),
    ("icons/tracker-myanimelist.svg", include_bytes!("../assets/icons/tracker-myanimelist.svg")),
    ("icons/pin.svg", include_bytes!("../assets/icons/pin.svg")),
    ("icons/refresh.svg", include_bytes!("../assets/icons/refresh.svg")),
    ("icons/layout.svg", include_bytes!("../assets/icons/layout.svg")),
    ("icons/search.svg", include_bytes!("../assets/icons/search.svg")),
    ("icons/chevron.svg", include_bytes!("../assets/icons/chevron.svg")),
    ("icons/bookmark.svg", include_bytes!("../assets/icons/bookmark.svg")),
    ("icons/downloaded.svg", include_bytes!("../assets/icons/downloaded.svg")),
    ("icons/check.svg", include_bytes!("../assets/icons/check.svg")),
    ("icons/sidebar.svg", include_bytes!("../assets/icons/sidebar.svg")),
    ("icons/download.svg", include_bytes!("../assets/icons/download.svg")),
    ("icons/warning.svg", include_bytes!("../assets/icons/warning.svg")),
    ("icons/spy-hat.svg", include_bytes!("../assets/icons/spy-hat.svg")),
    ("icons/spy-glasses.svg", include_bytes!("../assets/icons/spy-glasses.svg")),
    ("icons/spy-lenses.svg", include_bytes!("../assets/icons/spy-lenses.svg")),
    ("icons/win-min.svg", include_bytes!("../assets/icons/win-min.svg")),
    ("icons/win-max.svg", include_bytes!("../assets/icons/win-max.svg")),
    ("icons/win-restore.svg", include_bytes!("../assets/icons/win-restore.svg")),
    ("icons/win-close.svg", include_bytes!("../assets/icons/win-close.svg")),
];

impl gpui::AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(ICONS.iter().find(|(p, _)| *p == path).map(|(_, b)| (*b).into()))
    }
    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

pub fn search_icon() -> impl IntoElement {
    gpui::svg().path("icons/search.svg").flex_none().size(u(16.)).text_color(rgb(FAINT))
}

/// The ✓ glyph falls back to a font where it looks like √, so draw it.
pub fn check(size: f32, color: u32) -> impl IntoElement {
    gpui::svg().path("icons/check.svg").flex_none().size(u(size)).text_color(rgb(color))
}

/// System font for the few Japanese labels, so no CJK font is bundled.
pub const CJK: &str = "Hiragino Sans";

fn load_fonts(cx: &App) {
    let fonts = [
        &include_bytes!("../fonts/BigShouldersDisplay-ExtraBold.ttf")[..],
        include_bytes!("../fonts/BigShouldersDisplay-Black.ttf"),
        include_bytes!("../fonts/IBMPlexSans-Regular.ttf"),
        include_bytes!("../fonts/IBMPlexSans-Medium.ttf"),
        include_bytes!("../fonts/IBMPlexSans-SemiBold.ttf"),
        include_bytes!("../fonts/IBMPlexMono-Regular.ttf"),
        include_bytes!("../fonts/IBMPlexMono-Medium.ttf"),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts.into_iter().map(std::borrow::Cow::Borrowed).collect()) {
        eprintln!("fonts: {e}");
    }
}

pub fn heading(title: &str, note: impl Into<SharedString>) -> impl IntoElement {
    div()
        .flex()
        .items_end()
        .gap_4()
        .min_w_0()
        .child(div().flex_none().font_family(crate::fonts::display()).font_weight(FontWeight::EXTRA_BOLD).text_size(u(28.)).child(title.to_uppercase()))
        .child(div().min_w_0().truncate().pb(u(5.)).font_family(crate::fonts::mono()).text_size(u(13.)).text_color(rgb(FAINT)).child(note.into()))
}

pub fn pill(id: &'static str, label: impl Into<SharedString>, primary: bool) -> gpui::Stateful<gpui::Div> {
    let d = div()
        .id(id)
        .h(u(44.))
        .px(u(20.))
        .rounded(u(22.))
        .flex()
        .items_center()
        .gap_3()
        .cursor_pointer()
        // Long names shorten instead of spilling out
        .max_w_full()
        .child(div().min_w_0().truncate().child(label.into()));
    if primary {
        d.bg(rgb(ACCENT)).text_color(rgb(theme::ON_ACCENT)).font_weight(FontWeight::SEMIBOLD).hover(|s| s.bg(rgb(ACCENT_TEXT)))
    } else {
        theme::outline(d).hover(|s| s.bg(rgb(HOVER)))
    }
}

pub(crate) struct Tip(pub SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(u(8.))
            .py(u(4.))
            .rounded(u(6.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(LINE))
            .text_size(u(12.))
            .text_color(rgb(TEXT))
            .child(self.0.clone())
    }
}

/// Hover-revealed button that clears a series' reading progress from History and Continue reading.
pub(crate) fn remove_history_button(
    id: impl Into<gpui::ElementId>,
    group: &'static str,
    overlay: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .group("rm-btn")
        .flex_none()
        .size(u(24.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        // Over a cover it needs its own backing to show on bright art
        .when(overlay, |d| d.absolute().top(u(6.)).right(u(6.)).size(u(26.)).rounded(u(13.)).bg(theme::alpha(theme::SHADE, 0xC8)).hover(|s| s.bg(rgb(theme::SHADE))))
        .invisible()
        .group_hover(group, |s| s.visible())
        .tooltip(|_, cx| cx.new(|_| Tip("Remove from history".into())).into())
        .child(
            gpui::svg()
                .path("icons/win-close.svg")
                .flex_none()
                .size(u(12.))
                .text_color(rgb(if overlay { theme::ON_SHADE } else { MUTED }))
                .group_hover("rm-btn", move |s| s.size(u(15.)).text_color(rgb(if overlay { theme::ON_SHADE } else { TEXT }))),
        )
}

/// Shared banner offering Undo after removing items from History or Continue reading.
pub(crate) fn history_undo_banner(
    id_prefix: &'static str,
    store: Entity<Store>,
    count: usize,
) -> gpui::AnyElement {
    let message = if count == 1 {
        "Removed 1 series from history.".into()
    } else {
        format!("Cleared {count} series from history.")
    };
    let undo_store = store.clone();
    div()
        .px(u(14.))
        .py(u(10.))
        .rounded(u(10.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(SURFACE))
        .flex()
        .items_center()
        .gap(u(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(u(13.))
                .text_color(rgb(BODY))
                .child(message),
        )
        .child(
            catalog::small_button(format!("{id_prefix}-undo"), "Undo", true).on_click(
                move |_, _, cx| {
                    undo_store.update(cx, |s, cx| s.undo_history(cx));
                },
            ),
        )
        .child(
            div()
                .id(format!("{id_prefix}-dismiss"))
                .flex_none()
                .size(u(24.))
                .rounded(u(12.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(rgb(MUTED))
                .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
                .child(gpui::svg().path("icons/win-close.svg").size(u(12.)).text_color(rgb(MUTED)))
                .on_click(move |_, _, cx| {
                    store.update(cx, |s, cx| s.dismiss_history_undo(cx));
                }),
        )
        .into_any_element()
}

#[derive(Clone)]
pub struct Source {
    pub host: Arc<Host>,
    pub id: String,
    pub name: String,
    /// Empty when the extension was removed.
    pub lang: String,
    pub base_url: String,
    /// False for a saved series whose extension was removed.
    pub installed: bool,
}

impl Source {
    pub async fn call(&self, cx: &mut AsyncApp, op: &str, mut params: Value) -> Result<Value, String> {
        params["source"] = self.id.clone().into();
        call(&self.host, cx, op, params).await
    }
}

/// One Cloudflare solve at a time. Requests that hit the same check wait and reuse its cookie.
// One lock for all sites. Per-host locks if two sites often challenge at once.
static SOLVING: async_lock::Mutex<()> = async_lock::Mutex::new(());

/// Calls the host, and on a Cloudflare check solves it (with the user's solver if one is set) and retries once.
pub async fn call(host: &Arc<Host>, cx: &mut AsyncApp, op: &str, params: Value) -> Result<Value, String> {
    call_raw(host, cx, op, params).await.map_err(|e| readable(&e))
}

/// Shown when a site wants a sign-in or its own check. Browse and the series page offer to open the site.
pub const NEEDS_SITE: &str = "The site wants you signed in or checked first. Open it, finish there, then try again.";

/// Shown when the site check was closed before it passed.
pub const CHECK_CLOSED: &str = "Verification was cancelled";

/// Host errors arrive as Java exceptions with a stack trace. Keep the message.
fn readable(e: &str) -> String {
    let line = e.lines().next().unwrap_or("").trim();
    if line.contains("HTTP error 401") || line.contains("Open in WebView") {
        return NEEDS_SITE.into();
    }
    if line.contains("HTTP error 429") {
        return "The site is limiting requests right now. Wait a minute, then try again.".into();
    }
    // The host joins every cause with arrows, and the first says enough.
    let line = line.split(" <- ").next().unwrap_or(line);
    match line.split_once(": ") {
        Some((class, msg)) if class.ends_with("Exception") && !class.contains(' ') => msg.into(),
        _ => line.into(),
    }
}

#[derive(Hash, PartialEq, Eq, Clone, Debug)]
struct UpdateKey {
    source: String,
    url: String,
    needs_details: bool,
    needs_chapters: bool,
    has_chapters: bool,
}

fn update_key(op: &str, params: &Value) -> Option<UpdateKey> {
    if op != "update" {
        return None;
    }
    Some(UpdateKey {
        source: params["source"].as_str()?.to_string(),
        url: params["manga"]["url"].as_str()?.to_string(),
        needs_details: params["needsDetails"].as_bool().unwrap_or(true),
        needs_chapters: params["needsChapters"].as_bool().unwrap_or(true),
        has_chapters: params["chapters"].as_array().is_some_and(|a| !a.is_empty()),
    })
}

type UpdateWaiters = HashMap<UpdateKey, Vec<futures::channel::oneshot::Sender<Result<Value, String>>>>;

static INFLIGHT_UPDATES: LazyLock<Mutex<UpdateWaiters>> = LazyLock::new(Mutex::default);

struct UpdateGuard(Option<UpdateKey>);

impl Drop for UpdateGuard {
    fn drop(&mut self) {
        if let Some(key) = self.0.take() {
            INFLIGHT_UPDATES.lock().unwrap().remove(&key);
        }
    }
}

async fn call_raw(host: &Arc<Host>, cx: &mut AsyncApp, op: &str, params: Value) -> Result<Value, String> {
    let Some(key) = update_key(op, &params) else {
        return call_raw_inner(host, cx, op, params).await;
    };
    loop {
        let rx = {
            let mut map = INFLIGHT_UPDATES.lock().unwrap();
            if let Some(waiters) = map.get_mut(&key) {
                let (tx, rx) = futures::channel::oneshot::channel();
                waiters.push(tx);
                Some(rx)
            } else {
                map.insert(key.clone(), Vec::new());
                None
            }
        };
        if let Some(rx) = rx {
            if let Ok(res) = rx.await {
                return res;
            }
            continue;
        }
        let mut guard = UpdateGuard(Some(key.clone()));
        let res = call_raw_inner(host, cx, op, params).await;
        guard.0 = None;
        if let Some(waiters) = INFLIGHT_UPDATES.lock().unwrap().remove(&key) {
            for tx in waiters {
                let _ = tx.send(res.clone());
            }
        }
        return res;
    }
}

async fn call_raw_inner(host: &Arc<Host>, cx: &mut AsyncApp, op: &str, params: Value) -> Result<Value, String> {
    let mut first = host.call(op, params.clone()).await;
    // Opening a series while the Library checks it would ask twice at once, which extensions refuse. Wait instead.
    for _ in 0..60 {
        match &first {
            Err(e) if e.to_string().contains("must not be called concurrently") => {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                first = host.call(op, params.clone()).await;
            }
            _ => break,
        }
    }
    match first {
        Err(HostError::Challenge { .. }) => {
            let _solving = SOLVING.lock().await;
            // Another request may have solved it while we waited.
            let (url, user_agent) = match host.call(op, params.clone()).await {
                Err(HostError::Challenge { url, user_agent }) => (url, user_agent),
                other => return other.map_err(|e| e.to_string()),
            };
            let attempt = match solver::url() {
                Some(base) => {
                    let url = url.clone();
                    cx.background_executor().spawn(async move { solver::running(&base).then(|| solver::solve(&base, &url)) }).await
                }
                None => None,
            };
            match attempt {
                Some(Ok(solved)) => {
                    let _ = host.set_cookies(&url, solved.cookies).await;
                    let _ = host.call("setUserAgent", serde_json::json!({ "url": url, "userAgent": solved.user_agent })).await;
                    match host.call(op, params.clone()).await {
                        Err(HostError::Challenge { .. }) => eprintln!("The solver's cookies didn't pass {url}, trying the webview"),
                        other => return other.map_err(|e| e.to_string()),
                    }
                }
                Some(Err(e)) => eprintln!("{e}, trying the webview"),
                None => {}
            }
            let solved = cx.update(|cx| challenge::solve(cx, host.clone(), url.clone(), challenge::browser_user_agent(user_agent)));
            if solved.await.unwrap_or(false) {
                match host.call(op, params.clone()).await {
                    Err(HostError::Challenge { .. }) => {
                        let _ = host.call("browserOnly", serde_json::json!({ "url": url })).await;
                        host.call(op, params).await.map_err(|e| e.to_string())
                    }
                    other => other.map_err(|e| e.to_string()),
                }
            } else {
                Err(CHECK_CLOSED.into())
            }
        }
        other => other.map_err(|e| e.to_string()),
    }
}

/// NANO_DEMO=<n> opens the nth popular series and pages through it (memory check).
#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn errors_read_like_sentences() {
        assert_eq!(super::readable("eu.kanade.tachiyomi.network.HttpException: HTTP error 503\n\tat x"), "HTTP error 503");
        assert!(super::readable("eu.kanade.tachiyomi.network.HttpException: HTTP error 429").starts_with("The site is limiting"));
        assert_eq!(super::readable("Verification was cancelled"), "Verification was cancelled");
        assert_eq!(super::readable("java.io.IOException: no luck <- java.io.IOException: no luck"), "no luck");
    }

    #[test]
    fn update_key_matches_equivalent_requests_only() {
        let req = |details: Option<bool>, chs: Vec<&str>| {
            let mut v = json!({
                "source": "7537715367149829912",
                "manga": { "url": "/m/1" },
                "chapters": chs.into_iter().map(|u| json!({ "url": u })).collect::<Vec<_>>(),
            });
            if let Some(d) = details {
                v["needsDetails"] = json!(d);
            }
            v
        };
        assert!(super::update_key("pages", &req(None, vec![])).is_none());
        let a = super::update_key("update", &req(None, vec!["/c1"])).unwrap();
        let b = super::update_key("update", &req(Some(true), vec!["/c1", "/c2"])).unwrap();
        let c = super::update_key("update", &req(Some(false), vec!["/c1"])).unwrap();
        let d = super::update_key("update", &req(Some(true), vec![])).unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
    }
}

/// FNV-1a, for file names that must stay the same across Rust versions (DefaultHasher can change).
pub fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

pub fn demo() -> Option<usize> {
    std::env::var("NANO_DEMO").ok().map(|v| v.parse().unwrap_or(0))
}

/// NANO_DEMO_MODE picks a screen state for testing, empty when unset.
pub fn demo_mode() -> String {
    std::env::var("NANO_DEMO_MODE").unwrap_or_default()
}

/// Frees the GPU copies. Pass the window if you're inside one, since GPUI can't reach it while it's borrowed.
pub fn drop_images(cx: &mut App, mut window: Option<&mut Window>, images: Vec<Arc<RenderImage>>) {
    for image in images {
        cx.drop_image(image, window.as_deref_mut());
    }
}

gpui::actions!(yomi, [Quit, ShowLibrary, ShowBrowse, ShowExtensions, ShowHistory, ShowSettings, Search, ToggleSidebar, ToggleFullscreen, ZoomIn, ZoomOut, ZoomReset]);

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Library,
    Updates,
    Search,
    Downloads,
    Saved,
    Browse,
    Extensions,
    History,
    Settings,
}

struct Root {
    cache: Entity<ImageCache>,
    store: Entity<Store>,
    registry: Entity<Registry>,
    tab: Tab,
    library: Entity<Library>,
    browse: Entity<Browse>,
    global: Entity<global::GlobalSearch>,
    catalog: Option<Entity<Catalog>>,
    history: Option<Entity<History>>,
    saved: Option<Entity<saved::Saved>>,
    settings: Option<Entity<settings::Settings>>,
    manga: Option<(Entity<MangaView>, Subscription)>,
    migrate: Option<(Entity<migrate::Migrate>, Subscription)>,
    reader: Option<(Entity<Reader>, Subscription)>,
    menu: Entity<menu::SeriesMenu>,
    palette: Option<palette::Palette>,
    /// A site check or sign-in shown over the window.
    check: Option<Entity<challenge::Check>>,
    check_sub: Option<Subscription>,
    /// An extension's view that wants a tap, by its view id.
    ext_check: Option<(i64, Entity<challenge::Check>, Subscription)>,
    banner: Entity<update::Banner>,
    ext_updates_dismissed: std::collections::HashSet<(String, String)>,
    /// The series panel that's sliding shut, kept until it's out of sight.
    closing: Option<Entity<MangaView>>,
    /// The last slide of the panel, and of the sidebar
    panel_slide: usize,
    sidebar_slide: usize,
    /// The right-clicked source, its package, and where
    pin_menu: Option<(String, String, gpui::Point<gpui::Pixels>)>,
    side_moves: sidebar::Reflow,
    side_scroll: gpui::ScrollHandle,
    /// Extension icons shown in the sidebar.
    icons: covers::Covers,
    focus: gpui::FocusHandle,
    _subs: Vec<Subscription>,
}

impl Root {
    fn new(host: Arc<Host>, data_dir: PathBuf, store: Store, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cache = cx.new(|_| ImageCache::new(images::BUDGET_BYTES));
        let store = cx.new(|_| store);
        sync::run(store.clone(), cx);
        set_zoom(store.read(cx).zoom());
        downloads::apply(&store.read(cx).prefs().download_dir, store.read(cx).prefs().download_format);
        downloads::set_limits(store.read(cx).prefs().download_sources, store.read(cx).prefs().download_pages);
        page_cache::set_cap_mb(store.read(cx).page_cache_mb());
        solver::set_url(store.read(cx).solver_url());
        set_sidebar_width(if store.read(cx).prefs().sidebar_collapsed { sidebar::NARROW } else { sidebar::WIDE });
        let registry = cx.new(|cx| Registry::new(host, data_dir.clone(), cx));
        let repos = store.read(cx).repos().to_vec();
        registry.update(cx, |r, cx| r.load_cached_index(repos, cx));
        let library = cx.new(|cx| Library::new(store.clone(), registry.clone(), cache.clone(), cx));
        let browse = cx.new(|cx| Browse::new(registry.clone(), store.clone(), cache.clone(), cx));
        let global = cx.new(|cx| global::GlobalSearch::new(registry.clone(), store.clone(), cache.clone(), cx));
        let menu = menu::init(store.clone(), cache.clone(), cx);
        let subs = vec![
            cx.subscribe_in(&menu, window, |this, _, ev: &OpenManga, window, cx| this.open_manga(ev, window, cx)),
            cx.subscribe_in(&menu, window, |this, _, ev: &saved::OpenSaved, window, cx| this.open_saved(ev, window, cx)),
            cx.subscribe_in(&menu, window, |this, _, ev: &Resume, window, cx| this.resume(ev, window, cx)),
            cx.observe(&registry, |this, _, cx| {
                this.sync_nsfw(cx);
                cx.notify();
            }),
            cx.subscribe(&menu, |this, _, ev: &menu::Select, cx| this.library.update(cx, |l, cx| l.pick_first((ev.0.clone(), ev.1.clone()), cx))),
            cx.subscribe_in(&browse, window, |this, _, ev: &OpenManga, window, cx| this.open_manga(ev, window, cx)),
            cx.subscribe_in(&global, window, |this, _, ev: &OpenManga, window, cx| this.open_manga(ev, window, cx)),
            cx.subscribe_in(&global, window, |this, _, ev: &global::SeeAll, window, cx| {
                this.show(Tab::Browse, window, cx);
                this.browse.update(cx, |b, cx| b.search_for(&ev.source_id, ev.query.clone(), cx));
            }),
            cx.subscribe_in(&library, window, |this, _, ev: &OpenManga, window, cx| this.open_manga(ev, window, cx)),
            cx.subscribe_in(&library, window, |this, _, ev: &Resume, window, cx| this.resume(ev, window, cx)),
            cx.subscribe_in(&library, window, |this, _, _: &GoBrowse, window, cx| this.show(Tab::Browse, window, cx)),
        ];
        let tab = match store.read(cx).prefs().start_on.as_str() {
            _ if demo().is_some() => Tab::Browse,
            "updates" => Tab::Updates,
            "history" => Tab::History,
            _ => Tab::Library,
        };
        // NANO_TAB=library|browse|extensions|history|settings|search starts on that tab (for testing).
        let tab = match std::env::var("NANO_TAB").as_deref() {
            Ok("library") => Tab::Library,
            Ok("browse") => Tab::Browse,
            Ok("extensions") => Tab::Extensions,
            Ok("history") => Tab::History,
            Ok("settings") => Tab::Settings,
            Ok("search") => Tab::Search,
            _ => tab,
        };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let banner = cx.new(|cx| update::Banner::new(store.clone(), cx));
        cx.spawn({
            let store = store.clone();
            async move |_, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                cx.update(|cx| update::check(store, false, cx));
            }
        })
        .detach();
        let registry_bg = registry.clone();
        let store_bg = store.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
            let _ = cx.update(|cx| {
                let (off, last, repos) = {
                    let s = store_bg.read(cx);
                    let p = s.prefs();
                    (p.ext_updates_off, p.last_ext_update_check, s.repos().to_vec())
                };
                let day_ms: i64 = 24 * 60 * 60 * 1000;
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                if off || now_ms - last < day_ms || repos.is_empty() {
                    return;
                }
                registry_bg.update(cx, |r, cx| r.refresh_index_daily(store_bg.clone(), cx));
            });
        })
        .detach();
        let mut root = Root { cache, store, registry, tab, library, browse, global, catalog: None, history: None, saved: None, settings: None, manga: None, migrate: None, reader: None, menu, palette: None, check: None, check_sub: None, ext_check: None, banner, ext_updates_dismissed: Default::default(), closing: None, panel_slide: 0, sidebar_slide: 0, pin_menu: None, side_moves: Default::default(), side_scroll: Default::default(), icons: Default::default(), focus, _subs: subs };
        // Start the same way tabs switch, so each screen's events are heard
        root.show(tab, window, cx);
        root
    }

    /// Remembers which sources the repos flag as 18+, or as mixing 18+ in, so they can be hidden.
    fn sync_nsfw(&mut self, cx: &mut Context<Self>) {
        let (nsfw, mixed): (Vec<String>, Vec<String>) = {
            let Some(index) = self.registry.read(cx).index.clone() else { return };
            // Only sources in use: installed ones, and ones a saved series came from.
            let mut used: std::collections::HashSet<String> = self.store.read(cx).all_series().iter().map(|s| s.source.clone()).collect();
            used.extend(self.registry.read(cx).sources.iter().map(|s| s.id.clone()));
            let ids = |flag: fn(&extensions::Ext) -> bool| -> Vec<String> {
                index.iter().filter(|e| flag(e)).flat_map(|e| e.source_ids.iter()).filter(|id| used.contains(*id)).cloned().collect()
            };
            (ids(|e| e.nsfw), ids(|e| e.mixed))
        };
        let p = self.store.read(cx).prefs();
        if nsfw.iter().all(|id| p.nsfw_sources.contains(id)) && mixed.iter().all(|id| p.mixed_sources.contains(id)) {
            return;
        }
        self.store.update(cx, |s, cx| {
            s.edit_prefs(cx, |p| {
                for (known, new) in [(&mut p.nsfw_sources, nsfw), (&mut p.mixed_sources, mixed)] {
                    for id in new {
                        if !known.contains(&id) {
                            known.push(id);
                        }
                    }
                }
            })
        });
    }

    fn zoom_by(&mut self, delta: f32, cx: &mut Context<Self>) {
        set_zoom(zoom() + delta);
        let z = zoom();
        self.store.update(cx, |s, cx| s.set_zoom(z, cx));
        cx.refresh_windows();
    }

    fn show(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.menu.update(cx, |m, cx| m.close(cx));
        self.library.update(cx, |l, cx| {
            l.updates_page = tab == Tab::Updates;
            l.stop_picking(cx);
            l.close_menu(window, cx);
            // Recount on coming back, in case files changed outside Nano
            l.on_disk.clear();
            cx.notify();
        });
        self.close_manga(cx);
        self.migrate = None;
        match tab {
            Tab::Extensions if self.catalog.is_none() => {
                let registry = self.registry.clone();
                let (store, cache) = (self.store.clone(), self.cache.clone());
                self.catalog = Some(cx.new(|cx| Catalog::new(registry, store, cache, cx)));
            }
            Tab::History if self.history.is_none() => {
                let (store, registry, cache) = (self.store.clone(), self.registry.clone(), self.cache.clone());
                let history = cx.new(|cx| History::new(store, registry, cache, cx));
                self._subs.push(cx.subscribe_in(&history, window, |this, _, ev: &Resume, window, cx| this.resume(ev, window, cx)));
                self._subs.push(cx.subscribe_in(&history, window, |this, _, ev: &OpenManga, window, cx| this.open_manga(ev, window, cx)));
                self.history = Some(history);
            }
            Tab::Saved => {
                if let Some(saved) = &self.saved {
                    saved.update(cx, |s, cx| s.rescan(cx));
                } else {
                    let (store, registry, cache) = (self.store.clone(), self.registry.clone(), self.cache.clone());
                    let saved = cx.new(|cx| saved::Saved::new(store, registry, cache, cx));
                    self._subs.push(cx.subscribe_in(&saved, window, |this, _, ev: &saved::OpenSaved, window, cx| this.open_saved(ev, window, cx)));
                    self.saved = Some(saved);
                }
            }
            Tab::Settings if self.settings.is_none() => {
                let (store, registry) = (self.store.clone(), self.registry.clone());
                self.settings = Some(cx.new(|cx| settings::Settings::new(store, registry, cx)));
            }
            _ => {}
        }
        cx.notify();
    }

    fn open_manga(&mut self, ev: &OpenManga, window: &mut Window, cx: &mut Context<Self>) {
        let (source, manga, cache, store) = (ev.source.clone(), ev.manga.clone(), self.cache.clone(), self.store.clone());
        let view = cx.new(|cx| MangaView::new(source, cache, store, manga, cx));
        self.attach_manga(view, window, cx);
    }

    fn open_saved(&mut self, ev: &saved::OpenSaved, window: &mut Window, cx: &mut Context<Self>) {
        let (source, manga, chapters, cache, store) = (ev.source.clone(), ev.manga.clone(), ev.chapters.clone(), self.cache.clone(), self.store.clone());
        let view = cx.new(|cx| MangaView::local(source, cache, store, manga, chapters, cx));
        self.attach_manga(view, window, cx);
    }

    fn attach_manga(&mut self, view: Entity<MangaView>, window: &mut Window, cx: &mut Context<Self>) {
        let sub = cx.subscribe_in(&view, window, |this, view, ev: &MangaEvent, window, cx| match ev {
            MangaEvent::Back => this.close_manga(cx),
            MangaEvent::Read { chapters, index, page } => {
                let (source, manga) = { let v = view.read(cx); (v.source.clone(), v.manga.clone()) };
                this.open_reader(source, manga, chapters.clone(), *index, *page, window, cx);
            }
            MangaEvent::Migrate => {
                let saved = { let v = view.read(cx); this.store.read(cx).get(&v.source.id, v.manga["url"].as_str().unwrap_or_default()).cloned() };
                if let Some(series) = saved {
                    this.open_migrate(series, window, cx);
                }
            }
        });
        if self.manga.is_none() {
            self.panel_slide = flow::start();
        }
        self.closing = None;
        self.manga = Some((view, sub));
        cx.notify();
    }

    fn close_manga(&mut self, cx: &mut Context<Self>) {
        let Some((view, _)) = self.manga.take() else { return };
        if let Some(saved) = &self.saved {
            saved.update(cx, |s, cx| s.rescan(cx));
        }
        self.closing = Some(view);
        self.panel_slide = flow::start();
        cx.notify();
    }

    fn open_migrate(&mut self, series: store::Series, window: &mut Window, cx: &mut Context<Self>) {
        let (registry, store, cache) = (self.registry.clone(), self.store.clone(), self.cache.clone());
        let view = cx.new(|cx| migrate::Migrate::new(series, &registry, store, cache, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, ev: &migrate::MigrateEvent, window, cx| {
            this.migrate = None;
            if let migrate::MigrateEvent::Done { source, manga } = ev {
                this.open_manga(&OpenManga { source: source.clone(), manga: manga.clone() }, window, cx);
            }
            cx.notify();
        });
        self.library.update(cx, |l, cx| l.stop_picking(cx));
        self.migrate = Some((view, sub));
        cx.notify();
    }

    fn resume(&mut self, ev: &Resume, window: &mut Window, cx: &mut Context<Self>) {
        self.open_reader(ev.source.clone(), ev.manga.clone(), ev.chapters.clone(), ev.index, ev.page, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_reader(
        &mut self,
        source: Source,
        manga: Value,
        chapters: Arc<Vec<Value>>,
        index: usize,
        page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (cache, store) = (self.cache.clone(), self.store.clone());
        let reader = cx.new(|cx| Reader::new(source, cache, store, manga, chapters, index, page, window, cx));
        let sub = cx.subscribe_in(&reader, window, |this, reader, _: &ReaderEvent, window, cx| {
            reader.update(cx, |r, cx| {
                r.release_all(Some(window), cx);
                r.leave_fullscreen(window);
            });
            this.reader = None;
            sync::run(this.store.clone(), cx);
            this.focus.focus(window, cx);
            cx.notify();
        });
        self.reader = Some((reader, sub));
        cx.notify();
    }

}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page(window, cx);
        titlebar::wrap(page, window)
    }
}

impl Root {
    fn set_theme(&self, cx: &App) {
        let prefs = self.store.read(cx).prefs();
        theme::set(&prefs.theme, prefs.floating, self.reader.is_some());
    }

    fn checking(&self, cx: &App) -> bool {
        self.check.iter().chain(self.ext_check.iter().map(|c| &c.1)).any(|c| c.read(cx).is_open())
    }

    fn extension_update_banner(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        EXT_BANNER.store(false, Ordering::Relaxed);
        if self.tab == Tab::Extensions
            || self.store.read(cx).prefs().ext_updates_off
            || self.migrate.is_some()
            || self.checking(cx)
            || update::pending(self.store.read(cx)).is_some()
        {
            return None;
        }
     let (todo, running) = self.registry.read(cx).updates();
     let failed = self.registry.read(cx).update_errors.len();
     if todo.is_empty() && running == 0 && failed == 0 {
         return None;
     }
     let updating = todo.is_empty() && running > 0;
     let show_error = failed > 0 && !updating;
     if !updating
         && !show_error
         && todo.iter().all(|e| {
             self.ext_updates_dismissed
                 .contains(&(e.pkg.clone(), e.version.clone()))
         })
     {
         return None;
     }
     let count = todo.len();
     let label = if show_error {
         if failed == 1 { "1 extension failed to update".to_string() } else { format!("{failed} extensions failed to update") }
     } else if updating {
         "Updating extensions…".to_string()
     } else if count == 1 {
         "1 extension update available".to_string()
     } else {
         format!("{count} extension updates available")
     };
     EXT_BANNER.store(true, Ordering::Relaxed);
        Some(
            div()
                .id("ext-update-banner")
                .absolute()
                .bottom(u(24. + library::bar_room()))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .occlude()
                        .flex()
                        .items_center()
                        .gap(u(18.))
                        .h(u(48.))
                        .pl(u(20.))
                        .pr(u(12.))
                        .when(updating, |d| d.pr(u(20.)))
                        .rounded(u(12.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(LINE))
                        .text_size(u(13.))
                        .child(div().flex_none().size(u(8.)).rounded_full().bg(rgb(ACCENT)))
                        .child(div().text_color(rgb(TEXT)).whitespace_nowrap().child(label))
                        .when(!updating, |d| {
                            d.child(
                                div()
                                    .id("ext-update-dismiss")
                                    .px(u(8.))
                                    .py(u(4.))
                                    .rounded(u(8.))
                                    .cursor_pointer()
                                    .text_color(rgb(MUTED))
                                    .hover(|s| s.text_color(rgb(TEXT)).bg(rgb(HOVER)))
                                    .child("Dismiss")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let (todo, _) = this.registry.update(cx, |r, _| {
                                            r.update_errors.clear();
                                            r.updates()
                                        });
                                        this.ext_updates_dismissed.extend(
                                            todo.into_iter().map(|e| (e.pkg, e.version)),
                                        );
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("ext-update-all")
                                    .h(u(30.))
                                    .px(u(14.))
                                    .flex()
                                    .items_center()
                                    .rounded(u(8.))
                                    .cursor_pointer()
                                    .bg(rgb(ACCENT))
                                    .text_color(rgb(theme::ON_ACCENT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .hover(|s| s.bg(rgb(ACCENT_TEXT)))
                                    .child(if show_error { "View in Extensions" } else { "Update all" })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if show_error {
                                            this.show(Tab::Extensions, window, cx);
                                        } else {
                                            let (todo, _) = this.registry.read(cx).updates();
                                            this.registry.update(cx, |r, cx| {
                                                for ext in todo {
                                                    r.install(ext, cx);
                                                }
                                            });
                                        }
                                    })),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        window.set_rem_size(u(16.));
        self.set_theme(cx);
        let root = div().relative().size_full().flex().bg(rgb(BG)).text_color(rgb(TEXT)).font_family(fonts::sans()).text_size(u(14.))
            .on_action(|_: &ToggleFullscreen, window, _| window.toggle_fullscreen());
        if let Some((reader, _)) = &self.reader {
            glide::stop(); // the reader glides on its own
            return root.child(reader.clone()).children(self.check.clone()).children(self.ext_check.as_ref().map(|c| c.1.clone()));
        }
        let screen: AnyElement = match self.tab {
            _ if self.migrate.is_some() => self.migrate.as_ref().unwrap().0.clone().into_any_element(),
            Tab::Library | Tab::Updates => self.library.clone().into_any_element(),
            Tab::Browse => self.browse.clone().into_any_element(),
            Tab::Search => self.global.clone().into_any_element(),
            Tab::Downloads => downloads::get(cx).into_any_element(),
            Tab::Saved => self.saved.clone().map(IntoElement::into_any_element).unwrap_or_else(|| div().into_any_element()),
            Tab::Extensions => self.catalog.clone().map(IntoElement::into_any_element).unwrap_or_else(|| div().into_any_element()),
            Tab::History => self.history.clone().map(IntoElement::into_any_element).unwrap_or_else(|| div().into_any_element()),
            Tab::Settings => self.settings.clone().map(IntoElement::into_any_element).unwrap_or_else(|| div().into_any_element()),
        };
        flow::tick();
        if flow::progress() < 1. {
            window.request_animation_frame();
        }
        let slid = flow::progress_of(self.panel_slide);
        if slid >= 1. {
            self.closing = None;
        }
        // The series slides open beside the grid, so you keep your place in it.
        let open = self.manga.is_some();
        let view = self.manga.as_ref().map(|(m, _)| m.clone()).or_else(|| self.closing.clone()).filter(|_| self.migrate.is_none());
        let panel = view.map(|view| {
            let (from, to) = if open { (0., manga::PANEL) } else { (manga::PANEL, 0.) };
            PANEL.store(to.to_bits(), Ordering::Relaxed);
            let w = from + (to - from) * slid;
            theme::side(div(), true)
                .flex_none()
                .relative()
                .overflow_hidden()
                // A fixed width pinned to the right, so it slides in whole instead of rewrapping.
                .child(div().absolute().top_0().bottom_0().right_0().w(u(manga::PANEL)).child(view))
                .when(theme::floating(), |d| d.child(theme::corners()).mr(u(theme::MARGIN * w / manga::PANEL)))
                .w(u(w))
        });
        if panel.is_none() {
            PANEL.store(0f32.to_bits(), Ordering::Relaxed);
        }
        let sidebar = self.sidebar(cx).into_any_element();
        let room = px(content_width(window));
        flow::set_room(room);
        root.track_focus(&self.focus)
            .child(glide::catcher())
            .on_action(cx.listener(|this, _: &ShowLibrary, window, cx| this.show(Tab::Library, window, cx)))
            .on_action(cx.listener(|this, _: &ShowBrowse, window, cx| this.show(Tab::Browse, window, cx)))
            .on_action(cx.listener(|this, _: &ShowExtensions, window, cx| this.show(Tab::Extensions, window, cx)))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| this.show(Tab::History, window, cx)))
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.show(Tab::Settings, window, cx)))
            .on_action(cx.listener(|this, _: &Search, window, cx| this.open_palette(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_by(0.1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_by(-0.1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom_by(1. - zoom(), cx)))
            .child(sidebar)
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                if ev.keystroke.key != "escape" {
                    return;
                }
                if this.menu.read(cx).is_open() {
                    cx.stop_propagation();
                    this.menu.update(cx, |m, cx| m.close(cx));
                } else if this.pin_menu.take().is_some() {
                    cx.stop_propagation();
                    cx.notify();
                } else if let Some(manga) = this.manga.as_ref().map(|(m, _)| m.clone()) {
                    cx.stop_propagation(); // or macOS would leave full screen too
                    if !manga.update(cx, |m, cx| m.close_overlay(cx)) {
                        this.close_manga(cx);
                    }
                } else if this.library.update(cx, |l, cx| l.escape(window, cx)) {
                    cx.stop_propagation();
                } else if !cfg!(target_os = "macos") && window.is_fullscreen() && !this.checking(cx) {
                    // macOS does this by itself
                    cx.stop_propagation();
                    window.toggle_fullscreen();
                }
            }))
            .child(div().flex_1().min_w_0().h_full().child(div().h_full().w(room).child(screen)))
            .children(panel)
            .child(self.menu.clone())
            .children(self.palette(cx))
            .children(self.check.clone())
            .children(self.ext_check.as_ref().map(|c| c.1.clone()))
            .children((!self.checking(cx)).then(|| self.banner.clone()))
            .children(self.extension_update_banner(cx))
    }
}

fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("NANO_DATA") {
        return dir.into();
    }
    if let Some(dir) = portable::data() {
        return dir;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let (dir, old) = if cfg!(target_os = "macos") {
        (home.join("Library/Application Support/Nano"), home.join("Library/Application Support/Yomi"))
    } else if cfg!(windows) {
        let appdata = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
        (appdata.join("Nano"), appdata.join("Yomi"))
    } else {
        (home.join(".local/share/nano"), home.join(".local/share/yomi"))
    };
    // The app used to be called Yomi. Move its library over once.
    if !dir.exists() && old.exists() {
        let _ = std::fs::rename(&old, &dir);
    }
    dir
}

#[cfg(target_os = "linux")]
fn webkit_flags() {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var("GDK_BACKEND").map_or(true, |b| !b.starts_with("x11"));
    if !wayland {
        return;
    }
    for key in ["WEBKIT_DISABLE_COMPOSITING_MODE", "WEBKIT_DISABLE_DMABUF_RENDERER"] {
        if std::env::var_os(key).is_none() {
            unsafe { std::env::set_var(key, "1") };
        }
    }
}

fn ask_to_update() {
    gpui_platform::application().with_assets(Assets).run(|cx: &mut App| {
        load_fonts(cx);
        cx.bind_keys([gpui::KeyBinding::new(if cfg!(target_os = "macos") { "cmd-q" } else { "ctrl-q" }, Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let (titlebar, decorations) = titlebar::options();
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(520.), px(300.)), cx))),
                titlebar: Some(titlebar),
                window_decorations: decorations,
                app_id: Some("app.nano.Reader".into()),
                ..Default::default()
            },
            |_, cx| cx.new(|_| update::TooOld),
        );
        cx.spawn(async move |cx| {
            if let Err(e) = opened.await {
                eprintln!("open window: {e}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}

fn main() {
    #[cfg(target_os = "linux")]
    webkit_flags();
    portable::check();
    let data_dir = data_dir();
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    // Before anything here is opened or written.
    if Store::too_new(&data_dir.join("library.json")) {
        return ask_to_update();
    }
    covers::set_cache_dir(data_dir.join("covers"));
    covers::set_custom_dir(data_dir.join("custom_covers"));
    cache_db::open(&data_dir.join("cache.db"));
    page_cache::set_dir(data_dir.join("pages"));
    downloads::set_dir(data_dir.join("downloads"));
    // Kagane serves JPEG XL, which `image` only decodes through this hook.
    jxl_oxide::integration::register_image_decoding_hook();
    fonts::set_dir(data_dir.join("fonts"));
    let first = Store::load(data_dir.join("library.json"));
    fonts::choose(&first.prefs().fonts);
    let heap_mb = first.prefs().host_heap_mb.unwrap_or_else(host::auto_heap_mb);
    let _ = host::LAUNCH_HEAP_MB.set(heap_mb);
    let host = Host::spawn(&host::host_bin(), &data_dir.join("host"), heap_mb)
        .unwrap_or_else(|e| panic!("start extension host {}: {e}", host::host_bin().display()));

    gpui_platform::application().with_assets(Assets).run(move |cx: &mut App| {
        load_fonts(cx);
        fonts::load(cx);
        downloads::init(cx);
        webviews::start(cx, host.clone());
        cx.bind_keys([
            gpui::KeyBinding::new("cmd-1", ShowLibrary, None),
            gpui::KeyBinding::new("cmd-2", ShowBrowse, None),
            gpui::KeyBinding::new("cmd-3", ShowExtensions, None),
            gpui::KeyBinding::new("cmd-4", ShowHistory, None),
            gpui::KeyBinding::new("cmd-5", ShowSettings, None),
            gpui::KeyBinding::new("cmd-,", ShowSettings, None),
            gpui::KeyBinding::new(if cfg!(target_os = "macos") { "cmd-k" } else { "ctrl-k" }, Search, None),
            gpui::KeyBinding::new(if cfg!(target_os = "macos") { "cmd-\\" } else { "ctrl-\\" }, ToggleSidebar, None),
            gpui::KeyBinding::new("f11", ToggleFullscreen, None),
            gpui::KeyBinding::new("cmd-=", ZoomIn, None),
            gpui::KeyBinding::new("cmd-+", ZoomIn, None),
            gpui::KeyBinding::new("cmd--", ZoomOut, None),
            gpui::KeyBinding::new("cmd-0", ZoomReset, None),
            gpui::KeyBinding::new(if cfg!(target_os = "macos") { "cmd-q" } else { "ctrl-q" }, Quit, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![gpui::Menu { name: "Nano".into(), items: vec![gpui::MenuItem::action("Quit Nano", Quit)], disabled: false }]);
        cx.on_window_closed(|cx, _| {
            // The hidden WebView window shouldn't keep the app open.
            if cx.windows().iter().all(|w| webviews::is_webview_window(cx, w.window_id())) {
                cx.quit();
            }
        })
        .detach();

        // NANO_CHALLENGE_TEST=<url> opens the challenge window for a manual check.
        if let Ok(url) = std::env::var("NANO_CHALLENGE_TEST") {
            let host = host.clone();
            cx.spawn(async move |cx| {
                let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
                let solved = cx.update(|cx| challenge::solve(cx, host, url, ua.into())).await;
                eprintln!("challenge solved: {solved:?}");
            })
            .detach();
        }

        let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
        let (titlebar, decorations) = titlebar::options();
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(titlebar),
                window_decorations: decorations,
                // Linux finds Nano's name and icon by this.
                app_id: Some("app.nano.Reader".into()),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Root::new(host, data_dir, first, window, cx)),
        );
        cx.spawn(async move |cx| {
            if let Err(e) = opened.await {
                eprintln!("open window: {e}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}
