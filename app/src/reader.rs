//! Only pages near the reading position stay decoded, in both modes.
//! Pages come through the extension, so its own image handling (decryption, unscrambling) applies.

use crate::images::{self, ImageCache, Picture, picture_size};
use crate::page_cache;
use crate::store::{Progress, Store, now_ms};
use crate::{BG, BODY, HOVER, LINE, MUTED, SURFACE, Source, TEXT, drop_images, pill};
use crate::theme::rgb;
use gpui::{
    Animation, AnimationExt, AnyElement, Bounds, Context, DispatchPhase, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement, Pixels, Point, Render, ScrollEvent, ScrollStrategy, SharedString, Size, StatefulInteractiveElement, Styled, StyledImage,
    UniformListScrollHandle, Window, canvas, div, img, list, point, prelude::FluentBuilder, px, relative,
    uniform_list, LineCap, PathBuilder, PathStyle, StrokeOptions,
};
use serde_json::{Value, json};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// Webtoons read better as a column than stretched across a wide window.
const COLUMN_MAX: f32 = 900.;
const KEY_STEP: f32 = 120.;
const WHEEL_STEP: f32 = 80.;
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 3.;
const ZOOM_STEP: f32 = 0.25;
/// A page's height next to its width, until known
const PAGE_RATIO: f32 = 1.42;
/// The default zooms Settings offers, in percent
pub const ZOOMS: [u32; 6] = [50, 75, 100, 125, 150, 200];
/// How long one page may take before it's given up on.
const PAGE_TIMEOUT: Duration = Duration::from_secs(45);
/// How many pages download at once.
const PARALLEL: usize = 3;
const RETRY_AFTER: Duration = Duration::from_secs(3);
/// Held until the host reports progress.
const NO_PROGRESS: u8 = u8::MAX;
pub const PAGE_GAPS: [(u32, &str); 4] = [(0, "None"), (8, "Small"), (16, "Medium"), (24, "Large")];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Paged,
    Vertical,
}

pub enum ReaderEvent {
    Close,
}

/// The panel open above the toolbar.
#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Chapters,
    Layout,
    Keys,
}

#[derive(Clone, Copy)]
struct Segment {
    chapter: usize,
    start: usize,
    len: usize,
}

/// How the vertical strip moves, in page widths
#[derive(Default)]
struct Track {
    top: usize,
    offset: f32,
    /// The page width in px, so resizing isn't a move
    col: f32,
    up: bool,
    /// How far it has gone against `up`
    back: f32,
    /// The top page was entered from its end
    from_below: bool,
    /// How far down the top page the slider landed, 0 to 1
    landed: Option<f32>,
    /// Reading up, with one page filling the screen
    above: bool,
    /// The ratio each page was last laid out with
    laid: HashMap<usize, f32>,
}

impl Track {
    /// Turns only after `slack`, so a nudge back is ignored
    fn follow(&mut self, top: usize, offset: f32, slack: f32) {
        let moved = match top.cmp(&self.top) {
            std::cmp::Ordering::Less => f32::NEG_INFINITY,
            std::cmp::Ordering::Equal => offset - self.offset,
            std::cmp::Ordering::Greater => f32::INFINITY,
        };
        if top != self.top {
            self.from_below = top < self.top;
            self.landed = None;
        } else if let (Some(part), Some(laid)) = (&mut self.landed, self.laid.get(&top)) {
            *part += moved / laid;
        }
        (self.top, self.offset) = (top, offset);
        if moved == 0. {
            return;
        }
        self.back = if (moved < 0.) == self.up { 0. } else { self.back + moved.abs() };
        if self.back > slack {
            (self.up, self.back) = (!self.up, 0.);
        }
    }

    /// The slider moved to `part` of the way down a page
    fn land(&mut self, top: usize, offset: f32, slack: f32, part: f32, ratio: f32) {
        self.follow(top, offset, slack);
        self.from_below = false;
        self.landed = Some(part);
        self.laid.insert(top, ratio);
    }

    /// How far to move to keep a page's end in place
    fn hold(&self, ratio: f32) -> f32 {
        let laid = self.laid.get(&self.top).copied().unwrap_or(ratio);
        if self.from_below { ratio - laid } else { 0. }
    }
}

pub struct Reader {
    source: Source,
    cache: Entity<ImageCache>,
    store: Entity<Store>,
    manga: Value,
    chapters: Arc<Vec<Value>>,
    /// Lists are newest first, so the next chapter is `chapter - 1`.
    chapter: usize,
    pages: Vec<Value>,
    page: usize,
    mode: Mode,
    /// Paged mode turns right to left: the left arrow and left side go forward.
    rtl: bool,
    /// Paged mode shows two portrait pages side by side when available.
    double_page: bool,
    /// Double mode shows the first page alone, which moves every pair after it by one.
    shift_pages: bool,
    /// Space in px between side-by-side pages (double mode) and stacked pages (vertical mode).
    page_gap: u32,
    strip: ListState,
    track: Track,
    /// Page sizes, kept after their pictures are dropped
    sizes: HashMap<String, (u32, u32)>,
    inflight: HashSet<usize>,
    /// Pages that failed. They're retried when the reader moves.
    failed: HashSet<usize>,
    /// Pages already fetched since the reader last moved
    fetched: HashSet<usize>,
    /// Pages already retried once since the reader last moved.
    retried: HashSet<usize>,
    /// Percent of each requested page that has arrived.
    loading: HashMap<usize, Arc<AtomicU8>>,
    /// Bumped on chapter or mode change so late results get dropped.
    generation: u64,
    viewport: Size<Pixels>,
    scale: f32,
    status: SharedString,
    focus: FocusHandle,
    /// The overlay shows until `chrome_until`. `chrome_gen` cancels old hide timers.
    chrome: bool,
    chrome_until: Instant,
    chrome_gen: u64,
    scrubbing: bool,
    /// Where the pointer holds the slider, from 0 to 1
    scrub_at: f32,
    menu: Option<Menu>,
    chapter_scroll: UniformListScrollHandle,
    glide: f32,
    glide_at: Instant,
    stay_fullscreen: bool,
    refit: bool,
    decoded_for: Size<Pixels>,
    /// Page zoom, apart from the app's own
    zoom: f32,
    /// This series' own zoom, or None for the default
    own_zoom: Option<f32>,
    /// How far the zoomed page's centre sits from the window's centre
    pan: Point<f32>,
    shown: (usize, usize),
    /// The zoom pages are decoded for, and the ones still waiting to be redone for it
    decoded_zoom: f32,
    stale: HashSet<usize>,
    zoom_gen: u64,
    /// Why the browser didn't open, until the next chapter.
    notice: Option<SharedString>,
    /// The toolbar's right edge when last drawn.
    bar_right: Rc<Cell<f32>>,
    segments: Vec<Segment>,
    strip_gen: u64,
    next_loading: bool,
    next_failed: Option<SharedString>,
    next_empty: bool,
}

impl EventEmitter<ReaderEvent> for Reader {}

impl Drop for Reader {
    fn drop(&mut self) {
        page_cache::clear_incognito();
    }
}

impl Reader {
    pub fn new(
        source: Source,
        cache: Entity<ImageCache>,
        store: Entity<Store>,
        manga: Value,
        chapters: Arc<Vec<Value>>,
        index: usize,
        page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let vertical = crate::demo_mode() == "vertical" || store.read(cx).prefs().vertical_reader;
        let mode = if vertical { Mode::Vertical } else { Mode::Paged };
        let rtl = store.read(cx).prefs().right_to_left;
        let double_page = store.read(cx).prefs().double_page;
        let shift_pages = store.read(cx).prefs().shift_pages;
        let page_gap = store.read(cx).prefs().page_gap;
        let own_zoom = store.read(cx).get(&source.id, manga["url"].as_str().unwrap_or_default()).and_then(|s| s.reader_zoom);
        let zoom = start_zoom(own_zoom, store.read(cx).prefs().reader_zoom);
        let mut this = Reader {
            source,
            cache,
            store,
            manga,
            chapters,
            chapter: index,
            pages: vec![],
            page: 0,
            mode,
            rtl,
            double_page,
            shift_pages,
            page_gap,
            segments: vec![],
            strip_gen: 0,
            next_loading: false,
            next_failed: None,
            next_empty: false,
            strip: ListState::new(0, ListAlignment::Top, px(1500.)),
            track: Track::default(),
            sizes: HashMap::new(),
            inflight: HashSet::new(),
            failed: HashSet::new(),
            fetched: HashSet::new(),
            retried: HashSet::new(),
            loading: HashMap::new(),
            generation: 0,
            viewport: crate::titlebar::viewport(window),
            scale: window.scale_factor(),
            status: "".into(),
            notice: None,
            bar_right: Rc::default(),
            focus,
            chrome: false,
            chrome_until: Instant::now(),
            chrome_gen: 0,
            scrubbing: false,
            scrub_at: 0.,
            menu: None,
            chapter_scroll: UniformListScrollHandle::new(),
            glide: 0.,
            glide_at: Instant::now(),
            // Mac windows can be full screen without the reader
            stay_fullscreen: cfg!(target_os = "macos") && window.is_fullscreen(),
            refit: false,
            decoded_for: crate::titlebar::viewport(window),
            zoom,
            own_zoom,
            pan: point(0., 0.),
            shown: (usize::MAX, 0),
            decoded_zoom: zoom.max(1.),
            stale: HashSet::new(),
            zoom_gen: 0,
        };
        if this.store.read(cx).prefs().reader_fullscreen && !window.is_fullscreen() {
            window.toggle_fullscreen();
            this.refit = true;
        }
        this.show_chrome(Duration::from_secs(1), cx);
        this.open_chapter(index, page, cx);
        if crate::demo().is_some() {
            this.run_demo(window, cx);
        }
        this
    }

    fn show_chrome(&mut self, for_: Duration, cx: &mut Context<Self>) {
        self.chrome = true;
        self.chrome_until = Instant::now() + for_;
        self.schedule_hide(cx);
    }

    pub fn leave_fullscreen(&self, window: &mut Window) {
        if !self.stay_fullscreen && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }

