//! The library screen: what you're reading, your saved series, and their new chapters.

use crate::u;
use crate::browse::OpenManga;
use crate::covers::{CARD_H, CARD_W, Covers, Fetch, cover, cover_with_downloads, download_icon, grid};
use crate::images::ImageCache;
use crate::input::{InputEvent, TextInput};
use crate::registry::Registry;
use crate::store::{Series, Store, ago, now_ms};
use crate::segmented::Segmented;
use crate::theme::rgb;
use gpui::{App, ClickEvent, Div, MouseButton, MouseDownEvent, Pixels, Point, Task, px};
use crate::{ACCENT, ACCENT_TEXT, FAINT, LINE, MUTED, RULE, SURFACE, Source, TEXT, heading, pill};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, SharedString, FontWeight, InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState,
    ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window, div, list,
    prelude::FluentBuilder, relative, ScrollHandle, point
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use std::sync::Arc;

mod controls;
mod select;

pub use select::bar_room;

const PAD: f32 = 40.;
const GAP: f32 = 20.;
/// How many recent chapters the Updates page lists.
const UPDATES: usize = 100;
const CONTINUE_READING_SIZE: usize = 10;
/// Failures in a row before a check gives up on a source.
const TRIES: usize = 3;

/// A source that failed during a check
#[derive(Clone)]
struct Failing {
    id: String,
    name: String,
    /// Failures in a row
    run: usize,
    error: String,
    /// Addresses of its series that weren't checked
    left: Vec<String>,
}

impl Failing {
    /// Whether to skip this series, noting it if so
    fn skips(all: &mut [Failing], source: &str, url: &str) -> bool {
        let Some(f) = all.iter_mut().find(|f| f.id == source && f.run >= TRIES) else { return false };
        f.left.push(url.into());
        true
    }

    fn note(all: &mut Vec<Failing>, id: &str, name: &str, url: &str, error: Option<&str>) {
        let i = all.iter().position(|f| f.id == id).unwrap_or_else(|| {
            all.push(Failing { id: id.into(), name: name.into(), run: 0, error: String::new(), left: vec![] });
            all.len() - 1
        });
        match error {
            // A removed series says nothing about the site
            Some(e) if !e.contains("HTTP error 404") && !e.contains("HTTP error 410") => {
                all[i].run += 1;
                all[i].error = e.into();
                all[i].left.push(url.into());
            }
            _ => all[i].run = 0,
        }
    }
}

pub struct Resume {
    pub source: Source,
    pub manga: Value,
    pub chapters: Arc<Vec<Value>>,
    pub index: usize,
    pub page: usize,
}

pub struct GoBrowse;

#[derive(Clone, Copy)]
enum Item {
    Heading,
    Shelf,
    Controls,
    Empty,
    NoMatch,
    Row(usize),
    Line(usize),
    /// A day heading on the Updates page, then that day's series.
    Day(usize),
    /// A row of drops from one day, as a range into `drops`.
    Drops(usize, usize),
    /// Room to scroll the last row above the selection bar
    Foot,
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    New,
    Done,
    Orphaned,
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    LastRead,
    LatestChapter,
    MostNew,
    Unread,
    Title,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Sort::LastRead => "Last read",
            Sort::LatestChapter => "Latest chapter",
            Sort::MostNew => "New chapters",
            Sort::Unread => "Unread count",
            Sort::Title => "Title",
        }
    }

    /// The normal order's name, then the reversed one.
    fn directions(self) -> [&'static str; 2] {
        match self {
            Sort::LastRead | Sort::LatestChapter => ["Newest first", "Oldest first"],
            Sort::MostNew | Sort::Unread => ["Most first", "Fewest first"],
            Sort::Title => ["A–Z", "Z–A"],
        }
    }

    const ALL: [Sort; 5] = [Sort::LastRead, Sort::LatestChapter, Sort::MostNew, Sort::Unread, Sort::Title];
}

/// One series' chapters that came out on the same day.
struct Drop {
    at: i64,
    day: String,
    series: usize,
    chapters: Vec<usize>,
}

/// What to keep in view when the columns change
struct Held {
    top: ListOffset,
    /// The top row's first series, unless the heading shows
    first: Option<Spot>,
    opened: Option<Spot>,
    /// Back at this width, you get the exact spot
    width: f32,
}

#[derive(Clone, Copy)]
enum Spot {
    Day(usize),
    Card(usize),
}

impl Item {
    fn cards(self, cols: usize) -> std::ops::Range<usize> {
        match self {
            Item::Row(r) => r * cols..(r + 1) * cols,
            Item::Line(i) => i..i + 1,
            Item::Drops(a, b) => a..b,
            _ => 0..0,
        }
    }

    fn spot(self, cols: usize) -> Option<Spot> {
        match self {
            Item::Day(i) => Some(Spot::Day(i)),
            _ => self.cards(cols).next().map(Spot::Card),
        }
    }

    fn holds(self, spot: Spot, cols: usize) -> bool {
        match spot {
            Spot::Day(d) => matches!(self, Item::Day(i) if i == d),
            Spot::Card(c) => self.cards(cols).contains(&c),
        }
    }
}

pub struct Library {
    /// The same data drives the Updates page, so new chapters are only checked once.
    pub updates_page: bool,
    page_seen: bool,
    store: Entity<Store>,
    registry: Entity<Registry>,
    cache: Entity<ImageCache>,
    covers: Covers,
    list: ListState,
    /// The list caches row heights, so re-measure after a zoom change.
    zoom_seen: f32,
    /// The average row, a guess for rows not drawn yet
    tall: Pixels,
    items: Vec<Item>,
    held: Option<Held>,
    /// Anywhere else means you scrolled
    rest: Option<ListOffset>,
    settle: u8,
    cols: usize,
    card_w: f32,
    /// Card width right now, mid-slide or not
    drawn_w: f32,
    flow: crate::flow::Flow,
    drop_flow: crate::flow::Flow,
    width: f32,
    /// This frame's library, plus the (series, chapter) pairs for Latest Updates.
    /// The library first, then the series being read if it isn't saved, for the hero.
    series: Vec<Series>,
    library_len: usize,
    updates: Vec<(usize, usize)>,
    drops: Vec<Drop>,
    drop_w: f32,
    checking: Option<(usize, usize)>,
    checked: bool,
    /// How the last check went, shown for a moment
    check_note: Option<SharedString>,
    note_clear: Option<Task<()>>,
    /// Sources the last check gave up on
    skipped: Vec<Failing>,
    skipped_open: bool,
    skipped_closed: Option<Instant>,
    filter: Filter,
    sort: Sort,
    reversed: bool,
    as_list: bool,
    relayout: bool,
    /// The categories you can pick from
    shelves: Vec<crate::store::Category>,
    cats: controls::Cats,
    /// The ones Continue reading follows
    shelf_cats: controls::Cats,
    cat_search: Entity<TextInput>,
    layout_switch: Segmented,
    menu: Option<controls::Menu>,
    menu_closed: Option<(controls::Menu, Instant)>,
    /// What had the keyboard before the search field
    menu_prev: Option<gpui::FocusHandle>,
    kept: usize,
    /// Library indexes after the filter and sort.
    shown: Vec<usize>,
    /// Indexes into `series` for Continue reading.
    shelf: Vec<usize>,
    shelf_scroll: ScrollHandle,
    shelf_anim: Option<Task<()>>,
    shelf_shape: (bool, bool),
    undo_count: usize,
    /// Bumped whenever the store changes. Rebuilding the library clones every series and chapter, so that only
    /// happens when this or the filter, sort, category or page changes, not on every frame.
    data_gen: u64,
    stats: Vec<crate::store::Stats>,
    built_data: Option<(u64, bool)>,
    /// Downloaded chapter counts by source and title, for drawn cards.
    pub on_disk: std::collections::HashMap<(String, String), usize>,
    disk_seen: u64,
    built_view: Option<(controls::Cats, Filter, Sort, bool)>,
    fresh_total: usize,
    picks: select::Picks,
    _subs: Vec<Subscription>,
}

impl EventEmitter<OpenManga> for Library {}
impl EventEmitter<Resume> for Library {}
impl EventEmitter<GoBrowse> for Library {}

/// Slides a sideways row of cards by one card. Dropping the task stops the slide.
pub(crate) fn page_shelf<V: 'static>(handle: ScrollHandle, dir: i32, cx: &mut Context<V>) -> Option<Task<()>> {
    const EPS: f32 = 1.0;
    const ANIMATION_DURATION: u64 = 16;

    // Jump calculation starts here
    let from = handle.offset().x;
    let max_x = handle.max_offset().x;
    let viewport_left = handle.bounds().left();

    let scrolled = -f32::from(from);

    // Each card's left edge in content coordinates in ascending order (0 for the first card).
    // These don't change as you scroll, so they compare directly with `scrolled`.
    let lefts = (0..handle.children_count())
        .filter_map(|ix| handle.bounds_for_item(ix))
        .map(|b| f32::from(b.left() - viewport_left));

    let target = if dir > 0 {
        // Find the next card to the right
        lefts.clone().find(|l| *l > scrolled + EPS)
    } else {
        // Find the next card to the left
        lefts.filter(|l| *l < scrolled - EPS).max_by(f32::total_cmp)
    };

    let target = target?;
    let to = px(-target).clamp(-max_x, px(0.));

    // If distance to move is less than a pixel, skip animation
    if f32::from(to - from).abs() < 0.5 {
        return None;
    }

    // Animation handling starts here
    let y = handle.offset().y;
    let start = Instant::now();
    let duration = Duration::from_millis(280);

    Some(cx.spawn(async move |this, cx| {
        loop {
            let t = (start.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.);
            let eased = 1. - (1. - t).powi(3);
            let x = from + (to - from) * eased;

            let alive = this
                .update(cx, |_, cx| {
                    handle.set_offset(point(x, y));
                    cx.notify();
                })
                .is_ok();

            if !alive || t >= 1. {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(ANIMATION_DURATION))
                .await;
        }
    }))
}