    /// Zooms, and keeps the new zoom for this series.
    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        if zoom != self.zoom {
            self.own_zoom = Some(zoom);
            self.apply_zoom(zoom, cx);
        }
    }

    /// Goes back to the default zoom from Settings.
    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.own_zoom = None;
        let zoom = start_zoom(None, self.store.read(cx).prefs().reader_zoom);
        self.apply_zoom(zoom, cx);
    }

    fn apply_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let ratio = zoom / self.zoom;
        self.zoom = zoom;
        self.pan = point(self.pan.x * ratio, self.pan.y * ratio);
        if self.mode == Mode::Vertical {
            self.strip.remeasure();
        }
        self.chrome = true;
        self.chrome_until = self.chrome_until.max(Instant::now() + Duration::from_secs(2));
        self.schedule_hide(cx);

        // Sharpen once the zoom settles, keeping the old pictures up until the new ones arrive
        self.zoom_gen += 1;
        let generation = self.zoom_gen;
        let (store, source, own) = (self.store.clone(), self.source.id.clone(), self.own_zoom);
        let url = self.manga["url"].as_str().unwrap_or_default().to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            // Saves even if the reader closed meanwhile
            if this.read_with(cx, |this, _| this.zoom_gen == generation).unwrap_or(true) {
                store.update(cx, |s, cx| s.set_reader_zoom(&source, &url, own, cx));
            }
            let _ = this.update(cx, |this, cx| {
                if this.zoom_gen == generation && this.zoom.max(1.) != this.decoded_zoom {
                    this.decoded_zoom = this.zoom.max(1.);
                    if !this.pages.is_empty() {
                        this.stale = (0..this.pages.len()).collect();
                        this.inflight.clear();
                        this.generation += 1;
                        this.sync(None, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Cmd or Ctrl with the wheel zooms, and otherwise the wheel moves around a zoomed page
    fn on_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = ev.delta.pixel_delta(px(WHEEL_STEP));
        if ev.modifiers.secondary(cx) {
            cx.stop_propagation();
            self.set_zoom(self.zoom * (f32::from(delta.y) / 600.).exp(), cx);
            return;
        }
        self.pan.x += f32::from(delta.x);
        match self.mode {
            Mode::Paged => self.pan.y += f32::from(delta.y),
            // GPUI scrolls 20 px per wheel notch, so notches glide and trackpads stay native
            Mode::Vertical if !ev.delta.precise() => {
                cx.stop_propagation();
                self.glide_by(-f32::from(delta.y), cx);
            }
            Mode::Vertical => {}
        }
        cx.notify();
    }

    fn glide_by(&mut self, dy: f32, cx: &mut Context<Self>) {
        if self.glide == 0. {
            self.glide_at = Instant::now();
        }
        self.glide = crate::glide::add(self.glide, dy);
        cx.notify();
    }

    fn extend_chrome(&mut self, cx: &mut Context<Self>) {
        if self.chrome {
            self.chrome_until = self.chrome_until.max(Instant::now()) + Duration::from_secs(5);
            self.schedule_hide(cx);
        }
    }

    fn toggle_chrome(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu {
            self.toggle_menu(menu, cx);
        } else if self.chrome {
            self.chrome = false;
            self.chrome_gen += 1;
            cx.notify();
        } else {
            self.show_chrome(Duration::from_secs(5), cx);
        }
    }

    fn schedule_hide(&mut self, cx: &mut Context<Self>) {
        self.chrome_gen += 1;
        let (generation, until) = (self.chrome_gen, self.chrome_until);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(until.saturating_duration_since(Instant::now())).await;
            let _ = this.update(cx, |this, cx| {
                if this.chrome_gen == generation {
                    this.chrome = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn key(&self, i: usize) -> String {
        let s = self.segment(i);
        let url = self.chapters[s.chapter]["url"].as_str().unwrap_or_default();
        format!("page:{:?}:{}#{}", self.mode, url, i - s.start)
    }

    fn segment(&self, i: usize) -> Segment {
        self.segments
            .iter()
            .rev()
            .find(|s| i >= s.start)
            .copied()
            .unwrap_or(Segment {
                chapter: self.chapter,
                start: 0,
                len: self.pages.len(),
            })
    }

    fn column_width(&self) -> f32 {
        f32::from(self.viewport.width).min(COLUMN_MAX)
    }

    /// `usize::MAX` opens the chapter at its last page.
    fn open_chapter(&mut self, index: usize, start: usize, cx: &mut Context<Self>) {
        self.notice = None;
        self.release_all(None, cx);
        self.chapter = index;
        self.pages.clear();
        self.page = 0;
        self.segments.clear();
        self.strip_gen += 1;
        self.next_loading = false;
        self.next_failed = None;
        self.next_empty = false;
        self.stale.clear();
        self.inflight.clear();
        self.loading.clear();
        self.generation += 1;
        self.glide = 0.;
        self.strip.reset(0);
        self.track = Track::default();
        self.sizes.clear();
        self.status = "Loading chapter…".into();
        cx.notify();
        let generation = self.generation;
        let source = self.source.clone();
        let chapter = self.chapters[index].clone();
        let title = self.manga["title"].as_str().unwrap_or_default().to_string();
        let url = chapter["url"].as_str().unwrap_or_default();
        let start = start_page(
            self.store.read(cx).get(&self.source.id, self.manga["url"].as_str().unwrap_or_default()),
            url,
            start,
        );
        cx.spawn(async move |this, cx| {
            // A downloaded chapter reads from disk, with no network at all.
            let local = { let (source, chapter) = (source.clone(), chapter.clone()); cx.background_executor().spawn(async move { crate::downloads::local_pages(&source, &title, &chapter) }).await };
            let result = match local {
                Some(files) => Ok(Value::Array(files.into_iter().map(|f| json!({ "local": f })).collect())),
                None => source.call(cx, "pages", json!({ "chapter": chapter })).await,
            };
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(v) => {
                        this.pages = v.as_array().cloned().unwrap_or_default();
                        this.segments = vec![Segment {
                            chapter: index,
                            start: 0,
                            len: this.pages.len(),
                        }];
                        if this.pages.is_empty() {
                            this.status = "This chapter has no pages".into();
                        } else {
                            // Turning back into a chapter lands on the same pair as reading forward
                            this.page = if start == usize::MAX && this.mode == Mode::Paged && this.double_page {
                                last_lead(this.pages.len(), this.shift_pages)
                            } else {
                                start.min(this.pages.len() - 1)
                            };
                            this.strip.reset(this.pages.len() + 1);
                            if this.page > 0 {
                                this.strip.scroll_to(ListOffset { item_ix: this.page, offset_in_item: px(0.) });
                            }
                            this.status = "Loading page…".into();
                            this.sync(None, cx);
                        }
                    }
                    Err(e) => this.status = e.into(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_screenshot(&mut self, cx: &mut Context<Self>) {
        if self.pages.is_empty() || self.page >= self.pages.len() {
            return;
        }
        let end = if self.showing_pair(cx) {
            (self.page + 1).min(self.pages.len() - 1)
        } else {
            self.page
        };
        let items: Vec<(Value, usize, String)> = (self.page..=end)
            .map(|i| {
                let seg = self.segment(i);
                let local_page = i.saturating_sub(seg.start) + 1;
                let ch_name = crate::downloads::valid_name(
                    self.chapters[seg.chapter]["name"].as_str().unwrap_or("chapter"),
                    80,
                );
                (self.pages[i].clone(), local_page, ch_name)
            })
            .collect();
        let manga_title = crate::downloads::valid_name(
            self.manga["title"].as_str().unwrap_or("manga"),
            80,
        )
        .trim_end_matches([' ', '.'])
        .to_string();
        let dir = screenshot_dir(&self.store.read(cx).prefs().screenshot_dir);
        let incognito = self.store.read(cx).prefs().incognito;

        cx.spawn(async move |this, cx| {
            let result: Result<Vec<PathBuf>, String> = cx
                .background_executor()
                .spawn(async move {
                    let mut prepared = Vec::with_capacity(items.len());
                    for (page, local_page, ch_name) in items {
                        let local = page["local"].as_str().map(PathBuf::from);
                        let bytes = match local {
                            Some(file) => std::fs::read(file).map_err(|e| e.to_string())?,
                            None => {
                                let key = page.to_string();
                                if incognito {
                                    page_cache::get_incognito(&key)
                                } else {
                                    page_cache::get(&key)
                                }
                                .ok_or_else(|| "Page not downloaded yet".to_string())?
                            }
                        };
                        let ext = if is_jxl(&bytes) {
                            "jxl"
                        } else {
                            image::guess_format(&bytes)
                                .ok()
                                .and_then(|f| f.extensions_str().first().copied())
                                .unwrap_or("png")
                        };
                        let stem = format!("{ch_name} - p{local_page:03}");
                        prepared.push((bytes, stem, ext));
                    }

                    let manga_dir = dir.join(&manga_title);
                    std::fs::create_dir_all(&manga_dir).map_err(|e| e.to_string())?;
                    let mut saved = Vec::with_capacity(prepared.len());
                    for (bytes, stem, ext) in prepared {
                        let out = unique_screenshot_path(&manga_dir, &stem, ext);
                        std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
                        saved.push(out);
                    }
                    Ok(saved)
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                let msg: SharedString = match result {
                    Ok(paths) if paths.len() == 1 => format!("Saved {}", paths[0].display()).into(),
                    Ok(paths) => {
                        let folder = paths[0].parent().map(|p| p.display().to_string()).unwrap_or_default();
                        format!("Saved {} pages to {folder}", paths.len()).into()
                    }
                    Err(e) => format!("Couldn't save page: {e}").into(),
                };
                this.notice = Some(msg.clone());
                this.show_chrome(Duration::from_secs(4), cx);
                cx.notify();

                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.notice.as_ref() == Some(&msg) {
                            this.notice = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    fn prev_chapter(&mut self, cx: &mut Context<Self>) {
        if self.chapter + 1 < self.chapters.len() {
            self.open_chapter(self.chapter + 1, 0, cx);
        }
    }

    /// Opens this chapter's page on the source's site, for its comments. The extension builds the link.
    fn open_in_browser(&mut self, cx: &mut Context<Self>) {
        // A removed extension can't build the link, and a downloaded-only chapter may have no url to build it from.
        let chapter = self.chapters.get(self.chapter).filter(|c| c["url"].as_str().is_some_and(|u| !u.is_empty())).cloned();
        let Some(chapter) = chapter.filter(|_| self.source.installed) else {
            self.notice = Some("No link for this chapter".into());
            self.show_chrome(Duration::from_secs(5), cx);
            cx.notify();
            return;
        };
        let source = self.source.clone();
        cx.spawn(async move |this, cx| {
            let result = source.call(cx, "chapterUrl", json!({ "chapter": chapter })).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(v) if v.as_str().is_some_and(|u| u.starts_with("http")) => {
                        this.notice = None;
                        return cx.open_url(v.as_str().unwrap_or_default());
                    }
                    Ok(_) => this.notice = Some("No link for this chapter".into()),
                    Err(e) => this.notice = Some(format!("Couldn't open in browser: {e}").into()),
                }
                this.show_chrome(Duration::from_secs(5), cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn next_chapter(&mut self, cx: &mut Context<Self>) {
        if self.chapter > 0 {
            self.open_chapter(self.chapter - 1, 0, cx);
        } else {
            self.status = "You're on the latest chapter".into();
            cx.notify();
        }
    }

    fn append_next_chapter(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.segments.last().copied() else { return };
        if self.mode != Mode::Vertical || last.chapter == 0 || self.next_loading || self.next_failed.is_some() {
            return;
        }
        let next_idx = last.chapter - 1;
        self.next_loading = true;
        cx.notify();
        let strip_gen = self.strip_gen;
        let source = self.source.clone();
        let chapter = self.chapters[next_idx].clone();
        let title = self.manga["title"].as_str().unwrap_or_default().to_string();
        cx.spawn(async move |this, cx| {
            let local = {
                let (source, chapter) = (source.clone(), chapter.clone());
                cx.background_executor().spawn(async move { crate::downloads::local_pages(&source, &title, &chapter) }).await
            };
            let result = match local {
                Some(files) => Ok(Value::Array(files.into_iter().map(|f| json!({ "local": f })).collect())),
                None => source.call(cx, "pages", json!({ "chapter": chapter })).await,
            };
            let _ = this.update(cx, |this, cx| {
                if this.strip_gen != strip_gen {
                    return;
                }
                this.next_loading = false;
                match result {
                    Ok(v) => {
                        let new_pages = v.as_array().cloned().unwrap_or_default();
                        if new_pages.is_empty() {
                            this.next_failed = Some("This chapter has no pages".into());
                            this.next_empty = true;
                        } else {
                            this.next_empty = false;
                            let start = this.pages.len();
                            let added = new_pages.len();
                            this.segments.push(Segment { chapter: next_idx, start, len: added });
                            this.pages.extend(new_pages);
                            this.strip.splice(start..start, added);
                            this.load_next(cx);
                        }
                    }
                    Err(e) => {
                        this.next_empty = false;
                        this.next_failed = Some(e.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn window(&self) -> (usize, usize) {
        match self.mode {
            Mode::Paged if self.double_page => (2, 5),
            Mode::Paged => (1, 3),
            Mode::Vertical => (2, 5), // strips are shorter than pages and scroll faster
        }
    }

    fn page_size(&self, i: usize, cx: &Context<Self>) -> Option<(u32, u32)> {
        if i >= self.pages.len() {
            return None;
        }
        self.cache.read(cx).size_of(&self.key(i))
    }

    /// The first and last page worth holding.
    fn nearby(&self) -> (usize, usize) {
        let (behind, ahead) = self.window();
        (self.page.saturating_sub(behind), (self.page + ahead).min(self.pages.len().saturating_sub(1)))
    }

    /// The page that comes on screen next.
    fn next_up(&self) -> usize {
        if self.mode == Mode::Vertical && self.track.above && self.page > 0 { self.page - 1 } else { self.page + 1 }
    }

    /// The most pixels a page is decoded to.
    fn decode_size(&self) -> (f32, f32) {
        let scale = self.scale * self.decoded_zoom;
        match self.mode {
            Mode::Paged => (f32::from(self.viewport.width) * scale, f32::from(self.viewport.height) * scale),
            Mode::Vertical => (self.column_width() * scale, f32::INFINITY),
        }
    }

    /// Bytes a page takes once decoded, if its size is known.
    fn decoded_bytes(&self, i: usize) -> Option<usize> {
        let &(w, h) = self.sizes.get(&self.key(i))?;
        let (w, h, (most_w, most_h)) = (w as f32, h as f32, self.decode_size());
        let scale = (most_w / w.max(1.)).min(most_h / h.max(1.)).min(1.);
        Some((w * h * scale * scale * 4.) as usize)
    }

    /// Whether a page fits beside the ones held or loading.
    fn fits(&self, i: usize, cx: &Context<Self>) -> bool {
        let cache = self.cache.read(cx);
        let (lo, hi) = self.nearby();
        let mut sizes: Vec<Option<usize>> = (lo..=hi)
            .filter(|n| *n != i)
            .filter_map(|n| {
                let held = cache.bytes_of(&self.key(n));
                if self.inflight.contains(&n) { Some(self.decoded_bytes(n).max(held)) } else { held.map(Some) }
            })
            .collect();
        sizes.push(self.decoded_bytes(i));
        all_fit(&sizes, cache.budget())
    }

    /// Whether to decode a page now that its file is here.
    fn wants(&self, i: usize, cx: &Context<Self>) -> bool {
        let (lo, hi) = self.nearby();
        i == self.page || (lo..=hi).contains(&i) && (i == self.next_up() || self.fits(i, cx))
    }

    fn set_size(&mut self, i: usize, size: (u32, u32), cx: &mut Context<Self>) {
        if self.sizes.insert(self.key(i), size) != Some(size) && self.mode == Mode::Vertical {
            self.strip.remeasure_items(i..i + 1);
            cx.notify();
        }
    }

    /// A page's height next to its width.
    fn ratio(&self, i: usize) -> f32 {
        self.sizes.get(&self.key(i)).map_or(PAGE_RATIO, |&(w, h)| h as f32 / w.max(1) as f32)
    }

    /// Where `part` of the way down a page is, in px
    fn landing(&self, i: usize, part: f32) -> f32 {
        let seg = self.segment(i);
        let tall = self.ratio(i) * self.column_width() * self.zoom;
        // The last page stops with its end in view
        let most = if i + 1 == seg.start + seg.len { (tall - f32::from(self.viewport.height)).max(0.) } else { tall };
        (part * tall).clamp(0., most)
    }

    /// Holds the view still when the top page grows.
    fn track_strip(&mut self) {
        let col = self.column_width() * self.zoom;
        if self.track.col != col {
            self.track.col = col;
            return;
        }
        let at = self.strip.logical_scroll_top();
        self.track.follow(at.item_ix, f32::from(at.offset_in_item) / col, f32::from(self.viewport.height) / 4. / col);
        let ratio = self.ratio(at.item_ix);
        if self.track.laid.get(&at.item_ix).is_none_or(|laid| *laid == ratio) {
            return;
        }
        let offset = match self.track.landed {
            Some(part) => self.landing(at.item_ix, part) / col,
            None => (self.track.offset + self.track.hold(ratio)).max(0.),
        };
        if offset != self.track.offset {
            self.track.offset = offset;
            self.strip.scroll_to(ListOffset { item_ix: at.item_ix, offset_in_item: px(offset * col) });
        }
    }

    /// Whether `self.page` is paired side by side with `self.page + 1`.
    fn showing_pair(&self, cx: &Context<Self>) -> bool {
        self.mode == Mode::Paged
            && self.double_page
            && self.page + 1 < self.pages.len()
            && leads_pair(self.page, self.shift_pages, self.page_size(self.page, cx), self.page_size(self.page + 1, cx))
    }

    fn last_visible(&self, cx: &Context<Self>) -> usize {
        if self.showing_pair(cx) { self.page + 1 } else { self.page }
    }

    fn step_single(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        let next = self.page as isize + delta;
        if next < 0 {
            if self.chapter + 1 < self.chapters.len() {
                self.open_chapter(self.chapter + 1, usize::MAX, cx);
            }
        } else if next as usize >= self.pages.len() {
            self.next_chapter(cx);
        } else {
            self.page = next as usize;
            self.status = "Loading page…".into();
            self.sync(Some(window), cx);
            cx.notify();
        }
    }

    fn go(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        if self.mode != Mode::Paged || !self.double_page {
            self.step_single(delta, window, cx);
            return;
        }
        if delta > 0 {
            let step = if self.showing_pair(cx) { 2 } else { 1 };
            let next = self.page + step;
            if next >= self.pages.len() {
                self.next_chapter(cx);
            } else {
                self.page = next;
                self.status = "Loading page…".into();
                self.sync(Some(window), cx);
                cx.notify();
            }
        } else if delta < 0 {
            if self.page == 0 {
                if self.chapter + 1 < self.chapters.len() {
                    self.open_chapter(self.chapter + 1, usize::MAX, cx);
                }
            } else {
                let prev = self.page_size(self.page - 1, cx);
                let prev2 = self.page.checked_sub(2).and_then(|i| self.page_size(i, cx));
                self.page = double_step_back(self.page, self.shift_pages, prev, prev2);
                self.status = "Loading page…".into();
                self.sync(Some(window), cx);
                cx.notify();
            }
        }
    }

    fn set_double_page(&mut self, double: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.double_page == double {
            return;
        }
        self.double_page = double;
        self.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.double_page = double));
        self.sync(Some(window), cx);
        cx.notify();
    }

    /// Moves the pairing by one page, or moves it back.
    fn toggle_shift(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = !self.shift_pages;
        let paired = self.showing_pair(cx);
        self.shift_pages = on;
        self.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.shift_pages = on));
        // A wide spread is always alone and a loading page may be one, so both stay put
        if self.page_size(self.page, cx).is_some_and(|s| !is_wide(s)) {
            self.page = shifted_page(self.page, on, paired, self.pages.len());
        }
        self.sync(Some(window), cx);
        cx.notify();
    }

    fn set_page_gap(&mut self, gap: u32, cx: &mut Context<Self>) {
        if self.page_gap == gap {
            return;
        }
        self.page_gap = gap;
        self.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.page_gap = gap));
        if self.mode == Mode::Vertical {
            self.strip.remeasure();
        }
        self.chrome = true;
        self.chrome_until = self.chrome_until.max(Instant::now() + Duration::from_secs(2));
        self.schedule_hide(cx);
    }

    fn cycle_page_gap(&mut self, cx: &mut Context<Self>) {
        self.set_page_gap(next_page_gap(self.page_gap), cx);
    }

    /// Which way the right arrow and the right side of the page turn.
    fn forward(&self) -> isize {
        if self.rtl { -1 } else { 1 }
    }

    /// Paged, left to right or right to left.
    fn set_direction(&mut self, rtl: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Vertical {
            self.toggle_mode(window, cx);
        }
        self.rtl = rtl;
        self.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.right_to_left = rtl));
        cx.notify();
    }

    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_all(Some(window), cx);
        self.mode = if self.mode == Mode::Paged { Mode::Vertical } else { Mode::Paged };
        self.strip_gen += 1;
        self.next_loading = false;
        self.next_failed = None;
        if self.mode == Mode::Paged && !self.pages.is_empty() {
            let seg = self.segment(self.page);
            let local_page = self.page.saturating_sub(seg.start);
            self.pages = self.pages.drain(seg.start..seg.start + seg.len).collect();
            self.segments = vec![Segment { chapter: seg.chapter, start: 0, len: self.pages.len() }];
            self.chapter = seg.chapter;
            self.page = local_page;
        }
        let vertical = self.mode == Mode::Vertical;
        self.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.vertical_reader = vertical));
        self.stale.clear();
        self.inflight.clear();
        self.loading.clear();
        self.generation += 1;
        self.glide = 0.;
        self.track = Track::default();
        if !self.pages.is_empty() {
            self.strip.reset(self.pages.len() + 1);
            self.strip.scroll_to(ListOffset { item_ix: self.page, offset_in_item: px(0.) });
        }
        self.sync(Some(window), cx);
        cx.notify();
    }

    fn sync(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let len = self.pages.len();
        if len == 0 {
            return;
        }
        self.save_progress(cx);
        let (lo, hi) = self.nearby();
        let outside: Vec<String> = (0..len).filter(|i| *i < lo || *i > hi).map(|i| self.key(i)).collect();
        let released: Vec<_> =
            self.cache.update(cx, |c, _| outside.iter().filter_map(|k| c.remove(k)).flat_map(|p| p.to_vec()).collect());
        drop_images(cx, window, released);

        self.failed.clear();
        self.fetched.clear();
        self.retried.clear();
        self.load_next(cx);
    }

    /// Fills the download slots, current page first.
    fn load_next(&mut self, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        let (lo, hi) = self.nearby();
        while self.inflight.len() < PARALLEL {
            // Only the page on screen is fetched twice, so pages pushing each other out can't loop forever
            let skip = |i: usize| self.failed.contains(&i) || self.inflight.contains(&i) || (i != self.page && self.fetched.contains(&i));
            let missing = |i: usize| self.stale.contains(&i) || !self.cache.read(cx).contains(&self.key(i));
            let Some(i) = next_fetch(self.page, self.next_up(), lo..=hi, |i| !skip(i) && missing(i), |i| self.fits(i, cx)) else { break };
            self.inflight.insert(i);
            self.fetched.insert(i);
            self.fetch_page(i, cx);
        }
    }

    /// Saving the position also puts the series in History.
    fn save_progress(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).prefs().incognito {
            return;
        }
        let seg = self.segment(self.page);
        let ch = &self.chapters[seg.chapter];
        let local_page = self.page.saturating_sub(seg.start);
        let last_local = self.last_visible(cx).saturating_sub(seg.start).min(seg.len.saturating_sub(1));
        let finished = seg.len > 0 && last_local + 1 >= seg.len;
        let progress = Progress {
            chapter_url: ch["url"].as_str().unwrap_or_default().to_string(),
            chapter_name: ch["name"].as_str().unwrap_or("Chapter").to_string(),
            page: local_page,
            pages: seg.len,
            at: now_ms(),
        };
        let (source, manga, chapters) = (self.source.clone(), self.manga.clone(), self.chapters.clone());
        let own_zoom = self.own_zoom;
        self.store.update(cx, |store, cx| {
            store.update(&source.id, &source.name, &manga, cx, |s| {
                // A new series may have been zoomed before it was saved
                s.reader_zoom = own_zoom;
                if s.chapters.is_empty() {
                    s.chapters = chapters;
                }
                if finished && !progress.chapter_url.is_empty() {
                    s.marks.insert(progress.chapter_url.clone(), true);
                }
                s.progress = Some(progress);
            })
        });
    }

    fn mark_finished(&mut self, last_on_screen: usize, cx: &mut Context<Self>) {
        if self.store.read(cx).prefs().incognito {
            return;
        }
        let done = finished_chapters(&self.segments, self.page, last_on_screen);
        if done.is_empty() {
            return;
        }
        let urls: Vec<String> = done
            .into_iter()
            .filter_map(|i| self.chapters.get(i))
            .filter_map(|c| c["url"].as_str().filter(|u| !u.is_empty()).map(str::to_string))
            .collect();
        if urls.is_empty() {
            return;
        }
        let (source, manga, chapters) = (self.source.clone(), self.manga.clone(), self.chapters.clone());
        self.store.update(cx, |store, cx| {
            let already_marked = store
                .get(&source.id, manga["url"].as_str().unwrap_or_default())
                .is_some_and(|s| urls.iter().all(|u| s.marks.get(u) == Some(&true)));
            if already_marked {
                return;
            }
            store.update(&source.id, &source.name, &manga, cx, |s| {
                if s.chapters.is_empty() {
                    s.chapters = chapters;
                }
                for url in urls {
                    s.marks.insert(url, true);
                }
            });
        });
    }

    fn fetch_page(&mut self, i: usize, cx: &mut Context<Self>) {
        let source = self.source.clone();
        let page = self.pages[i].clone();
        let key = self.key(i);
        let mode = self.mode;
        let (w, h) = self.decode_size();
        let generation = self.generation;
        let slot = Arc::new(AtomicU8::new(NO_PROGRESS));
        self.loading.insert(i, slot.clone());
        let incognito = self.store.read(cx).prefs().incognito;
        let session = page_cache::incognito_session();
        cx.spawn(async move |this, cx| {
            let result: Result<Option<Picture>, String> = async {
                let cache_key = page.to_string();
                let k = cache_key.clone();
                let local = page["local"].as_str().map(PathBuf::from);
                let cached = cx.background_executor().spawn(async move { match local {
                    Some(file) => std::fs::read(file).ok(),
                    None => if incognito { page_cache::get_incognito(&k) } else { page_cache::get(&k) },
                } }).await;
                let bytes = match cached {
                    Some(bytes) => bytes,
                    None => {
                        let timer = cx.background_executor().timer(PAGE_TIMEOUT);
                        let token = source.host.watch(slot);
                        let path = within(timer, source.call(cx, "download", json!({ "page": page, "progress": token }))).await;
                        source.host.unwatch(token);
                        let path = path?;
                        let path = PathBuf::from(path.as_str().ok_or("no file from host")?);
                        let k = cache_key.clone();
                        cx.background_executor()
                            .spawn(async move {
                                let kept = if incognito { page_cache::put_incognito(&k, path.clone(), session) } else { page_cache::put(&k, path.clone()) };
                                let bytes = std::fs::read(&kept).map_err(|e| format!("{}: {e}", kept.display()));
                                if kept == path {
                                    let _ = std::fs::remove_file(&path); // not cached, so don't leave it behind
                                }
                                bytes
                            })
                            .await?
                    }
                };
                let (bytes, size) = cx.background_executor().spawn(async move { let size = images::size(&bytes); (bytes, size) }).await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(size) = size.filter(|_| this.generation == generation) {
                        this.set_size(i, size, cx);
                    }
                });
                let _tall = images::tall_slot(size).await;
                // Checked after the wait, so a page scrolled past is skipped
                let wanted = this.update(cx, |this, cx| this.generation == generation && this.wants(i, cx));
                if !wanted.unwrap_or(false) {
                    return Ok(None); // stays on disk until there's room
                }
                cx.background_executor()
                    .spawn(async move {
                        let result = match mode {
                            Mode::Paged => images::decode_bytes(bytes, images::fit(w as u32, h as u32)).await,
                            Mode::Vertical => images::decode_bytes(bytes, images::fit_width(w as u32)).await,
                        };
                        if result.is_err() {
                            page_cache::remove(&cache_key); // an error page, not an image
                        }
                        result.map(Some)
                    })
                    .await
            }
            .await;
            if std::env::var_os("NANO_DEMO").is_some() {
                eprintln!("loaded page {i}: {}", if result.is_ok() { "ok" } else { "failed" });
            }
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return; // the chapter or mode changed, so this page was never shown
                }
                this.inflight.remove(&i);
                let (behind, ahead) = this.window();
                match result {
                    Ok(Some(picture)) if i + behind >= this.page && i <= this.page + ahead => {
                        this.stale.remove(&i);
                        if !this.sizes.contains_key(&key) {
                            this.set_size(i, picture_size(&picture), cx);
                        }
                        let evicted = this.cache.update(cx, |c, _| c.insert(key, picture));
                        drop_images(cx, None, evicted);
                        if this.mode == Mode::Vertical {
                            this.strip.remeasure_items(i..i + 1);
                        } else if this.double_page && i == this.page + 1 && this.last_visible(cx) + 1 >= this.pages.len() {
                            this.save_progress(cx);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        this.failed.insert(i);
                        if i == this.page {
                            this.status = format!("Couldn't load this page: {e}").into();
                        } else {
                            eprintln!("page {i}: {e}");
                        }
                        if this.retried.insert(i) {
                            this.retry_later(i, cx);
                        }
                    }
                }
                this.load_next(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Tries a failed page once more shortly after.
    fn retry_later(&mut self, i: usize, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RETRY_AFTER).await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && this.failed.remove(&i) {
                    this.fetched.remove(&i);
                    this.load_next(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Retry on the person's say-so. Gives up on requests in flight when every slot is taken.
    fn retry_page(&mut self, i: usize, cx: &mut Context<Self>) {
        self.failed.remove(&i);
        self.fetched.remove(&i);
        if self.inflight.len() >= PARALLEL {
            self.inflight.clear();
            self.fetched.clear();
            self.generation += 1;
        }
        self.status = "Loading page…".into();
        self.load_next(cx);
        cx.notify();
    }

    pub fn release_all(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let keys: Vec<String> = (0..self.pages.len()).map(|i| self.key(i)).collect();
        let released: Vec<_> =
            self.cache.update(cx, |c, _| keys.iter().filter_map(|k| c.remove(k)).flat_map(|p| p.to_vec()).collect());
        drop_images(cx, window, released);
    }

    fn scrub_to(&mut self, pos: Point<Pixels>, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let seg = self.segment(self.page);
        let n = seg.len;
        if n < 2 {
            return;
        }
        let t = match self.mode {
            Mode::Paged if self.rtl => f32::from(bounds.origin.x + bounds.size.width - pos.x) / f32::from(bounds.size.width),
            Mode::Paged => f32::from(pos.x - bounds.origin.x) / f32::from(bounds.size.width),
            Mode::Vertical => f32::from(pos.y - bounds.origin.y) / f32::from(bounds.size.height),
        };
        let i = seg.start + scrub_index(t, n);
        self.scrub_at = t.clamp(0., 1.);
        match self.mode {
            Mode::Paged if i == self.page => return,
            Mode::Paged => {
                self.page = i;
                self.status = "Loading page…".into();
                self.sync(Some(window), cx);
            }
            Mode::Vertical => {
                self.glide = 0.;
                let col = self.column_width() * self.zoom;
                let part = self.scrub_at * n as f32 - (i - seg.start) as f32;
                let (into, ratio) = (self.landing(i, part), self.ratio(i));
                self.track.land(i, into / col, f32::from(self.viewport.height) / 4. / col, part, ratio);
                self.strip.scroll_to(ListOffset { item_ix: i, offset_in_item: px(into) });
            }
        }
        cx.notify();
    }

    /// Pages gone by, counting part of one
    fn pages_read(&self, cx: &Context<Self>) -> f32 {
        let seg = self.segment(self.page);
        if self.mode == Mode::Paged {
            return (self.last_visible(cx) + 1 - seg.start).min(seg.len) as f32;
        }
        if self.scrubbing {
            return self.scrub_at * seg.len as f32;
        }
        let (view, end) = (f32::from(self.strip.viewport_bounds().size.height), seg.start + seg.len);
        let (at, col) = (self.strip.logical_scroll_top(), self.column_width() * self.zoom);
        let first = at.item_ix.clamp(seg.start, end);
        // A page that just loaded has no bounds until it's drawn
        let height = |i| self.strip.bounds_for_item(i).map_or_else(|| self.ratio(i) * col, |b| f32::from(b.size.height));
        let mut bottom = -f32::from(at.offset_in_item);
        let spans: Vec<_> = (at.item_ix..end)
            .map(|i| {
                let top = bottom;
                bottom += height(i);
                (top, bottom)
            })
            .take_while(|(top, _)| *top < 2. * view)
            .skip(first.saturating_sub(at.item_ix))
            .collect();
        (first - seg.start) as f32 + pages_past(&spans, first + spans.len() == end, view)
    }

    fn scrubber(&self, cx: &mut Context<Self>) -> AnyElement {
        let seg = self.segment(self.page);
        let n = seg.len;
        let local_page = self.page.saturating_sub(seg.start);
        let vertical = self.mode == Mode::Vertical;
        let (vw, vh) = (f32::from(self.viewport.width), f32::from(self.viewport.height));
        let length = if vertical { vh - f32::from(crate::u(72. + 112.)) } else { (vw * 0.6).min(f32::from(crate::u(640.))) };
        let flip = self.rtl && !vertical;
        let read = self.pages_read(cx);
        let t = read / n as f32;
        let at = relative(if flip { 1. - t } else { t });
        let last_shown = self.last_visible(cx).saturating_sub(seg.start).min(n.saturating_sub(1));
        let step = pages_per_segment(length, n);
        let segments = (0..n).step_by(step).map(|start| {
            let len = step.min(n - start);
            let (from, long) = (relative(start as f32 / n as f32), relative(len as f32 / n as f32));
            let read = relative(((read - start as f32) / len as f32).clamp(0., 1.));
            let line = |color: u32| div().rounded(crate::u(1.5)).bg(rgb(color));
            let (slot, rail, fill) = (div().absolute().p(px(1.)), line(LINE).relative().size_full(), line(crate::theme::BAR).absolute());
            if vertical {
                slot.w(crate::u(4.) + px(2.)).left(crate::u(8.) - px(1.)).top(from).h(long).child(rail.child(fill.top_0().w_full().h(read)))
            } else {
                let fill = fill.top_0().h_full().w(read);
                let slot = slot.h(crate::u(4.) + px(2.)).top(crate::u(8.) - px(1.)).w(long);
                if flip { slot.right(from).child(rail.child(fill.right_0())) } else { slot.left(from).child(rail.child(fill.left_0())) }
            }
        });
        let knob = div().absolute().size(crate::u(12.)).rounded_full().bg(rgb(TEXT));
        let knob = if vertical { knob.top(at).mt(crate::u(-6.)).left(crate::u(4.)) } else { knob.left(at).ml(crate::u(-6.)).top(crate::u(4.)) };
        let label = self.scrubbing.then(|| {
            let text = if last_shown > local_page { format!("{}–{}", local_page + 1, last_shown + 1) } else { format!("{}", local_page + 1) };
            let l = div().absolute().font_family(crate::fonts::mono()).text_size(crate::u(12.)).text_color(rgb(TEXT)).bg(rgb(SURFACE)).px_1().rounded(crate::u(4.)).whitespace_nowrap().child(text);
            if vertical { l.right(crate::u(30.)).top(at).mt(crate::u(-9.)) } else { l.bottom(crate::u(30.)).left(at).ml(crate::u(-12.)) }
        });

        // Listening on the whole window keeps a drag going when the pointer leaves the bar.
        let entity = cx.entity().downgrade();
        let hit = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let e = entity.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left && bounds.contains(&ev.position) {
                    cx.stop_propagation(); // not a tap on the page underneath
                    let _ = e.update(cx, |r, cx| {
                        r.scrubbing = true;
                        r.scrub_to(ev.position, bounds, window, cx);
                    });
                }
            });
            let e = entity.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = e.update(cx, |r, cx| {
                        if r.scrubbing && ev.pressed_button == Some(MouseButton::Left) {
                            r.scrub_to(ev.position, bounds, window, cx);
                        }
                    });
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = entity.update(cx, |r, cx| {
                        if r.scrubbing {
                            r.scrubbing = false;
                            cx.stop_propagation();
                            r.show_chrome(Duration::from_secs(3), cx);
                        }
                    });
                }
            });
        })
        .absolute()
        .size_full();

        let track = div().relative().children(segments).child(knob).children(label).child(hit);
        let track = if vertical { track.w(crate::u(20.)).h_full() } else { track.h(crate::u(20.)).w(px(length)) };
        let pad = crate::u(10.);
        let hover = cx.listener(|this, hovered: &bool, _, cx| {
            if *hovered {
                this.extend_chrome(cx)
            }
        });
        let bar = div().id("scrubber").on_hover(hover).flex().map(|d| if vertical { d.py(pad).px(crate::u(4.)) } else { d.px(pad).py(crate::u(4.)) }).rounded(crate::u(14.)).bg(crate::theme::alpha(SURFACE, 0xD0)).child(track);
        if vertical {
            bar.absolute().right(crate::u(16.)).top(crate::u(72.) - pad).bottom(crate::u(112.) - pad).into_any_element()
        } else {
            div().absolute().bottom(crate::u(84.)).left_0().right_0().flex().justify_center().child(bar).into_any_element()
        }
    }

    fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
        match self.menu {
            Some(Menu::Chapters) => self.chapter_scroll.scroll_to_item(self.chapter, ScrollStrategy::Center),
            Some(_) => {}
            None => self.show_chrome(Duration::from_secs(3), cx),
        }
        cx.notify();
    }

    fn layout_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let paged = self.mode == Mode::Paged;
        let options = || div().flex().flex_none().gap(crate::u(2.));
        let reading = options()
            .child(option("ltr", "Left to right", paged && !self.rtl).on_click(cx.listener(|this, _, window, cx| this.set_direction(false, window, cx))))
            .child(option("rtl", "Right to left", paged && self.rtl).on_click(cx.listener(|this, _, window, cx| this.set_direction(true, window, cx))))
            .child(option("vertical", "Vertical", !paged).on_click(cx.listener(|this, _, window, cx| {
                if this.mode != Mode::Vertical {
                    this.toggle_mode(window, cx)
                }
            })));
        let pages = paged.then(|| {
            options()
                .child(option("single", "One", !self.double_page).on_click(cx.listener(|this, _, window, cx| this.set_double_page(false, window, cx))))
                .child(option("double", "Two", self.double_page).on_click(cx.listener(|this, _, window, cx| this.set_double_page(true, window, cx))))
        });
        let gaps = (!paged || self.double_page).then(|| {
            options().children(PAGE_GAPS.map(|(gap, label)| option(label, label, self.page_gap == gap).on_click(cx.listener(move |this, _, _, cx| this.set_page_gap(gap, cx)))))
        });
        let shift = (paged && self.double_page).then(|| {
            let pick = |on: bool| {
                cx.listener(move |this, _: &gpui::ClickEvent, window, cx| {
                    if this.shift_pages != on {
                        this.toggle_shift(window, cx)
                    }
                })
            };
            options()
                .child(option("shift-off", "Off", !self.shift_pages).on_click(pick(false)))
                .child(option("shift-on", "On", self.shift_pages).on_click(pick(true)))
        });
        let row = |label: &'static str, key: &'static str, note: Option<&'static str>, options: gpui::Div| {
            let key = div()
                .px(crate::u(6.))
                .rounded(crate::u(4.))
                .border_1()
                .border_color(rgb(LINE))
                .font_family(crate::fonts::mono())
                .text_size(crate::u(11.))
                .text_color(rgb(MUTED))
                .child(key);
            div()
                .min_h(crate::u(36.))
                .flex()
                .items_center()
                .justify_between()
                .gap(crate::u(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(crate::u(2.))
                        .child(div().flex().items_center().gap(crate::u(8.)).child(label).child(key))
                        .children(note.map(|n| div().text_size(crate::u(12.)).text_color(rgb(MUTED)).child(n))),
                )
                .child(options)
        };
        let panel = panel("layout-menu")
            .w(crate::u(430.))
            .px(crate::u(16.))
            .py(crate::u(14.))
            .flex()
            .flex_col()
            .gap(crate::u(10.))
            .text_size(crate::u(13.))
            .child(row("Reading", "V", None, reading))
            .children(pages.map(|o| row("Pages", "D", None, o)))
            .children(gaps.map(|o| row("Gap", "G", None, o)))
            .children(shift.map(|o| row("Shift pairs by one page", "O", Some("For when a wide picture is split in two"), o)));
        above_bar(panel)
    }

    fn keys_panel(&self) -> AnyElement {
        let moves: &[(&str, &str)] = match self.mode {
            Mode::Paged => &[("Turn the page", "← →")],
            Mode::Vertical => &[("Scroll", "↑ ↓"), ("Change chapter", "← →")],
        };
        let rest = [("Zoom", "+ −"), ("Reset zoom", "0"), ("Full screen", "F"), ("Open in browser", "B"), ("Save page", "S"), ("Close", "esc")];
        panel("keys-menu")
            .absolute()
            .right(crate::u(28.))
            .bottom(crate::u(84.))
            .w(crate::u(240.))
            .px(crate::u(16.))
            .py(crate::u(14.))
            .flex()
            .flex_col()
            .gap(crate::u(8.))
            .text_size(crate::u(13.))
            .text_color(rgb(BODY))
            .children(moves.iter().copied().chain(rest).map(|(label, key)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(label)
                    .child(div().font_family(crate::fonts::mono()).text_size(crate::u(12.)).text_color(rgb(MUTED)).child(key))
            }))
            .into_any_element()
    }

    fn chapter_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.chapter;
        let list = uniform_list(
            "reader-chapters",
            self.chapters.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let name = this.chapters[i]["name"].as_str().unwrap_or("Chapter").to_string();
                        let on = i == current;
                        div()
                            .id(("reader-ch", i))
                            .w_full()
                            .h(crate::u(36.))
                            .px(crate::u(14.))
                            .flex()
                            .items_center()
                            .rounded(crate::u(6.))
                            .cursor_pointer()
                            .text_size(crate::u(13.))
                            .when(on, |d| d.bg(rgb(HOVER)).text_color(rgb(TEXT)).font_weight(gpui::FontWeight::SEMIBOLD))
                            .when(!on, |d| d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT))))
                            .child(div().truncate().child(name))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.menu = None;
                                let url = this.chapters[i]["url"].as_str().unwrap_or_default();
                                let page = this.store.read(cx)
                                    .get(&this.source.id, this.manga["url"].as_str().unwrap_or_default())
                                    .map_or(0, |s| s.resume_page(url));
                                this.open_chapter(i, page, cx);
                                this.show_chrome(Duration::from_secs(3), cx);
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.chapter_scroll)
        .size_full();
        let panel = panel("chapter-menu")
            .w(crate::u(420.))
            .h(crate::u(380.).min(self.viewport.height * 0.6))
            .p(crate::u(6.))
            .child(list)
            .child(crate::scrollbar(self.chapter_scroll.clone()));
        above_bar(panel)
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let screen = f32::from(self.viewport.height) * 0.85;
        match (self.mode, ev.keystroke.key.as_str()) {
            (_, "=" | "+") => self.set_zoom(self.zoom + ZOOM_STEP, cx),
            (_, "-") => self.set_zoom(self.zoom - ZOOM_STEP, cx),
            (_, "0") => self.reset_zoom(cx),
            (_, "escape") => match self.menu {
                Some(menu) => self.toggle_menu(menu, cx),
                None => cx.emit(ReaderEvent::Close),
            },
            (_, "v") => self.toggle_mode(window, cx),
            (_, "g") if self.mode == Mode::Vertical || self.double_page => self.cycle_page_gap(cx),
            (_, "f") => window.toggle_fullscreen(),
            (_, "b") => self.open_in_browser(cx),
            (_, "s" | "S") if !ev.is_held => self.save_screenshot(cx),
            (Mode::Paged, "d") => self.set_double_page(!self.double_page, window, cx),
            (Mode::Paged, "o") if self.double_page => self.toggle_shift(window, cx),
            (Mode::Paged, "right") if ev.keystroke.modifiers.shift => self.step_single(self.forward(), window, cx),
            (Mode::Paged, "left") if ev.keystroke.modifiers.shift => self.step_single(-self.forward(), window, cx),
            (Mode::Paged, "right") => self.go(self.forward(), window, cx),
            (Mode::Paged, "left") => self.go(-self.forward(), window, cx),
            (Mode::Paged, "space" | "pagedown" | "down") => self.go(1, window, cx),
            (Mode::Paged, "pageup" | "up") => self.go(-1, window, cx),
            // A held key repeats, and each repeat would open another chapter
            (Mode::Vertical, "left") if !ev.is_held => self.prev_chapter(cx),
            (Mode::Vertical, "right") if !ev.is_held => self.next_chapter(cx),
            (Mode::Vertical, "down") => self.glide_by(KEY_STEP, cx),
            (Mode::Vertical, "up") => self.glide_by(-KEY_STEP, cx),
            (Mode::Vertical, "space" | "pagedown") => self.glide_by(screen, cx),
            (Mode::Vertical, "pageup") => self.glide_by(-screen, cx),
            _ => return,
        }
        // macOS can deliver an unclaimed key again, and leaves full screen on an unclaimed Escape
        cx.stop_propagation();
    }

    fn strip_item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let col = self.column_width() * self.zoom;
        if ix >= self.pages.len() {
            let last_chapter = self.segments.last().map_or(self.chapter, |s| s.chapter);
            let has_prev = self.chapter + 1 < self.chapters.len();
            let label: SharedString = if self.next_loading {
                "Loading next chapter…".into()
            } else if last_chapter > 0 {
                "Load next chapter →".into()
            } else {
                "You're on the latest chapter".into()
            };
            return div()
                .w_full()
                .pt_12()
                .pb(crate::u(120.))
                .flex()
                .flex_col()
                .items_center()
                .gap(crate::u(12.))
                .when_some(self.next_failed.clone(), |d, err| {
                    let empty = self.next_empty && last_chapter >= 2;
                    d.child(div().text_size(crate::u(12.)).text_color(rgb(crate::theme::BAD)).child(err))
                        .child(
                            div()
                                .flex()
                                .gap(crate::u(12.))
                                .child(pill("retry-next-chapter", "Retry", false).on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.next_failed = None;
                                    this.next_empty = false;
                                    this.append_next_chapter(cx);
                                    cx.notify();
                                })))
                                .when(empty, |d| {
                                    d.child(pill("skip-next-chapter", "Skip chapter →", true).on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_chapter(last_chapter - 2, 0, cx);
                                    })))
                                }),
                        )
                })
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .gap(crate::u(12.))
                        .when(has_prev, |d| {
                            d.child(pill("prev-chapter", "← Previous chapter", false).on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.prev_chapter(cx)
                            })))
                        })
                        .when(self.next_failed.is_none(), |d| {
                            d.child(pill("next-chapter", label, last_chapter > 0).on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if last_chapter > 0 {
                                    this.next_failed = None;
                                    this.append_next_chapter(cx);
                                    cx.notify();
                                }
                            })))
                        }),
                )
                .into_any_element();
        }
        self.track.laid.insert(ix, self.ratio(ix));
        let body = match self.cache.update(cx, |c, _| c.get(&self.key(ix))) {
            Some(picture) => picture_element(&picture, col).into_any_element(),
            None => {
                let seg = self.segment(ix);
                let local_page = ix - seg.start;
                let failed = self.failed.contains(&ix);
                let slot = self.inflight.contains(&ix).then(|| self.loading.get(&ix).cloned()).flatten();
                let tall = col * self.ratio(ix);
                // A tall page repeats it so one is always in view
                let notes = if self.ratio(ix) > 3. { (tall / f32::from(self.viewport.height).max(1.)).ceil() as usize } else { 1 };
                let note = |n: usize| {
                    div()
                        .id(("page-note", n))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(crate::u(12.))
                        .items_center()
                        .justify_center()
                        .child(if failed { div().child(format!("Couldn't load page {}", local_page + 1)).into_any_element() } else { spinner(ix, slot.clone()) })
                        .when(failed, |d| {
                            d.child(div().id(("retry-page", ix)).child(pill("retry", "Retry", false).on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.retry_page(ix, cx)
                            }))))
                        })
                };
                div().id(("page-wait", ix)).w(px(col)).h(px(tall)).flex().flex_col().text_color(rgb(MUTED)).children((0..notes).map(note)).into_any_element()
            }
        };
        let seg = self.segment(ix);
        let is_chapter_start = ix == seg.start && seg.start > 0;
        let gap = if ix + 1 < self.pages.len() { self.page_gap as f32 * self.zoom } else { 0. };
        let page_el = div()
            .w_full()
            .when(gap > 0., |d| d.pb(px(gap)))
            .flex()
            .justify_center()
            .child(div().relative().flex_none().left(px(self.pan.x)).child(body));

        if is_chapter_start {
            let name = self.chapters[seg.chapter]["name"].as_str().unwrap_or("Chapter").to_string();
            let divider = div()
                .w_full()
                .py(crate::u(48.))
                .flex()
                .items_center()
                .justify_center()
                .gap(crate::u(16.))
                .child(div().w(px((col * 0.25).min(180.))).h(px(1.)).bg(rgb(LINE)))
                .child(
                    div()
                        .text_size(crate::u(14.))
                        .text_color(rgb(MUTED))
                        .font_family(crate::fonts::mono())
                        .child(name),
                )
                .child(div().w(px((col * 0.25).min(180.))).h(px(1.)).bg(rgb(LINE)));

            div()
                .w_full()
                .flex()
                .flex_col()
                .child(divider)
                .child(page_el)
                .into_any_element()
        } else {
            page_el.into_any_element()
        }
    }

    /// NANO_DEMO reads forward every 700 ms and logs the image cache, to check memory stays flat.
    fn run_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            for step in 0..60 {
                cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
                let Ok(()) = this.update_in(cx, |this, window, cx| {
                    let mb = this.cache.read(cx).used_bytes() as f64 / 1_048_576.;
                    eprintln!(
                        "demo step {step:2}: {:?} chapter {} page {}/{}  cache {mb:.1} MB",
                        this.mode,
                        this.chapter,
                        this.page + 1,
                        this.pages.len()
                    );
                    match this.mode {
                        Mode::Paged => this.go(1, window, cx),
                        Mode::Vertical => {
                            this.strip.scroll_by(px(f32::from(this.viewport.height) * 0.85));
                            cx.notify();
                        }
                    }
                }) else {
                    return;
                };
            }
            eprintln!("demo done");
        })
        .detach();
    }
}