/// The arrow at one end of a sideways row, shown while the pointer is over the row's group
pub(crate) fn shelf_arrow(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    left: bool,
    group: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .absolute()
        .when(left, |d| d.left(u(7.)))
        .when(!left, |d| d.right(u(7.)))
        .top_0()
        .bottom(u(6.))
        .flex()
        .flex_col()
        .justify_center()
        .child(
            div()
                .id(id)
                .size(u(28.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .invisible()
                .group_hover(group, |s| s.visible())
                .hover(|s| s.bg(rgb(crate::theme::ROW)))
                .child(div().text_size(u(22.)).text_color(rgb(TEXT)).child(glyph))
                .on_click(on_click),
        )
}

impl Library {
    pub fn new(store: Entity<Store>, registry: Entity<Registry>, cache: Entity<ImageCache>, cx: &mut Context<Self>) -> Self {
        let cat_search = gpui::AppContext::new(cx, |cx| {
            let mut input = TextInput::new("Find a category", cx);
            input.compact = true;
            input
        });
        let downloads = crate::downloads::get(cx);
        let subs = vec![
            cx.observe(&downloads, |this, _, cx| {
                // Progress notifies often, so only redraw for a change on disk
                if this.disk_seen != crate::downloads::disk_gen() {
                    cx.notify();
                }
            }),
            cx.observe(&cat_search, |_, _, cx| cx.notify()),
            cx.subscribe(&cat_search, |this, _, _: &InputEvent, cx| this.tick_first(cx)),
            cx.observe(&store, |this, _, cx| {
                this.data_gen += 1;
                cx.notify();
            }),
            cx.observe(&registry, |this, registry, cx| {
                // A source's folder needs its language, known once it loads
                this.on_disk.clear();
                if this.filter == Filter::Orphaned {
                    this.built_view = None;
                }
                if registry.read(cx).ready && !this.checked {
                    this.checked = true;
                    if !this.store.read(cx).prefs().launch_check_off {
                        this.check_for_updates(None, cx);
                    }
                }
                cx.notify();
            }),
        ];
        let as_list = std::env::var("NANO_LIBRARY").as_deref() == Ok("list");
        let layout_switch = Segmented::icons(&["Grid", "List"], &["icons/grid.svg", "icons/rows.svg"], usize::from(as_list));
        let cats = controls::Cats { ids: store.read(cx).prefs().start_on.parse().into_iter().collect(), all: false };
        Library {
            shelves: vec![],
            shelf_cats: cats.clone(),
            cats,
            cat_search,
            layout_switch,
            updates_page: false,
            page_seen: false,
            store,
            registry,
            cache,
            covers: Covers::default(),
            zoom_seen: 0.,
            tall: gpui::px(0.),
            list: ListState::new(0, ListAlignment::Top, u(800.)),
            items: vec![],
            held: None,
            rest: None,
            settle: 0,
            cols: 1,
            card_w: CARD_W,
            drawn_w: CARD_W,
            flow: Default::default(),
            drop_flow: Default::default(),
            width: 0.,
            series: vec![],
            library_len: 0,
            updates: vec![],
            drops: vec![],
            drop_w: 0.,
            checking: None,
            checked: false,
            check_note: None,
            note_clear: None,
            filter: Filter::All,
            sort: Sort::LastRead,
            reversed: false,
            // NANO_LIBRARY=list starts in the list view (for testing).
            as_list,
            relayout: false,
            skipped: vec![],
            skipped_open: false,
            skipped_closed: None,
            menu: None,
            menu_closed: None,
            menu_prev: None,
            kept: 0,
            shown: vec![],
            shelf: vec![],
            shelf_scroll: ScrollHandle::new(),
            shelf_anim: None,
            shelf_shape: (false, false),
            undo_count: 0,
            data_gen: 0,
            stats: vec![],
            built_data: None,
            on_disk: Default::default(),
            disk_seen: 0,
            built_view: None,
            fresh_total: 0,
            picks: Default::default(),
            _subs: subs,
        }
    }

    /// `retry` only checks what that source had left.
    fn check_for_updates(&mut self, retry: Option<Failing>, cx: &mut Context<Self>) {
        if self.checking.is_some() {
            return;
        }
        let mut targets: Vec<(Source, Value, Arc<Vec<Value>>, bool)> = {
            let (registry, store) = (self.registry.read(cx), self.store.read(cx));
            let wanted = |s: &&&Series| !store.prefs().pauses(s) && retry.as_ref().is_none_or(|r| r.id == s.source && r.left.iter().any(|url| url == s.url()));
            // A caught up series may have ended since
            let may_end = |s: &Series| s.manga["status"].as_i64() != Some(COMPLETED) && s.stats().caught_up;
            store.library().iter().filter(wanted).filter_map(|s| Some((registry.source(&s.source)?, s.manga.clone(), s.chapters.clone(), may_end(s)))).collect()
        };
        if retry.is_some() {
            // The ones that failed came first, so leave them for last
            targets.reverse();
        }
        if targets.is_empty() {
            self.skipped.retain(|f| retry.as_ref().is_some_and(|r| r.id != f.id));
            return self.note_check("Nothing to check".into(), cx);
        }
        let total = targets.len();
        cx.spawn(async move |this, cx| {
            let (mut found, mut reached) = (0, false);
            let mut failing: Vec<Failing> = vec![];
            for (done, (source, manga, existing_chapters, details)) in targets.into_iter().enumerate() {
                let url = manga["url"].as_str().unwrap_or_default();
                let wanted = this.update(cx, |this, cx| {
                    this.checking = Some((done, total));
                    cx.notify();
                    // It may have been paused since the check began
                    let store = this.store.read(cx);
                    store.get(&source.id, url).is_some_and(|s| !store.prefs().pauses(s))
                });
                if !wanted.unwrap_or(false) || Failing::skips(&mut failing, &source.id, url) {
                    continue;
                }
                let result = source.call(cx, "update", json!({ "manga": manga, "chapters": existing_chapters.as_slice(), "needsDetails": details })).await;
                Failing::note(&mut failing, &source.id, &source.name, url, result.as_ref().err().map(String::as_str));
                let Ok(v) = result else { continue };
                reached = true;
                let chapters = v["chapters"].as_array().cloned().unwrap_or_default();
                let status = v["manga"]["status"].as_i64().filter(|s| details && *s > 0);
                let _ = this.update(cx, |this, cx| {
                    let (new, more) = this.store.update(cx, |store, cx| {
                        if store.get(&source.id, manga["url"].as_str().unwrap_or_default()).is_none() {
                            return (vec![], 0);
                        }
                        let site = if details { &v["siteUrl"] } else { &manga["siteUrl"] };
                        store.follow_rename(&source.id, manga["url"].as_str().unwrap_or_default(), site.as_str(), &chapters, cx);
                        let auto = store.get(&source.id, manga["url"].as_str().unwrap_or_default()).is_some_and(|s| store.prefs().downloads(s));
                        store.update(&source.id, &source.name, &manga, cx, |s| {
                            let known: std::collections::HashSet<String> = s.chapters.iter().filter_map(|c| c["url"].as_str().map(str::to_string)).collect();
                            // Only when the list was known before, or a first check would download everything.
                            let fresh = if auto && s.in_library && !known.is_empty() { chapters.iter().filter(|c| c["url"].as_str().is_some_and(|u| !known.contains(u))).cloned().collect() } else { vec![] };
                            let before = s.counted().len();
                            s.chapters = Arc::new(chapters);
                            if let Some(status) = status {
                                s.manga["status"] = json!(status);
                            }
                            let more = if known.is_empty() { 0 } else { s.counted().len().saturating_sub(before) };
                            // Within the scanlator filter, oldest first.
                            let visible = s.visible();
                            (fresh.into_iter().filter(|c: &Value| visible.iter().any(|v| v["url"] == c["url"])).rev().collect::<Vec<Value>>(), more)
                        })
                    });
                    found += more;
                    if !new.is_empty() {
                        let title = manga["title"].as_str().unwrap_or_default().to_string();
                        let jobs = new.into_iter().map(|chapter| crate::downloads::Job { source: source.clone(), title: title.clone(), manga: manga.clone(), chapter }).collect();
                        crate::downloads::get(cx).update(cx, |d, cx| d.enqueue(jobs, cx));
                    }
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.checking = None;
                failing.retain(|f| f.run >= TRIES);
                match &retry {
                    Some(r) => {
                        this.skipped.retain(|f| f.id != r.id);
                        this.skipped.extend(failing);
                    }
                    // Nothing reached means you're offline
                    None => this.skipped = if reached { failing } else { vec![] },
                }
                if reached && retry.is_none() {
                    this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.last_chapter_check = now_ms()));
                }
                match (reached, found) {
                    (false, _) => this.note_check("Couldn't check".into(), cx),
                    (_, 0) => cx.notify(),
                    _ => this.note_check(format!("Found {found}").into(), cx),
                }
            });
        })
        .detach();
    }

    fn note_check(&mut self, note: SharedString, cx: &mut Context<Self>) {
        self.check_note = Some(note);
        self.note_clear = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                this.check_note = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Skipped sources, with the reasons behind a click
    fn skipped_note(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        let area = if self.updates_page { crate::store::Area::Updates } else { crate::store::Area::Library };
        let shown: Vec<Failing> = self.skipped.iter().filter(|f| !store.prefs().paused_sources.contains(&f.id) && !store.hides(area, &f.id)).cloned().collect();
        if self.checking.is_some() || shown.is_empty() {
            return None;
        }
        let open = self.skipped_open;
        let button = div()
            .id("skipped")
            .h(u(30.))
            .flex()
            .items_center()
            .gap(u(5.))
            .cursor_pointer()
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(ACCENT_TEXT))
            .child(if shown.len() == 1 { "1 source skipped".to_string() } else { format!("{} sources skipped", shown.len()) })
            .child(
                gpui::svg()
                    .path("icons/chevron.svg")
                    .flex_none()
                    .size(u(12.))
                    .text_color(rgb(ACCENT_TEXT))
                    .when(open, |d| d.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI)))),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                // The click that closes it lands here too
                let just_closed = this.skipped_closed.is_some_and(|t| t.elapsed() < Duration::from_millis(300));
                this.skipped_open = !this.skipped_open && !just_closed;
                cx.notify();
            }));
        let rows: Vec<_> = shown
            .into_iter()
            .enumerate()
            .map(|(i, f)| {
                let (id, name, error, left) = (f.id.clone(), f.name.clone(), f.error.clone(), f.left.len());
                let again = crate::catalog::small_button(("skipped-again", i), "Try again", true).on_click(cx.listener(move |this, _, _, cx| {
                    this.skipped_open = false;
                    this.check_for_updates(Some(f.clone()), cx);
                }));
                let pause = crate::catalog::small_button(("skipped-pause", i), format!("Pause {name}"), false).on_click(cx.listener(move |this, _, _, cx| {
                    this.skipped_open = false;
                    this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| crate::store::flip(&mut p.paused_sources, id.clone())));
                }));
                div()
                    .px(u(18.))
                    .py(u(16.))
                    .when(i > 0, |d| d.border_t_1().border_color(rgb(RULE)))
                    .child(div().text_size(u(14.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(TEXT)).child(format!("{name} was skipped")))
                    .child(div().mt(u(4.)).text_color(rgb(crate::BODY)).child(format!("It failed three times in a row, so Nano left it for next time. {left} series weren’t checked.")))
                    .child(div().mt(u(10.)).px(u(10.)).py(u(8.)).rounded(u(6.)).bg(rgb(crate::theme::BG)).font_family(crate::fonts::mono()).text_size(u(12.)).text_color(rgb(MUTED)).child(error))
                    .child(div().mt(u(14.)).flex().flex_wrap().gap(u(8.)).child(again).child(pause))
            })
            .collect();
        let panel = div()
            .id("skipped-menu")
            .w(u(340.))
            .max_h(u(420.))
            .overflow_y_scroll()
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .occlude()
            .children(rows)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.skipped_open = false;
                this.skipped_closed = Some(Instant::now());
                cx.notify();
            }));
        // Kept in the window when it's narrow
        let panel = gpui::anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(u(8.)).child(panel);
        let note = div().relative().child(button).when(open, |d| d.child(div().absolute().top(u(38.)).right_0().child(gpui::deferred(panel).with_priority(1))));
        Some(div().flex().items_center().gap(u(8.)).child(div().text_color(rgb(FAINT)).child("·")).child(note).into_any_element())
    }

    /// The page title, with the check for new chapters on the right.
    fn title(&self, title: &str, note: String, cx: &mut Context<Self>) -> AnyElement {
        let last = self.store.read(cx).prefs().last_chapter_check;
        let (status, color) = match (self.checking, &self.check_note) {
            (Some((done, total)), _) => (format!("Checking {done}/{total}").into(), crate::BODY),
            (None, Some(note)) => (note.clone(), ACCENT_TEXT),
            (None, None) if last > 0 => (format!("Checked {}", ago(last, now_ms()).to_lowercase()).into(), FAINT),
            _ => (SharedString::default(), FAINT),
        };
        let busy = self.checking.is_some();
        let button = crate::catalog::small_button("check-chapters", "Check for new chapters", false)
            .text_color(rgb(TEXT))
            .when(busy, |d| d.opacity(0.45).cursor_default())
            .on_click(cx.listener(|this, _, _, cx| this.check_for_updates(None, cx)));
        let check = div()
            .flex_none()
            .max_w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(14.))
            .text_size(u(13.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .child(div().flex().items_center().gap(u(8.)).text_color(rgb(color)).children(self.checking.map(|(done, total)| ring(done as f32 / total as f32))).child(status))
                    .children(self.skipped_note(cx)),
            )
            .child(button);
        div()
            .px(u(PAD))
            .pt(u(32.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_4()
            .child(div().flex_1().min_w(u(160.)).child(heading(title, note)))
            .when(self.library_len > 0, |d| d.child(check))
            .into_any_element()
    }

    fn resume(&mut self, ix: usize, chapter: Option<usize>, cx: &mut Context<Self>) {
        let s = &self.series[ix];
        let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
        let target = match chapter {
            Some(c) => Some((c, 0)),
            // These chapters are filtered, so the saved series is needed to know what comes next
            None => self.store.read(cx).get(&s.source, s.url()).and_then(|full| full.resume_at(&s.chapters)),
        };
        // With nothing to read next, or no extension to read it with, the series page is the place to go
        let Some((index, page)) = target.filter(|_| !s.chapters.is_empty() && source.installed) else {
            return cx.emit(OpenManga { source, manga: s.manga.clone() });
        };
        cx.emit(Resume { source, manga: s.manga.clone(), chapters: s.chapters.clone(), index, page });
    }

    /// Remembers the top row and the opened card
    fn hold(&mut self, opened: Option<usize>) {
        let top = self.list.logical_scroll_top();
        let bottom = self.list.viewport_bounds().bottom();
        let seen = (top.item_ix..self.items.len()).take_while(|&ix| self.list.bounds_for_item(ix).is_some_and(|b| b.top() < bottom));
        let is = |k: usize, ix: usize| if self.updates_page { self.drops.get(k).is_some_and(|d| d.series == ix) } else { self.shown.get(k) == Some(&ix) };
        let opened = opened.and_then(|s| seen.flat_map(|ix| self.items[ix].cards(self.cols)).find(|&k| is(k, s))).map(Spot::Card);
        self.held = Some(Held { top, first: self.items.get(top.item_ix).and_then(|i| i.spot(self.cols)), opened, width: self.width });
        self.rest = Some(top);
    }

    fn open(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.hold(Some(ix));
        let s = &self.series[ix];
        let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
        cx.emit(OpenManga { source, manga: s.manga.clone() });
    }

    fn menu(&self, ix: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        let s = &self.series[ix];
        let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
        crate::menu::show(source, s.manga.clone(), None, at, cx);
    }

    /// The menu for a card or line, which can start selecting
    fn card_menu(&self, ix: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.picks.on {
            return;
        }
        let s = &self.series[ix];
        let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
        crate::menu::show_with_select(source, s.manga.clone(), at, cx);
    }

    /// Opens a series, or picks it while selecting
    fn click(&mut self, ix: usize, ev: &ClickEvent, cx: &mut Context<Self>) {
        let keys = ev.modifiers();
        if self.picks.on || keys.shift || keys.secondary(cx) {
            self.pick(ix, keys.shift, cx);
        } else {
            self.open(ix, cx);
        }
    }

    fn cover_of(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<Arc<gpui::RenderImage>> {
        let s = &self.series[ix];
        let source = self.registry.read(cx).source(&s.source);
        let url = s.manga["thumbnailUrl"].as_str().map(str::to_string);
        let custom = s.custom_cover.clone();
        self.covers.get_custom(
            &self.cache,
            custom.as_deref(),
            source.map(Fetch::Cover),
            url.as_deref(),
            None,
            |l: &mut Library| &mut l.covers,
            cx,
        )
    }

    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.items.get(ix).copied() {
            Some(Item::Heading) => {
                // Counts follow the picked categories
                let (series, new) = (0..self.library_len)
                    .filter(|&i| self.cats.fit(&self.series[i].categories))
                    .fold((0, 0), |(series, new), i| (series + 1, new + self.stats[i].unread));
                if self.updates_page {
                    return self.title("Updates", format!("{} NEW IN YOUR LIBRARY", self.fresh_total), cx);
                }
                self.title("Library", format!("{series} SERIES · {new} NEW"), cx)
            }
            Some(Item::Shelf) => self.shelf(cx),
            Some(Item::Controls) => self.controls(cx),
            Some(Item::NoMatch) => {
                let text = if self.updates_page { "No new chapters yet. Series you add to your library show up here when they update." } else { "Nothing here with this filter." };
                div().mx(u(PAD)).mt(u(24.)).p(u(40.)).rounded(u(12.)).border_1().border_color(rgb(LINE)).flex().justify_center().text_color(rgb(MUTED)).child(text).into_any_element()
            }
            Some(Item::Line(row)) => self.line(row, cx),
            Some(Item::Empty) => div()
                .px(u(PAD))
                .pt(u(24.))
                .flex()
                .flex_col()
                .items_start()
                .gap_4()
                .child(div().text_color(rgb(MUTED)).child("Nothing saved yet. Open a series in Browse and add it to your library."))
                .child(pill("go-browse", "Browse sources", true).on_click(cx.listener(|_, _, _, cx| cx.emit(GoBrowse))))
                .into_any_element(),
            Some(Item::Row(row)) => {
                let start = row * self.cols;
                let end = (start + self.cols).min(self.shown.len());
                let cards: Vec<AnyElement> = (start..end).map(|i| { let card = self.card(self.shown[i], cx); self.flow.card(i, self.card_w, card).into_any_element() }).collect();
                div().h(self.tall).flex().gap(u(GAP)).px(u(PAD)).pt(u(24.)).children(cards).into_any_element()
            }
            Some(Item::Day(i)) => {
                let day = &self.drops[i].day;
                let now = now_ms();
                let label = if *day == crate::manga::ymd(now) {
                    "TODAY".to_string()
                } else if *day == crate::manga::ymd(now - 86_400_000) {
                    "YESTERDAY".to_string()
                } else {
                    day_label(self.drops[i].at)
                };
                div().px(u(PAD)).pt(u(28.)).pb(u(10.)).font_family(crate::fonts::mono()).text_size(u(11.)).text_color(rgb(FAINT)).child(label).into_any_element()
            }
            Some(Item::Drops(start, end)) => {
                let (w, slot) = (self.drawn_w, self.drop_w);
                let cards: Vec<AnyElement> = (start..end).map(|i| { let card = div().w(u(w)).child(self.drop_card(i, cx)); self.drop_flow.card(i, slot, card).into_any_element() }).collect();
                div().w_full().px(u(PAD)).pb(u(12.)).flex().gap(u(12.)).children(cards).into_any_element()
            }
            Some(Item::Foot) => div().h(u(bar_room())).into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn section_title(text: &'static str) -> impl IntoElement {
        div().font_family(crate::fonts::mono()).text_size(u(13.)).font_weight(FontWeight::MEDIUM).text_color(rgb(MUTED)).child(text)
    }

    fn page_continue_read(&mut self, dir: i32, cx: &mut Context<Self>) {
        // Assigning a new task drops (cancels) any animation still running
        if let Some(slide) = page_shelf(self.shelf_scroll.clone(), dir, cx) {
            self.shelf_anim = Some(slide);
        }
    }

    fn shelf(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let avail = self.width / crate::zoom() - 2. * PAD;
        let n = ((avail + 14.) / 314.).floor().clamp(1., 3.) as usize;
        let w = (avail - 14. * (n - 1) as f32) / n as f32;
        let cards: Vec<AnyElement> = self.shelf.clone().into_iter().take(CONTINUE_READING_SIZE).map(|ix| {
            let image = self.cover_of(ix, cx);
            let s = &self.series[ix];
            let p = s.progress.clone().unwrap_or_else(|| unreachable!());
                let page = if p.pages == 0 {
                    0.
                } else {
                    ((p.page + 1) as f32 / p.pages as f32).min(1.)
                };
            div()
                .id(("shelf", ix))
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.menu(ix, ev.position, cx)))
                    .group("shelf-card")
                .w(u(w))
                .flex_none()
                .flex()
                .gap(u(14.))
                .p(u(12.))
                .rounded(u(12.))
                .map(crate::theme::card)
                .cursor_pointer()
                .hover(|d| d.bg(rgb(crate::HOVER)))
                .child(
                    div()
                        .id(("shelf-cover", ix))
                        .flex_none()
                        .child(cover(image, s.title(), 74., 106., 0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open(ix, cx);
                            cx.stop_propagation();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(5.))
                        .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(u(6.))
                                    .child(
                                        div().flex_1().min_w_0().child(
                            div()
                                .id(("shelf-title", ix))
                                .self_start()
                                .max_w_full()
                                .text_size(u(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(s.title().to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open(ix, cx);
                                    cx.stop_propagation();
                                })),
                                        ),
                                    )
                                    .child(
                                        crate::remove_history_button(
                                            ("shelf-rm", ix),
                                            "shelf-card",
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                let (source, url) = {
                                                    let s = &this.series[ix];
                                                    (s.source.clone(), s.url().to_string())
                                                };
                                                this.store.update(cx, |store, cx| {
                                                    store.remove_from_history(&source, &url, cx);
                                                });
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(u(13.))
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(if p.pages > 0 {
                                        format!("{} · page {} of {}", p.chapter_name, p.page + 1, p.pages)
                                    } else {
                                        format!("{} · page {}", p.chapter_name, p.page + 1)
                                    }),
                        )
                        .child(div().flex_1())
                            .child(
                                div().h(u(3.)).rounded(u(2.)).bg(rgb(crate::theme::TRACK)).child(
                                    div()
                                        .h_full()
                                        .rounded(u(2.))
                                        .w(relative(page))
                                        .bg(rgb(crate::theme::BAR)),
                                ),
                            )
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .gap_2()
                                .font_family(crate::fonts::mono())
                                .text_size(u(11.))
                                .text_color(rgb(FAINT))
                                .child(div().truncate().child(s.source_name.clone()))
                                .child(div().flex_none().child(ago(p.at, now_ms()))),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.resume(ix, None, cx)))
                .into_any_element()
            })
            .collect();

        let (undo_count, picking) = (self.undo_count, self.picks.on);

        div()
            .w_full()
            .px(u(PAD))
            .pt(u(30.))
            .flex()
            .flex_col()
            .gap(u(14.))
            .when(!cards.is_empty(), |d| {
                d.child(div().when(picking, |d| d.opacity(0.4)).child(Self::section_title("CONTINUE READING")))
                    .child(
                        div()
                            .w_full()
                            .relative()
                            .when(picking, |d| d.opacity(0.4))
                            .flex()
                            .flex_row()
                            .group("continue-reading")
                            .child(
                                // Scrollable area of continue reading
                                div()
                                    .id("continue-reading-scroll")
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .gap(u(14.))
                                    .pb(u(6.))
                                    .overflow_x_scroll()
                                    .restrict_scroll_to_axis()
                                    .track_scroll(&self.shelf_scroll)
                                    .children(cards),
                            )
                            .child(
                                // Left arrow key
                                shelf_arrow(
                                    "continue-reading-prev", "‹", true, "continue-reading",
                                        cx.listener(move |this, _, _, cx| {
                                            this.page_continue_read(-1, cx);
                                            cx.notify();
                                            cx.stop_propagation();
                                    }),
                                )
                            )
                            .child(
                                // Right arrow key
                                shelf_arrow(
                                    "continue-reading-next", "›", false, "continue-reading",
                                        cx.listener(move |this, _, _, cx| {
                                            this.page_continue_read(1, cx);
                                            cx.notify();
                                            cx.stop_propagation();
                                    }),
                                )
                            )
                            // Not part of a selection, so it can't be clicked
                            .when(picking, |d| d.child(div().absolute().inset_0().block_mouse_except_scroll()))
                        )
            })
            .when(undo_count > 0, |d| {
                d.child(crate::history_undo_banner(
                    "lib",
                    self.store.clone(),
                    undo_count,
                ))
            })
            .into_any_element()
    }

    fn line(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let i = self.shown[row];
        // Keeps the first cover as far down as in the grid
        let above = if row == 0 { 16. } else { 0. };
        let image = self.cover_of(i, cx);
        let badge_on = self.store.read(cx).prefs().download_badge;
        let on_disk = self.downloads_of(i, cx);
        let s = &self.series[i];
        let chapter = s.progress.as_ref().map_or_else(|| format!("{} chapters", s.chapters.len()), |p| p.chapter_name.clone());
        let when = s.progress.as_ref().map_or(String::new(), |p| ago(p.at, now_ms()));
        let (count, word) = self.count_of(i);
        let picked = self.is_picked(i);
        let row = div()
            .id(("line", i))
            .px(u(6.))
            .py(u(8.))
            .flex()
            .items_center()
            .gap(u(16.))
            .border_b_1()
            .border_color(rgb(RULE))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::theme::ROW)))
            .when(picked, |d| d.bg(rgb(crate::theme::ROW)))
            .children(self.picks.on.then(|| select::circle(picked, false)))
            .child(div().flex_none().child(cover(image, "", 40., 56., 0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::MEDIUM).truncate().child(s.title().to_string()))
                    .child(div().text_size(u(13.)).text_color(rgb(MUTED)).truncate().child(chapter)),
            )
            .child(div().w(u(160.)).flex_none().truncate().text_size(u(13.)).text_color(rgb(MUTED)).child(s.source_name.clone()))
            .child(div().w(u(110.)).flex_none().text_size(u(13.)).text_color(rgb(MUTED)).child(when))
            .children(badge_on.then(|| {
                let column = div().w(u(60.)).flex_none().flex().items_center().justify_end().gap(u(4.)).font_family(crate::fonts::mono()).text_size(u(12.)).text_color(rgb(MUTED));
                column.when(on_disk > 0, |d| d.child(download_icon(MUTED)).child(on_disk.to_string()))
            }))
            .child(
                div()
                    .w(u(90.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .font_family(crate::fonts::mono())
                    .text_size(u(12.))
                    .text_color(rgb(ACCENT_TEXT))
                    .map(|d| if count > 0 { d.child(format!("{count} {word}")) } else { d.child(crate::check(16., ACCENT_TEXT)) }),
            )
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.card_menu(i, ev.position, cx)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| this.click(i, ev, cx)));
        div().w_full().px(u(PAD)).pt(u(above)).child(row).into_any_element()
    }

    /// The number a card shows follows the sort.
    fn count_of(&self, i: usize) -> (usize, &'static str) {
        match self.sort {
            Sort::Unread => (self.stats[i].not_read, "unread"),
            _ => (self.stats[i].unread, "new"),
        }
    }

    /// Downloaded chapters of a series, or 0 with the badge off.
    fn downloads_of(&mut self, i: usize, cx: &App) -> usize {
        if !self.store.read(cx).prefs().download_badge {
            return 0;
        }
        let s = &self.series[i];
        // Read when first drawn, which is quick for a local folder
        *self.on_disk.entry((s.source.clone(), s.title().to_string())).or_insert_with(|| {
            let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
            crate::downloads::downloaded(&source, s.title()).len()
        })
    }

    fn card(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let image = self.cover_of(i, cx);
        let on_disk = self.downloads_of(i, cx);
        let (count, word) = self.count_of(i);
        let s = &self.series[i];
        let st = self.stats[i];
        let title = s.title().to_string();
        let label = cover_label(&st, s.manga["status"].as_i64());
        let p = self.store.read(cx).prefs();
        let (picking, picked) = (self.picks.on, self.is_picked(i));
        let (dim, badge) = (st.caught_up && !p.hide_cover_dim && !picked, if p.hide_cover_count { 0 } else { count });
        // The circle takes the label's corner
        let shown = label.filter(|_| !p.hide_cover_labels && !picking);
        let sub = match count {
            _ if st.caught_up => format!("{} · {}", label.unwrap_or_default(), s.source_name),
            0 => s.source_name.clone(),
            n => format!("{n} {word} · {}", s.source_name),
        };
        div()
            .id(("lib", i))
            .w(u(self.drawn_w))
            .flex()
            .flex_col()
            .gap_2()
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .child(card_cover(cover_with_downloads(image, &title, self.drawn_w, self.drawn_w * CARD_H / CARD_W, badge, on_disk), &st, shown, dim))
                    .when(picked, |d| d.child(div().absolute().top(u(-4.)).bottom(u(-4.)).left(u(-4.)).right(u(-4.)).rounded(u(8.)).border_2().border_color(rgb(ACCENT))))
                    .when(picking, |d| d.child(select::circle(picked, true).absolute().top(u(8.)).left(u(8.)))),
            )
            .child(div().text_size(u(13.5)).font_weight(FontWeight::MEDIUM).truncate().child(title))
            .child(div().mt(u(-5.)).text_size(u(12.)).text_color(rgb(FAINT)).truncate().child(sub))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.card_menu(i, ev.position, cx)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| this.click(i, ev, cx)))
            .into_any_element()
    }

    fn drop_card(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let si = self.drops[i].series;
        let chapters = self.drops[i].chapters.clone();
        let image = self.cover_of(si, cx);
        let s = &self.series[si];
        let read = s.read_flags(&s.chapters);
        let is_new = |ci: usize| !read[ci];
        let fresh: Vec<usize> = chapters.iter().copied().filter(|&ci| is_new(ci)).collect();
        // Start from the oldest new one, so nothing gets skipped.
        let open = fresh.iter().max().or(chapters.iter().max()).copied();
        let shown = 3;
        let lines: Vec<AnyElement> = chapters
            .iter()
            .take(shown)
            .map(|&ci| {
                let new = is_new(ci);
                div()
                    .flex()
                    .items_center()
                    .gap(u(8.))
                    .text_size(u(13.5))
                    .text_color(rgb(if new { crate::BODY } else { FAINT }))
                    .child(div().flex_none().size(u(5.)).rounded(u(3.)).bg(rgb(if new { ACCENT } else { LINE })))
                    .child(div().min_w_0().truncate().child(s.chapters[ci]["name"].as_str().unwrap_or("Chapter").to_string()))
                    .into_any_element()
            })
            .collect();
        let more = chapters.len().saturating_sub(shown);
        let badge = if fresh.is_empty() {
            div().font_family(crate::fonts::mono()).text_size(u(11.)).text_color(rgb(FAINT)).child("READ")
        } else {
            div()
                .h(u(22.))
                .px(u(9.))
                .rounded(u(11.))
                .flex()
                .items_center()
                .bg(rgb(ACCENT))
                .font_family(crate::fonts::mono())
                .text_size(u(11.))
                .text_color(rgb(crate::theme::ON_ACCENT))
                .child(format!("{} NEW", fresh.len()))
        };
        let card = div()
            .id(("drop", i))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &MouseDownEvent, _, cx| this.menu(si, ev.position, cx)))
            .flex()
            .gap(u(16.))
            .p(u(12.))
            .rounded(u(12.))
            .border_1()
            .border_color(rgb(RULE))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(crate::theme::ROW)))
            .when(fresh.is_empty(), |d| d.opacity(0.6))
            .child(div().flex_none().child(cover(image, "", 52., 74., 0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(u(5.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(u(10.))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(s.title().to_string()))
                            .child(div().flex_none().text_size(u(12.)).text_color(rgb(FAINT)).child(s.source_name.clone())),
                    )
                    .children(lines)
                    .when(more > 0, |d| d.child(div().pl(u(13.)).text_size(u(12.5)).text_color(rgb(FAINT)).child(format!("+{more} more")))),
            )
            .child(div().flex_none().child(badge))
            .when_some(open, |d, ci| d.on_click(cx.listener(move |this, _, _, cx| this.resume(si, Some(ci), cx))));
        card.h_full().into_any_element()
    }
}

/// "SUN 16 NOV" for a date in milliseconds.
fn day_label(ms: i64) -> String {
    const DAYS: [&str; 7] = ["THU", "FRI", "SAT", "SUN", "MON", "TUE", "WED"];
    const MONTHS: [&str; 12] = ["JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC"];
    let ymd = crate::manga::ymd(ms);
    let (month, day) = (ymd[5..7].parse::<usize>().unwrap_or(1), ymd[8..10].trim_start_matches('0').to_string());
    format!("{} {day} {}", DAYS[ms.div_euclid(86_400_000).rem_euclid(7) as usize], MONTHS[month - 1])
}

/// The status sources give a series that has ended.
const COMPLETED: i64 = 2;

fn cover_label(st: &crate::store::Stats, status: Option<i64>) -> Option<&'static str> {
    match st.caught_up {
        true if status == Some(COMPLETED) => Some("Finished"),
        true => Some("Caught up"),
        false => st.read_fraction.map(|_| "Reading"),
    }
}

/// A small ring that fills as the check runs.
fn ring(done: f32) -> Div {
    let paint = move |bounds: gpui::Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
        let (width, top) = (f32::from(u(2.)), -std::f32::consts::FRAC_PI_2);
        let r = f32::from(bounds.size.width) / 2. - width / 2.;
        crate::reader::arc(window, bounds.center(), r, width, top, std::f32::consts::TAU, LINE);
        if done > 0. {
            crate::reader::arc(window, bounds.center(), r, width, top, std::f32::consts::TAU * done, ACCENT);
        }
    };
    div().flex_none().size(u(14.)).child(gpui::canvas(|_, _, _| (), paint).size_full())
}