pub fn screenshot_dir(custom: &str) -> PathBuf {
    if !custom.is_empty() {
        return crate::portable::resolve(custom);
    }
    if let Some(data) = crate::portable::data() {
        return data.join("screenshots");
    }
    dirs::picture_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Pictures")))
        .map(|p| p.join("NanoYomi"))
        .unwrap_or_else(|| PathBuf::from("screenshots"))
}

fn unique_screenshot_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    path
}

fn is_jxl(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0x0A])
        || bytes.starts_with(b"\x00\x00\x00\x0CJXL \x0D\x0A\x87\x0A")
}

fn start_page(series: Option<&crate::store::Series>, url: &str, start: usize) -> usize {
    let reset = series.is_some_and(|s| s.marks.get(url) == Some(&false) && !s.chapter_progress.contains_key(url));
    if reset { 0 } else { start }
}

fn finished_chapters(segments: &[Segment], current_page: usize, last_on_screen: usize) -> Vec<usize> {
    let current_seg = segments.iter().rev().find(|s| current_page >= s.start).copied();
    segments
        .iter()
        .filter(|s| {
            s.len > 0
                && (current_seg.is_some_and(|c| s.start < c.start)
                    || last_on_screen >= s.start + s.len - 1)
        })
        .map(|s| s.chapter)
        .collect()
}

fn glide_step(remaining: f32, dt: f32) -> f32 {
    remaining * (1. - (-dt.min(0.05) / 0.09).exp())
}

fn scrub_index(t: f32, n: usize) -> usize {
    ((t.clamp(0., 1.) * n as f32) as usize).min(n - 1)
}

/// Pages above a line that sinks at the end
fn pages_past(spans: &[(f32, f32)], ends: bool, view: f32) -> f32 {
    let left = spans.last().filter(|_| ends).map_or(f32::MAX, |s| s.1 - view);
    let line = (view - left).clamp(0., view);
    spans.iter().map(|(top, bottom)| ((line - top) / (bottom - top).max(1.)).clamp(0., 1.)).sum()
}

/// More than one when segments would blur together
fn pages_per_segment(length: f32, n: usize) -> usize {
    [1, 2, 5, 10, 20, 50].into_iter().find(|k| *k as f32 * length / n as f32 >= 6.).unwrap_or(100)
}

/// Keeps a page that's bigger than the window from being dragged past its edges, and centres a smaller one
fn clamp_pan(pan: f32, content: f32, view: f32) -> f32 {
    let room = ((content - view) / 2.).max(0.);
    pan.clamp(-room, room)
}

/// The page on screen, then the next one up, then the rest
fn next_fetch(page: usize, next_up: usize, window: RangeInclusive<usize>, wanted: impl Fn(usize) -> bool, fits: impl Fn(usize) -> bool) -> Option<usize> {
    [page, next_up]
        .into_iter()
        .chain(page + 1..=*window.end())
        .chain(*window.start()..page)
        .filter(|i| window.contains(i))
        // Preloading into a full cache would push out other pages of this window
        .find(|&i| wanted(i) && (i == page || i == next_up || fits(i)))
}