/// A cover with its label and a thin progress line along the bottom.
fn card_cover(cover: AnyElement, st: &crate::store::Stats, label: Option<&'static str>, dim: bool) -> impl IntoElement {
    let caught_up = st.caught_up;
    // Marking everything read leaves no reading progress, but it's still caught up
    div().relative().child(cover).when_some(st.read_fraction.or(caught_up.then_some(1.)), |d, f| {
        d.when(dim, |d| d.child(div().absolute().inset_0().rounded(u(4.)).bg(crate::theme::alpha(crate::theme::FADE, 0x99))))
            .children(label.map(|label| {
                div()
                    .absolute()
                    .top(u(8.))
                    .left(u(8.))
                    .h(u(24.))
                    .px(u(8.))
                    .rounded(u(12.))
                    .flex()
                    .items_center()
                    .bg(rgb(if caught_up { crate::theme::SHADE } else { crate::theme::TAG }))
                    .font_family(crate::fonts::mono())
                    .text_size(u(10.5))
                    .text_color(rgb(if caught_up { crate::theme::ON_SHADE } else { crate::theme::ON_TAG }))
                    .child(label.to_uppercase())
            }))
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(u(3.))
                    .rounded_b(u(4.))
                    .bg(crate::theme::alpha(crate::theme::SHADE, 0x80))
                    .child(div().h_full().w(relative(f)).bg(rgb(crate::theme::BAR))),
            )
    })
}