/// An unknown size counts as the biggest known one
fn all_fit(sizes: &[Option<usize>], budget: usize) -> bool {
    let biggest = sizes.iter().flatten().max().copied().unwrap_or(0);
    sizes.iter().map(|s| s.unwrap_or(biggest)).sum::<usize>() <= budget
}

/// One choice in the layout panel.
fn option(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    choice(id, on).h(crate::u(32.)).px(crate::u(11.)).child(label)
}

fn choice(id: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .rounded_full()
        .flex()
        .items_center()
        .text_size(crate::u(13.))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(on, |d| d.bg(rgb(crate::theme::SEL)).text_color(rgb(crate::theme::ON_SEL)).font_weight(gpui::FontWeight::SEMIBOLD))
        .when(!on, |d| d.text_color(rgb(BODY)).hover(|s| s.bg(rgb(HOVER))))
}

fn panel(id: &'static str) -> gpui::Stateful<gpui::Div> {
    div().id(id).occlude().rounded(crate::u(12.)).bg(rgb(SURFACE)).border_1().border_color(rgb(LINE))
}

fn above_bar(panel: gpui::Stateful<gpui::Div>) -> AnyElement {
    div().absolute().bottom(crate::u(84.)).left_0().right_0().flex().justify_center().child(panel).into_any_element()
}