impl Render for Library {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.zoom_seen != crate::zoom() {
            self.zoom_seen = crate::zoom();
            self.list.remeasure();
        }
        let width = crate::content_width(window);
        if self.settle == 0 && self.held.is_some() {
            let now = self.list.logical_scroll_top();
            if *self.rest.get_or_insert(now) != now {
                self.held = None;
            }
        }
        if self.width != width && self.width > 0. {
            if self.held.is_none() {
                self.hold(None);
            }
            self.settle = crate::place::SETTLE;
        }
        self.width = width;
        (self.cols, self.card_w) = grid(width, PAD, GAP, CARD_W);
        let undo_count = self.store.read(cx).history_undo().len();
        self.undo_count = undo_count;
        let data_key = (self.data_gen, self.updates_page);
        let same_view = self.built_view == Some((self.cats.clone(), self.filter, self.sort, self.reversed));
        let disk = crate::downloads::disk_gen();
        if self.disk_seen != disk {
            self.disk_seen = disk;
            self.on_disk.clear();
        }
        if self.built_data != Some(data_key) {
            let store = self.store.read(cx);
            let area = if self.updates_page { crate::store::Area::Updates } else { crate::store::Area::Library };
            (self.series, self.stats) = store.library().into_iter().filter(|s| !store.hides_series(area, s)).cloned().map(|mut s| {
                // Counted before filtering, which drops chapters only a hidden scanlator has
                let stats = s.stats();
                // Chapters after the scanlator filter. Not saved.
                s.chapters = Arc::new(s.visible());
                s.hidden_scanlators.clear();
                s.scanlators_chosen = true;
                (s, stats)
            }).unzip();
            self.library_len = self.series.len();
            self.shelves = store.categories().into_iter().filter(|c| !store.hides_category(c.id)).collect();
            for cats in [&mut self.cats, &mut self.shelf_cats] {
                cats.ids.retain(|id| self.shelves.iter().any(|c| c.id == *id));
            }
            let reading: Vec<Series> = store.history().into_iter()
                .filter(|s| !store.hides_series(crate::store::Area::History, s))
                .filter(|s| self.shelf_cats.fit(&s.categories))
                .take(CONTINUE_READING_SIZE)
                .cloned()
                .map(|mut s| {
                    s.chapters = Arc::new(s.visible());
                    s.hidden_scanlators.clear();
                    s.scanlators_chosen = true;
                    s
                })
                .collect();
            if self.updates_page {
                let mut updates: Vec<(usize, usize, i64)> = self
                    .series
                    .iter()
                    .enumerate()
                    .flat_map(|(si, s)| {
                        s.chapters.iter().take(UPDATES).enumerate().filter_map(move |(ci, c)| Some((si, ci, c["dateUpload"].as_i64().filter(|d| *d > 0)?)))
                    })
                    .collect();
                updates.sort_by_key(|u| -u.2);
                let updates: Vec<(usize, usize, i64)> = updates.into_iter().take(UPDATES).collect();
                self.updates = updates.iter().map(|&(s, c, _)| (s, c)).collect();
                self.fresh_total = self.updates.iter().filter(|(si, ci)| !self.series[*si].read_flags(&self.series[*si].chapters)[*ci]).count();
                // UTC days. Switch to local time if sources start giving hours.
                let mut drops: Vec<Drop> = vec![];
                for (si, ci, at) in updates {
                    let day = crate::manga::ymd(at);
                    match drops.iter_mut().find(|d| d.day == day && d.series == si) {
                        Some(d) => d.chapters.push(ci),
                        None => drops.push(Drop { at, day, series: si, chapters: vec![ci] }),
                    }
                }
                // Chapter lists run newest first, so this puts each day's newest chapter on top.
                drops.iter_mut().for_each(|d| d.chapters.sort());
                self.drops = drops;
            } else {
                self.updates.clear();
                self.drops.clear();
                self.fresh_total = 0;
            }
            // Something read from Browse without saving still belongs on the shelf.
            self.shelf = reading
                .into_iter()
                .map(|r| match self.series.iter().position(|x| x.source == r.source && x.url() == r.url()) {
                    Some(i) => i,
                    None => {
                        self.series.push(r);
                        self.series.len() - 1
                    }
                })
                .collect();

            self.built_data = Some(data_key);
            self.built_view = None;
        }
        let view_key = Some((self.cats.clone(), self.filter, self.sort, self.reversed));
        if self.built_view != view_key {
            let mut shown: Vec<usize> = (0..self.library_len)
                .filter(|&i| self.cats.fit(&self.series[i].categories) && self.passes(i, self.filter, cx))
                .collect();
            let latest = |i: usize| self.series[i].chapters.iter().filter_map(|c| c["dateUpload"].as_i64()).max().unwrap_or(0);
            match self.sort {
                Sort::LastRead => {}
                // Series from sources that give no dates go last
                Sort::LatestChapter => shown.sort_by_cached_key(|&i| std::cmp::Reverse(latest(i))),
                Sort::MostNew => shown.sort_by_key(|&i| std::cmp::Reverse(self.stats[i].unread)),
                Sort::Unread => shown.sort_by_key(|&i| std::cmp::Reverse(self.stats[i].not_read)),
                Sort::Title => shown.sort_by_cached_key(|&i| self.series[i].title().to_lowercase()),
            }
            if self.reversed {
                shown.reverse();
                // Undated series stay last either way
                if self.sort == Sort::LatestChapter {
                    shown.sort_by_cached_key(|&i| latest(i) <= 0);
                }
            }
            self.shown = shown;
            self.keep_shown_picks();
            self.built_view = view_key;
        }

        let mut items = vec![Item::Heading];
        if self.updates_page {
            if self.drops.is_empty() {
                items.push(Item::NoMatch);
            }
            let avail = self.width / crate::zoom() - 2. * PAD;
            let cols = ((avail + 12.) / 472.).floor().max(1.) as usize;
            self.drop_w = (avail - 12. * (cols - 1) as f32) / cols as f32;
            let mut start = 0;
            while start < self.drops.len() {
                let day = &self.drops[start].day;
                let end = start + self.drops[start..].iter().take_while(|d| &d.day == day).count();
                items.push(Item::Day(start));
                let mut row = start;
                while row < end {
                    items.push(Item::Drops(row, (row + cols).min(end)));
                    row += cols;
                }
                start = end;
            }
        } else {
            let shape = (!self.shelf.is_empty(), undo_count > 0);
            if self.shelf_shape != shape {
                self.shelf_shape = shape;
                self.list.remeasure();
            }
            if shape.0 || shape.1 {
                items.push(Item::Shelf);
            }
            if self.library_len == 0 {
                items.push(Item::Empty);
            } else {
                items.push(Item::Controls);
                if self.shown.is_empty() {
                    items.push(Item::NoMatch);
                } else if self.as_list {
                    items.extend((0..self.shown.len()).map(Item::Line));
                } else {
                    items.extend((0..self.shown.len().div_ceil(self.cols)).map(Item::Row));
                }
                if self.picks.on {
                    items.push(Item::Foot);
                }
            }
        }
        let keep = items.iter().position(|i| matches!(i, Item::Controls)).map_or(0, |c| c + 1);
        // A guess for rows not drawn yet, so the scrollbar knows how long the list is
        let tall = {
            use crate::scrollbar::line;
            if self.updates_page {
                let days = items.iter().filter(|i| matches!(i, Item::Day(_))).count() as f32;
                let rows: Vec<usize> = items.iter().filter_map(|i| if let Item::Drops(a, b) = i { Some((*a..*b).map(|d| self.drops[d].chapters.len()).max().unwrap_or(0)) } else { None }).collect();
                let row = |n: usize| {
                    let text = line(14.) + (line(13.5) + u(5.)) * n.min(3) as f32 + if n > 3 { line(12.5) + u(5.) } else { gpui::px(0.) };
                    text.max(u(74.)) + u(36.) + gpui::px(2.)
                };
                let all = rows.iter().fold((u(38.) + line(11.)) * days, |sum, &n| sum + row(n));
                all / (days + rows.len() as f32).max(1.)
            } else if self.as_list {
                u(72.) + gpui::px(1.)
            } else {
                u(self.card_w * CARD_H / CARD_W + 24. + 16. - 5.) + line(13.5) + line(12.)
            }
        };
        if self.page_seen != self.updates_page {
            self.page_seen = self.updates_page;
            self.held = None;
            self.list.reset_with_uniform_height(items.len(), tall);
            self.kept = keep;
        }
        // Continue reading can come or go, so swap just its row to keep your place
        if keep > 0 && self.kept > 0 && keep != self.kept {
            self.list.splice(1..self.kept - 1, keep - 2);
            self.kept = keep;
            self.relayout = true;
        }
        // Swap only what follows the controls, so changing them keeps your scroll position.
        let old = self.list.item_count();
        if self.relayout || items.len() != old {
            let top = self.list.logical_scroll_top();
            let stay = same_view && !self.relayout;
            self.relayout = false;
            if keep == self.kept && keep <= old {
                self.list.splice(keep..old, items.len() - keep);
                self.list.clone().with_uniform_item_height(tall);
                // Rows came or went in the same view, so stay put
                if stay {
                    self.list.scroll_to(top);
                }
            } else {
                self.list.reset_with_uniform_height(items.len(), tall);
            }
            self.kept = keep;
        }
        if (tall - self.tall).abs() > gpui::px(1.) {
            crate::scrollbar::guess_rows(&self.list, keep, tall);
        }
        self.tall = tall;
        // Rows reflow, so go back to the same series
        if let Some(held) = self.held.as_ref().filter(|_| self.settle > 0) {
            // Then just enough to show the opened card
            let first_pass = self.settle == crate::place::SETTLE;
            let find = |spot: Spot| items.iter().position(|i| i.holds(spot, self.cols));
            if first_pass {
                let item_ix = held.first.and_then(find).unwrap_or(held.top.item_ix);
                self.list.scroll_to(ListOffset { item_ix, ..held.top });
            }
            if let Some(ix) = held.opened.filter(|_| held.width != width).and_then(find) {
                self.list.scroll_to_reveal_item(ix);
            }
            window.request_animation_frame();
            self.rest = None;
        }
        self.settle = self.settle.saturating_sub(1);
        self.items = items;