/// A ring that spins, then fills as the page arrives, with its number below.
fn spinner(ix: usize, slot: Option<Arc<AtomicU8>>) -> AnyElement {
    let ring = div()
        .flex_none()
        .size(crate::u(40.))
        .with_animation(("page-spinner", ix), Animation::new(Duration::from_millis(900)).repeat(), move |d, t| {
            let pct = slot.as_ref().map_or(NO_PROGRESS, |s| s.load(Ordering::Relaxed));
            d.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let width = f32::from(crate::u(3.));
                        let r = f32::from(bounds.size.width) / 2. - width / 2.;
                        let top = -std::f32::consts::FRAC_PI_2;
                        arc(window, bounds.center(), r, width, top, std::f32::consts::TAU, LINE);
                        let (from, sweep) = match pct {
                            NO_PROGRESS => (top + std::f32::consts::TAU * t, std::f32::consts::FRAC_PI_2),
                            p => (top, std::f32::consts::TAU * f32::from(p.max(3)) / 100.),
                        };
                        arc(window, bounds.center(), r, width, from, sweep, MUTED);
                    },
                )
                .size_full(),
            )
        });
    div().flex().flex_col().items_center().gap(crate::u(12.)).child(ring).child(format!("Page {}", ix + 1)).into_any_element()
}

/// Strokes `sweep` radians of a circle from angle `from`, clockwise.
pub(crate) fn arc(window: &mut Window, center: Point<Pixels>, r: f32, width: f32, from: f32, sweep: f32, color: u32) {
    let at = |a: f32| point(center.x + px(r * a.cos()), center.y + px(r * a.sin()));
    let mut path = PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(StrokeOptions { line_width: width, line_cap: LineCap::Round, ..Default::default() }));
    path.move_to(at(from));
    // One arc command can't draw a full circle, so go in quarters.
    let steps = (sweep / std::f32::consts::FRAC_PI_2).ceil().max(1.) as usize;
    for k in 1..=steps {
        path.arc_to(point(px(r), px(r)), px(0.), false, true, at(from + sweep * k as f32 / steps as f32));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, rgb(color));
    }
}

/// Gives up on `work` once `limit` is up.
async fn within<T>(limit: impl Future<Output = ()>, work: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    futures::pin_mut!(work, limit);
    match futures::future::select(work, limit).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right(_) => Err("Took too long to load".into()),
    }
}

fn is_wide((w, h): (u32, u32)) -> bool {
    w > h
}

/// Two pages pair side by side only when both are decoded and neither is a landscape spread.
fn can_pair(first: Option<(u32, u32)>, second: Option<(u32, u32)>) -> bool {
    matches!((first, second), (Some(a), Some(b)) if !is_wide(a) && !is_wide(b))
}

/// Whether page `i` shows beside the one after it in double-page mode.
fn leads_pair(i: usize, shifted: bool, first: Option<(u32, u32)>, second: Option<(u32, u32)>) -> bool {
    !(shifted && i == 0) && can_pair(first, second)
}

/// The page to show after the shift is switched, given whether a pair was showing.
fn shifted_page(page: usize, shifted: bool, paired: bool, len: usize) -> usize {
    if page == 0 {
        0
    } else if shifted && paired && page + 1 < len {
        page + 1
    } else {
        page - 1
    }
}

/// The page that turning back into a chapter opens on, assuming it has no wide spreads.
fn last_lead(len: usize, shifted: bool) -> usize {
    let (last, first) = (len.saturating_sub(1), usize::from(shifted));
    if last > first && (last - first) % 2 == 1 { last - 1 } else { last }
}

/// Which page turning backward lands on in double-page mode, without skipping a solo wide spread.
fn double_step_back(page: usize, shifted: bool, prev: Option<(u32, u32)>, prev2: Option<(u32, u32)>) -> usize {
    if page <= 1 {
        0
    } else if leads_pair(page - 2, shifted, prev2, prev) {
        page - 2
    } else {
        page - 1
    }
}

fn fit_width((w, h): (u32, u32), viewport: Size<Pixels>) -> f32 {
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    w as f32 * (vw / w.max(1) as f32).min(vh / h.max(1) as f32)
}