        let leaving = if self.updates_page {
            let cols = self.items.iter().map(|i| if let Item::Drops(a, b) = i { b - a } else { 0 }).max().unwrap_or(1);
            self.drawn_w = self.drop_flow.begin(cols, self.drop_w, 12., tall);
            let w = self.drawn_w;
            let before: Vec<usize> = self.drop_flow.before().into_iter().filter(|&i| i < self.drops.len()).collect();
            let cards = before.into_iter().map(|i| (i, div().w(u(w)).child(self.drop_card(i, cx)).into_any_element())).collect();
            self.drop_flow.leaving(cards).map(IntoElement::into_any_element)
        } else {
            self.drawn_w = self.flow.begin(self.cols, self.card_w, GAP, tall);
            let before: Vec<usize> = self.flow.before().into_iter().filter(|&i| i < self.shown.len() && !self.as_list).collect();
            let cards = before.into_iter().map(|i| (i, self.card(self.shown[i], cx))).collect();
            self.flow.leaving(cards).map(IntoElement::into_any_element)
        };
        let bar = self.bar(cx);
        let this = cx.entity();
        div().size_full().pb(u(24.)).child(
            div().relative().h_full().w(px(width) + crate::flow::spill()).child(list(self.list.clone(), move |ix, _window, cx| {
                let item = this.update(cx, |this, cx| this.item(ix, cx));
                div().w(px(width)).child(item).into_any_element()
            }).size_full()).children(leaving).children(bar),
        ).child(crate::scrollbar((self.list.clone(), tall)))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_source_is_skipped_after_three_failures_in_a_row() {
        use super::Failing;
        let mut all = vec![];
        let note = |all: &mut Vec<Failing>, url: &str, error: Option<&str>| Failing::note(all, "1", "Kagane", url, error);
        note(&mut all, "a", Some("Timed out"));
        note(&mut all, "b", Some("Timed out"));
        note(&mut all, "c", None);
        note(&mut all, "d", Some("Timed out"));
        note(&mut all, "e", Some("HTTP error 404"));
        note(&mut all, "f", Some("Timed out"));
        note(&mut all, "g", Some("Timed out"));
        assert!(!Failing::skips(&mut all, "1", "h"), "an answer starts the count again");
        note(&mut all, "h", Some("HTTP error 500"));
        assert!(Failing::skips(&mut all, "1", "i"));
        assert!(!Failing::skips(&mut all, "2", "j"), "other sources carry on");
        assert_eq!(all[0].left, ["a", "b", "d", "f", "g", "h", "i"]);
        assert_eq!(all[0].error, "HTTP error 500");
    }

    #[test]
    fn only_completed_series_are_finished() {
        let done = crate::store::Stats { caught_up: true, read_fraction: Some(1.), ..Default::default() };
        assert_eq!(super::cover_label(&done, Some(2)), Some("Finished"));
        assert_eq!(super::cover_label(&done, Some(1)), Some("Caught up"));
        assert_eq!(super::cover_label(&done, None), Some("Caught up"));
        let reading = crate::store::Stats { read_fraction: Some(0.5), ..Default::default() };
        assert_eq!(super::cover_label(&reading, Some(2)), Some("Reading"));
        assert_eq!(super::cover_label(&Default::default(), Some(2)), None);
    }

    #[test]
    fn day_labels_name_the_weekday() {
        assert_eq!(super::day_label(0), "THU 1 JAN");
        assert_eq!(super::day_label(1_704_067_200_000), "MON 1 JAN"); // 2024-01-01
        assert_eq!(super::day_label(1_731_715_200_000), "SAT 16 NOV"); // 2024-11-16
    }
}