fn start_zoom(own: Option<f32>, default: Option<f32>) -> f32 {
    own.or(default).unwrap_or(1.).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn next_page_gap(current: u32) -> u32 {
    PAGE_GAPS.iter().map(|(g, _)| *g).find(|&g| g > current).unwrap_or(0)
}

/// Fits two pages side by side with `gap` px between them at a shared height inside `viewport`. Returns `(left_w, right_w, height)`.
fn fit_pair((lw, lh): (u32, u32), (rw, rh): (u32, u32), gap: f32, viewport: Size<Pixels>) -> (f32, f32, f32) {
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    let lr = lw as f32 / lh.max(1) as f32;
    let rr = rw as f32 / rh.max(1) as f32;
    let avail_w = (vw - gap.max(0.)).max(1.);
    let h = vh.min(avail_w / (lr + rr).max(1e-4));
    (h * lr, h * rr, h)
}

/// Sizes every tile explicitly. GPUI's own aspect ratio let tall pages run past the window.
fn picture_element(picture: &Picture, width: f32) -> impl IntoElement {
    div().flex().flex_col().children(picture.iter().map(|tile| {
        let s = tile.size(0);
        // Keeping proportions leaves thin lines between tiles
        img(tile.clone()).object_fit(ObjectFit::Fill).w(px(width)).h(px(width * s.height.0 as f32 / s.width.0.max(1) as f32))
    }))
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.viewport = crate::titlebar::viewport(window);
        self.scale = window.scale_factor();
        let len = self.pages.len();

        if self.glide != 0. {
            let now = Instant::now();
            let step = glide_step(self.glide, now.duration_since(self.glide_at).as_secs_f32());
            self.glide_at = now;
            self.strip.scroll_by(px(step));
            self.glide -= step;
            if self.glide.abs() < 0.5 {
                self.glide = 0.;
            } else {
                window.request_animation_frame();
            }
        }

        // Pages decode to fit the window, so redo them once fullscreen has its size
        if self.refit && window.is_fullscreen() && self.viewport != self.decoded_for {
            self.refit = false;
            self.decoded_for = self.viewport;
            if len > 0 {
                self.release_all(Some(window), cx);
                self.inflight.clear();
                self.generation += 1;
                self.sync(Some(window), cx);
            }
        }

        // A newly turned page starts at its top
        if self.shown != (self.chapter, self.page) {
            self.shown = (self.chapter, self.page);
            self.pan.y = 1e9;
        }
        if self.mode == Mode::Vertical {
            self.pan.x = clamp_pan(self.pan.x, self.column_width() * self.zoom, f32::from(self.viewport.width));
        }

        // In vertical mode the reading position is the page at the top.
        if self.mode == Mode::Vertical && len > 0 {
            self.track_strip();
            let viewport_bottom = self.strip.viewport_bounds().bottom() + px(1.);
            let at_end = self.strip.bounds_for_item(len).is_some_and(|b| b.bottom() <= viewport_bottom);
            let top = if at_end { len - 1 } else { self.strip.logical_scroll_top().item_ix.min(len - 1) };
            let mut last_on_screen = top;
            for seg in &self.segments {
                if seg.len == 0 {
                    continue;
                }
                let last_ix = seg.start + seg.len - 1;
                if self.strip.bounds_for_item(last_ix).is_some_and(|b| b.bottom() <= viewport_bottom)
                    && self.cache.read(cx).contains(&self.key(last_ix))
                {
                    last_on_screen = last_on_screen.max(last_ix);
                }
            }
            if top + 3 >= len {
                self.append_next_chapter(cx);
            }
            // Any sooner could push out a page still on screen
            let fills = self.strip.bounds_for_item(top).map(|b| b.bottom() >= self.strip.viewport_bounds().bottom());
            let above = self.track.up && fills.unwrap_or(self.track.above);
            let turned = std::mem::replace(&mut self.track.above, above) != above;
            if top == self.page && turned {
                self.fetched.clear();
                self.load_next(cx);
            }
            if top != self.page {
                self.page = top;
                let seg = self.segment(top);
                if seg.chapter != self.chapter {
                    self.chapter = seg.chapter;
                }
                self.sync(Some(window), cx);
            }
            self.mark_finished(last_on_screen, cx);
        }

        let body: AnyElement = match self.mode {
            Mode::Paged => {
                let first = if len == 0 { None } else { self.cache.update(cx, |c, _| c.get(&self.key(self.page))) };
                let second = if first.is_some() && self.showing_pair(cx) {
                    self.cache.update(cx, |c, _| c.get(&self.key(self.page + 1)))
                } else {
                    None
                };
                match (first, second) {
                    (Some(a), Some(b)) => {
                        let (left_pic, right_pic) = if self.rtl { (b, a) } else { (a, b) };
                        let base_gap = self.page_gap as f32;
                        let (lw, rw, h) = fit_pair(picture_size(&left_pic), picture_size(&right_pic), base_gap, self.viewport);
                        let (lw, rw, h, gap) = (lw * self.zoom, rw * self.zoom, h * self.zoom, base_gap * self.zoom);
                        self.pan.x = clamp_pan(self.pan.x, lw + rw + gap, f32::from(self.viewport.width));
                        self.pan.y = clamp_pan(self.pan.y, h, f32::from(self.viewport.height));
                        div()
                            .size_full()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .relative()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .when(gap > 0., |d| d.gap(px(gap)))
                                    .left(px(self.pan.x))
                                    .top(px(self.pan.y))
                                    .child(picture_element(&left_pic, lw))
                                    .child(picture_element(&right_pic, rw)),
                            )
                            .into_any_element()
                    }
                    (Some(picture), None) => {
                        let (w, h) = picture_size(&picture);
                        let width = fit_width((w, h), self.viewport) * self.zoom;
                        self.pan.x = clamp_pan(self.pan.x, width, f32::from(self.viewport.width));
                        self.pan.y = clamp_pan(self.pan.y, width * h as f32 / w.max(1) as f32, f32::from(self.viewport.height));
                        div()
                            .size_full()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().relative().flex_none().left(px(self.pan.x)).top(px(self.pan.y)).child(picture_element(&picture, width)))
                            .into_any_element()
                    }
                    _ => {
                        let page = self.page;
                        let failed = self.failed.contains(&page);
                        let slot = self.inflight.contains(&page).then(|| self.loading.get(&page).cloned()).flatten();
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .gap(crate::u(16.))
                            .items_center()
                            .justify_center()
                            .text_color(rgb(MUTED))
                            .child(if len > 0 && !failed { spinner(page, slot) } else { div().child(self.status.clone()).into_any_element() })
                            .when(len > 0 && failed, |d| {
                                d.child(pill("retry", "Retry", false).on_click(cx.listener(move |this, _, _, cx| this.retry_page(page, cx))))
                            })
                            .into_any_element()
                    }
                }
            }
            Mode::Vertical if len == 0 => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(MUTED))
                .child(self.status.clone())
                .into_any_element(),
            Mode::Vertical => {
                let this = cx.entity();
                div()
                    .id("strip")
                    .size_full()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_chrome(cx)))
                    .child(list(self.strip.clone(), move |ix, _window, cx| this.update(cx, |this, cx| this.strip_item(ix, cx))).size_full())
                    .into_any_element()
            }
        };

        let chapter: SharedString = self.chapters[self.chapter]["name"].as_str().unwrap_or("Chapter").to_string().into();
        let last_shown = self.last_visible(cx);
        let seg = self.segment(self.page);
        let local_page = self.page.saturating_sub(seg.start);
        let last_local = last_shown.saturating_sub(seg.start).min(seg.len.saturating_sub(1));
        let position = if seg.len == 0 {
            String::new()
        } else if last_local > local_page {
            format!("{}–{} / {}", local_page + 1, last_local + 1, seg.len)
        } else {
            format!("{} / {}", local_page + 1, seg.len)
        };
        let entity = cx.entity().downgrade();
        let wheel = canvas(|_, _, _| (), move |bounds, _, window, _| {
            let e = entity.clone();
            window.on_mouse_event(move |ev: &ScrollEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && bounds.contains(&ev.position) && e.read_with(cx, |r, _| r.menu != Some(Menu::Chapters)).unwrap_or(false) {
                    let _ = e.update(cx, |r, cx| r.on_wheel(ev, cx));
                }
            });
        })
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut root = div()
            .id("reader")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // The app's zoom shortcuts stop here while reading, so only the page changes size
            .on_action(cx.listener(|this, _: &crate::ZoomIn, _, cx| this.set_zoom(this.zoom + ZOOM_STEP, cx)))
            .on_action(cx.listener(|this, _: &crate::ZoomOut, _, cx| this.set_zoom(this.zoom - ZOOM_STEP, cx)))
            .on_action(cx.listener(|this, _: &crate::ZoomReset, _, cx| this.reset_zoom(cx)))
            .on_pinch(cx.listener(|this, ev: &gpui::PinchEvent, _, cx| this.set_zoom(this.zoom * (1. + ev.delta), cx)))
            .size_full()
            .relative()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(body)
            .child(wheel);
        if self.mode == Mode::Paged {
            root = root
                .child(
                    div()
                        .id("middle")
                        .absolute()
                        .top_0()
                        .left(relative(1. / 3.))
                        .w(relative(1. / 3.))
                        .h_full()
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_chrome(cx))),
                )
                .child(
                    div()
                        .id("prev")
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(relative(1. / 3.))
                        .h_full()
                        .on_click(cx.listener(|this, _, window, cx| this.go(-this.forward(), window, cx))),
                )
                .child(
                    div()
                        .id("next")
                        .absolute()
                        .top_0()
                        .right_0()
                        .w(relative(1. / 3.))
                        .h_full()
                        .on_click(cx.listener(|this, _, window, cx| this.go(this.forward(), window, cx))),
                );
        }
        if self.store.read(cx).prefs().incognito {
            root = root.child(
                div()
                    .absolute()
                    .top(crate::u(18.))
                    .right(crate::u(24.))
                    .flex()
                    .items_center()
                    .gap(crate::u(7.))
                    .px(crate::u(10.))
                    .py(crate::u(5.))
                    .rounded(crate::u(7.))
                    .bg(rgb(crate::theme::WASH))
                    .text_size(crate::u(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(rgb(TEXT))
                    .child(crate::sidebar::spy(true, 1., rgb(crate::ACCENT_TEXT), 16.))
                    .child("Incognito"),
            );
        }
        if !self.chrome && !self.scrubbing && self.menu.is_none() {
            // f32 so 10.1 doesn't show as 10.100000381
            let number = self.chapters.get(self.chapter).and_then(crate::migrate::chapter_number).map(|n| format!("Ch. {}", n as f32));
            return root.when(len > 0, |r| {
                r.child(
                    div()
                        .absolute()
                        .left(crate::u(16.))
                        .bottom(crate::u(14.))
                        .flex()
                        .flex_col()
                        .gap(crate::u(2.))
                        .px(crate::u(9.))
                        .py(crate::u(4.))
                        .rounded(crate::u(6.))
                        .bg(crate::theme::alpha(BG, 0xD8))
                        .font_family(crate::fonts::mono())
                        .text_size(crate::u(11.))
                        .text_color(rgb(MUTED))
                        .whitespace_nowrap()
                        .child(div().max_w(crate::u(200.)).truncate().child(number.map_or(chapter, Into::into)))
                        .child(div().text_color(rgb(BODY)).child(format!("{} {position}", if last_local > local_page { "Pages" } else { "Page" }))),
                )
            });
        }
        let paged = self.mode == Mode::Paged;
        // The page slider makes way for a panel in the same spot
        let slider = match self.menu {
            None => true,
            Some(Menu::Chapters) => false,
            Some(Menu::Layout) => !paged,
            Some(Menu::Keys) => paged,
        };
        let root = root.when(len > 1 && slider, |r| r.child(self.scrubber(cx)));
        let root = match self.menu {
            Some(Menu::Chapters) => root.child(self.chapter_list(cx)),
            Some(Menu::Layout) => root.child(self.layout_panel(cx)),
            Some(Menu::Keys) => root.child(self.keys_panel()),
            None => root,
        };
        let (has_prev, has_next) = (self.chapter + 1 < self.chapters.len(), self.chapter > 0);
        let hover = |this: &mut Self, hovered: &bool, _: &mut Window, cx: &mut Context<Self>| {
            if *hovered {
                this.extend_chrome(cx)
            }
        };
        let button = |id: &'static str, on: bool| choice(id, on).h(crate::u(36.)).px(crate::u(14.));
        let divider = || div().w(px(1.)).h(crate::u(20.)).mx(crate::u(4.)).bg(rgb(LINE));
        // Hidden when the bar leaves no room beside it
        let keys_fit = window.viewport_size().width - px(self.bar_right.get()) >= crate::u(28. + 38. + 12.);
        root.children(self.notice.clone().map(|n| {
            div()
                .absolute()
                .bottom(crate::u(28.))
                .left(crate::u(28.))
                .max_w(crate::u(320.))
                .px_2()
                .py_1()
                .rounded(crate::u(4.))
                .bg(rgb(SURFACE))
                .text_size(crate::u(12.))
                .text_color(rgb(crate::ACCENT_TEXT))
                .child(n)
        }))
            .when(keys_fit, |d| {
                d.child(
                    choice("keys", self.menu == Some(Menu::Keys))
                        .on_hover(cx.listener(hover))
                        .absolute()
                        .right(crate::u(28.))
                        .bottom(crate::u(28.))
                        .size(crate::u(38.))
                        .justify_center()
                        .border_1()
                        .border_color(rgb(LINE))
                        .when(self.menu != Some(Menu::Keys), |d| d.bg(rgb(SURFACE)))
                        .child("?")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_menu(Menu::Keys, cx)
                        })),
                )
            })
            .child(
                div().absolute().bottom(crate::u(24.)).left_0().right_0().flex().justify_center().child(
                    div()
                        .id("bar")
                        .relative()
                        .child({
                            let bar_right = self.bar_right.clone();
                            canvas(
                                move |b, window, _| {
                                    let right = f32::from(b.origin.x + b.size.width);
                                    if bar_right.replace(right) != right {
                                        // A refresh while drawing is ignored
                                        window.on_next_frame(|window, _| window.refresh());
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                        })
                        .on_hover(cx.listener(hover))
                        .flex()
                        .items_center()
                        .gap_1()
                        .p_1()
                        .rounded(crate::u(24.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(crate::LINE))
                        .child(button("prev-ch", false).child("‹").when(!has_prev, |d| d.opacity(0.3)).on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.prev_chapter(cx)
                        })))
                        .child({
                            let on = self.menu == Some(Menu::Chapters);
                            button("chapters", on)
                                .when(!on, |d| d.text_color(rgb(TEXT)).font_weight(gpui::FontWeight::MEDIUM))
                                .child(div().max_w(crate::u(200.)).truncate().child(chapter))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_menu(Menu::Chapters, cx)
                                }))
                        })
                        .child(button("next-ch", false).child("›").when(!has_next, |d| d.opacity(0.3)).on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            if this.chapter > 0 {
                                this.next_chapter(cx)
                            }
                        })))
                        .child(divider())
                        .child(
                            div()
                                .min_w(crate::u(76.))
                                .px(crate::u(10.))
                                .flex()
                                .justify_center()
                                .whitespace_nowrap()
                                .font_family(crate::fonts::mono())
                                .text_size(crate::u(12.))
                                .child(position),
                        )
                        .child(divider())
                        .child(button("zoom-out", false).child("−").when(self.zoom <= ZOOM_MIN, |d| d.opacity(0.3)).on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_zoom(this.zoom - ZOOM_STEP, cx)
                        })))
                        .child(button("zoom-reset", false).min_w(crate::u(62.)).justify_center().child(format!("{:.0}%", self.zoom * 100.)).on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.reset_zoom(cx)
                        })))
                        .child(button("zoom-in", false).child("+").when(self.zoom >= ZOOM_MAX, |d| d.opacity(0.3)).on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.set_zoom(this.zoom + ZOOM_STEP, cx)
                        })))
                        .child(divider())
                        .child({
                            let on = self.menu == Some(Menu::Layout);
                            button("layout", on)
                                .gap(crate::u(8.))
                                .child(gpui::svg().path("icons/layout.svg").flex_none().size(crate::u(16.)).text_color(rgb(if on { crate::theme::ON_SEL } else { BODY })))
                                .child("Layout")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_menu(Menu::Layout, cx)
                                }))
                        })
                        .child(divider())
                        .child(button("close", false).child("Close").on_click(cx.listener(|_, _, _, cx| cx.emit(ReaderEvent::Close)))),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{px, size};

    #[test]
    fn a_stuck_request_is_given_up_on() {
        use futures::future::{pending, ready};
        let stuck = futures::executor::block_on(super::within(ready(()), pending::<Result<u8, String>>()));
        assert_eq!(stuck, Err("Took too long to load".into()));
        let done = futures::executor::block_on(super::within(pending::<()>(), ready(Ok::<u8, String>(7))));
        assert_eq!(done, Ok(7));
    }

    #[test]
    fn start_page_resets_unstarted_unread_mark_but_resumes_in_progress() {
        let mut s = crate::store::Series::new("1".into(), "S".into(), serde_json::json!({ "url": "/m" }));
        s.set_progress(crate::store::Progress {
            chapter_url: "/c1".into(),
            chapter_name: "Ch.1".into(),
            page: 9,
            pages: 20,
            at: 100,
        });

        // Marked unread: chapter_progress is cleared, while s.progress still points to /c1 at page 9.
        s.mark(&["/c1".into()], false);
        assert_eq!(super::start_page(Some(&s), "/c1", 9), 0);

        // Partially read after being marked unread: marks["/c1"] is still false, but chapter_progress is set.
        s.set_progress(crate::store::Progress {
            chapter_url: "/c1".into(),
            chapter_name: "Ch.1".into(),
            page: 5,
            pages: 20,
            at: 200,
        });
        assert_eq!(super::start_page(Some(&s), "/c1", 5), 5);
    }

    #[test]
    fn glide_eats_a_share_and_settles() {
        assert_eq!(super::glide_step(100., 0.), 0.);
        let (mut left, mut frames) = (-100f32, 0);
        while left.abs() >= 0.5 {
            left -= super::glide_step(left, 1. / 60.);
            frames += 1;
        }
        assert!(left <= 0. && frames < 60);
    }

    #[test]
    fn a_series_zoom_wins_over_the_default() {
        assert_eq!(super::start_zoom(None, None), 1.);
        assert_eq!(super::start_zoom(None, Some(1.25)), 1.25);
        assert_eq!(super::start_zoom(Some(2.), Some(1.25)), 2.);
        assert_eq!(super::start_zoom(Some(9.), None), super::ZOOM_MAX);
    }

    #[test]
    fn zoomed_pages_pan_only_as_far_as_their_edges() {
        assert_eq!(super::clamp_pan(500., 800., 1000.), 0.);
        assert_eq!(super::clamp_pan(500., 1600., 1000.), 300.);
        assert_eq!(super::clamp_pan(-1e9, 1600., 1000.), -300.);
        assert_eq!(super::clamp_pan(100., 1600., 1000.), 100.);
    }

    #[test]
    fn scrubber_maps_to_pages() {
        assert_eq!(super::scrub_index(-1., 10), 0);
        assert_eq!(super::scrub_index(0.5, 11), 5);
        assert_eq!(super::scrub_index(2., 10), 9);
        assert_eq!(super::pages_per_segment(600., 40), 1);
        assert_eq!(super::pages_per_segment(600., 200), 2);
    }

    #[test]
    fn the_slider_follows_the_scroll_to_the_end() {
        let pages = |down: f32| [(-down, 2000. - down), (2000. - down, 4000. - down)];
        assert_eq!(super::pages_past(&pages(0.), true, 800.), 0.);
        assert_eq!(super::pages_past(&pages(1000.), true, 800.), 0.5);
        assert_eq!(super::pages_past(&pages(3200.), true, 800.), 2.);
        let along: Vec<f32> = (0..=320).map(|i| super::pages_past(&pages(i as f32 * 10.), true, 800.)).collect();
        assert!(along.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] < 0.02));
        // More pages follow that aren't measured yet
        assert_eq!(super::pages_past(&pages(3200.), false, 800.), 1.6);
    }

    #[test]
    fn pages_fit_inside_the_window() {
        let window = size(px(1280.), px(800.));
        let w = super::fit_width((1000, 3000), window);
        assert!((w - 266.666).abs() < 0.01 && w * 3. <= 800.01);
        assert_eq!(super::fit_width((3000, 1000), window), 1280.);
        assert!((super::fit_width((400, 600), window) * 1.5 - 800.).abs() < 0.01);
    }

    /// Fetches until nothing more fits, holding `room` pages.
    fn preload(page: usize, next_up: usize, room: usize) -> Vec<usize> {
        let mut held: Vec<usize> = vec![];
        while let Some(i) = super::next_fetch(page, next_up, 0..=7, |i| !held.contains(&i), |_| super::all_fit(&vec![Some(400); held.len() + 1], room * 400)) {
            held.push(i);
        }
        held
    }

    #[test]
    fn preloading_stops_when_the_window_does_not_fit_the_cache() {
        assert_eq!(preload(2, 3, 5), [2, 3, 4, 5, 6]);
    }

    #[test]
    fn the_page_above_comes_first_when_reading_up() {
        assert_eq!(preload(3, 2, 2), [3, 2]);
        assert_eq!(preload(3, 4, 2), [3, 4]);
        assert_eq!(preload(0, 1, 1), [0, 1], "the next page loads even when it won't fit");
    }

    #[test]
    fn pages_still_loading_count_towards_the_cache() {
        let (mb, budget) = (1 << 20, 128 << 20);
        let tall = Some(46 * mb);
        assert!(super::all_fit(&[tall, tall], budget));
        assert!(!super::all_fit(&[tall, tall, tall], budget));
        assert!(!super::all_fit(&[tall, None, None], budget), "an unknown size is taken to be as big");
        assert!(super::all_fit(&[None, None, None], budget));
    }

    #[test]
    fn the_strip_turns_only_after_a_real_move_back() {
        let mut t = super::Track::default();
        t.follow(5, 1., 0.25);
        t.follow(5, 1.5, 0.25);
        t.follow(5, 1.4, 0.25);
        assert!(!t.up, "a nudge isn't a turn");
        t.follow(5, 1.6, 0.25);
        t.follow(5, 1.4, 0.25);
        assert!(!t.up, "reading on starts the count again");
        t.follow(5, 1.2, 0.25);
        assert!(t.up);
        t.follow(6, 0., 0.25);
        assert!(!t.up, "the page below means reading down");
    }

    #[test]
    fn a_page_entered_from_its_end_keeps_its_end_in_place() {
        let mut t = super::Track::default();
        t.follow(5, 0., 0.25);
        t.laid.insert(4, 1.42);
        t.laid.insert(6, 1.42);
        t.follow(4, 1.4, 0.25);
        assert_eq!(t.hold(15.), 15. - 1.42);
        assert_eq!(t.hold(1.42), 0.);
        t.follow(6, 0., 0.25);
        assert_eq!(t.hold(15.), 0., "read from its top, it grows downwards");
        t.land(4, 0.71, 0.25, 0.5, 1.42);
        assert_eq!(t.hold(15.), 0., "the slider isn't scrolling up");
    }

    #[test]
    fn a_slider_jump_remembers_how_far_down_the_page_it_landed() {
        let mut t = super::Track::default();
        t.follow(9, 0., 0.25);
        t.land(4, 1., 0.25, 0.5, 2.);
        t.follow(4, 1., 0.25);
        assert_eq!((t.landed, t.from_below), (Some(0.5), false));
        t.follow(4, 1.5, 0.25);
        assert_eq!(t.landed, Some(0.75), "scrolling on moves it along");
        t.follow(3, 1., 0.25);
        assert_eq!((t.landed, t.from_below), (None, true));
    }

    #[test]
    fn double_pages_pair_fit_and_step_around_wide_spreads() {
        let portrait = Some((1000, 1500));
        let wide = Some((2000, 1400));
        assert!(super::can_pair(portrait, portrait));
        assert!(!super::can_pair(wide, portrait));
        assert!(!super::can_pair(portrait, wide));
        assert!(!super::can_pair(portrait, None));

        // Stepping backward skips two portrait pages, or lands on a solo wide spread.
        assert_eq!(super::double_step_back(4, false, portrait, portrait), 2);
        assert_eq!(super::double_step_back(3, false, wide, portrait), 2);
        assert_eq!(super::double_step_back(3, false, portrait, wide), 2);
        assert_eq!(super::double_step_back(1, false, portrait, None), 0);
        // A page that isn't decoded yet could be wide, so only one page back.
        assert_eq!(super::double_step_back(4, false, None, portrait), 3);
        assert_eq!(super::double_step_back(4, false, portrait, None), 3);

        // Height-constrained pair on a wide window: both share full height.
        let (lw, rw, h) = super::fit_pair((1000, 1500), (1000, 1500), 0., size(px(1440.), px(900.)));
        assert!((h - 900.).abs() < 0.01 && (lw - 600.).abs() < 0.01 && (rw - 600.).abs() < 0.01);

        // Width-constrained pair on a narrow window: combined width equals viewport width.
        let (lw, rw, h) = super::fit_pair((1000, 1500), (1000, 1500), 0., size(px(1000.), px(900.)));
        assert!((lw + rw - 1000.).abs() < 0.01 && (h - 750.).abs() < 0.01);

        // Width-constrained pair with a 20px gap: pages + gap fit inside the viewport width.
        let (lw, rw, h) = super::fit_pair((1000, 1500), (1000, 1500), 20., size(px(1000.), px(900.)));
        assert!((lw + rw + 20. - 1000.).abs() < 0.01 && (h - 735.).abs() < 0.01);

        // Page gap cycles through presets and wraps back to 0.
        assert_eq!(super::next_page_gap(0), 8);
        assert_eq!(super::next_page_gap(8), 16);
        assert_eq!(super::next_page_gap(16), 24);
        assert_eq!(super::next_page_gap(24), 0);
    }

    #[test]
    fn shifting_pairs_moves_every_spread_by_one_page() {
        let portrait = Some((1000, 1500));
        // The pages that lead each spread when reading a chapter from the start
        let spreads = |len: usize, shifted: bool| {
            let mut leads = vec![0];
            loop {
                let i = leads[leads.len() - 1];
                let size = |i: usize| portrait.filter(|_| i < len);
                let next = i + if super::leads_pair(i, shifted, size(i), size(i + 1)) { 2 } else { 1 };
                if next >= len {
                    return leads;
                }
                leads.push(next);
            }
        };
        assert_eq!(spreads(6, false), [0, 2, 4]);
        assert_eq!(spreads(6, true), [0, 1, 3, 5]);

        // Stepping back and turning back into the chapter land on the same spreads
        for (len, shifted) in [(1, false), (1, true), (2, false), (2, true), (6, false), (6, true), (7, false), (7, true)] {
            let leads = spreads(len, shifted);
            assert_eq!(super::last_lead(len, shifted), leads[leads.len() - 1], "{len} pages, shifted {shifted}");
            for step in leads.windows(2) {
                assert_eq!(super::double_step_back(step[1], shifted, portrait, portrait.filter(|_| step[1] >= 2)), step[0]);
            }
        }

        // Switching it on moves a pair forward a page, and switching it off moves back
        assert_eq!(super::shifted_page(4, true, true, 10), 5);
        assert_eq!(super::shifted_page(5, false, true, 10), 4);
        assert_eq!(super::shifted_page(9, true, false, 10), 8);
        assert_eq!(super::shifted_page(0, true, true, 10), 0);
    }

    #[test]
    fn finished_chapters_marks_visible_end_and_scrolled_past() {
        let segments = vec![
            super::Segment { chapter: 2, start: 0, len: 5 },
            super::Segment { chapter: 1, start: 5, len: 4 },
            super::Segment { chapter: 0, start: 9, len: 3 },
        ];
        // Still reading middle of first chapter
        assert_eq!(super::finished_chapters(&segments, 1, 2), Vec::<usize>::new());
        // Bottom of chapter 2's last page (index 4) is on screen, even while top is still page 2
        assert_eq!(super::finished_chapters(&segments, 2, 4), vec![2]);
        // Scrolled past chapter 2 into chapter 1 (fast scroll skipped page 4)
        assert_eq!(super::finished_chapters(&segments, 6, 7), vec![2]);
        // Scrolled past chapter 2 and finished chapter 1
        assert_eq!(super::finished_chapters(&segments, 6, 8), vec![2, 1]);
    }
}
