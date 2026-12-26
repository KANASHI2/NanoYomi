//! One series: details, then its chapters, in one scrolling list (some series have thousands).
//! Chapters can be searched and filtered by scanlator, which on multi-language sources means by language too.

use crate::scrollbar;
use crate::u;
use crate::covers::{Covers, Fetch, Folder, earliest_chapter, local_key};
use crate::images::ImageCache;
use crate::input::{InputEvent, TextInput, ime_hook};
use crate::store::{ChapterProgress, Store, default_visible, now_ms, scanlator_counts, visible_chapters};
use crate::{ACCENT, BODY, FAINT, HOVER, LINE, MUTED, RULE, Source, TEXT, heading, pill};
use crate::theme::rgb;
use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext, Bounds, Context, Entity, EventEmitter, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ListAlignment, ListState, ObjectFit, ParentElement, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Window, canvas, div, img, list, point, prelude::FluentBuilder,
    px, relative, };
use serde_json::{Value, json};
use std::sync::Arc;

const DATE_W: f32 = 96.;
const PAD: f32 = 24.;
/// Tags shown before the rest are folded away.
const TAGS_SHOWN: usize = 6;
/// A description longer than this is folded to DESC_FOLD_H until opened, and can be folded again.
const DESC_FOLD_CHARS: usize = 240;
const DESC_FOLD_H: f32 = 84.;
/// The series panel's width beside the grid.
pub const PANEL: f32 = 440.;

const ZOOM_IN: std::time::Duration = std::time::Duration::from_millis(340);
const ZOOM_OUT: std::time::Duration = std::time::Duration::from_millis(280);

/// The cover opened large.
struct Zoom {
    image: Arc<gpui::RenderImage>,
    /// The large copy is loaded, and is ours to free.
    full: bool,
    closing: bool,
}

pub enum MangaEvent {
    Back,
    Read { chapters: Arc<Vec<Value>>, index: usize, page: usize },
    Migrate,
}

#[derive(Clone, Copy)]
enum Item {
    Hero,
    Bar,
    Header,
    Row(usize),
    Empty,
}

pub struct MangaView {
    pub source: Source,
    cache: Entity<ImageCache>,
    store: Entity<Store>,
    covers: Covers,
    /// The cover and its blurred copy.
    backdrop: Option<(Arc<gpui::RenderImage>, Arc<gpui::RenderImage>)>,
    /// Whether that copy was made for a light theme
    backdrop_light: bool,
    /// Set for a series opened from Downloaded, which can borrow its cover from disk
    folder: Option<Folder>,
    zoom: Option<Zoom>,
    /// Where the small cover is on screen.
    thumb_at: std::rc::Rc<std::cell::Cell<Bounds<gpui::Pixels>>>,
    pub manga: Value,
    chapters: Arc<Vec<Value>>,
    /// Shown from downloads alone, so only downloaded chapters list.
    local: bool,
    /// Hidden scanlators. Until the user picks, only the main group shows.
    hidden: Vec<String>,
    chosen: bool,
    tags_open: bool,
    desc_open: bool,
    /// Counts toggles so each one restarts the animation, and the text's full height once drawn.
    desc_moves: usize,
    desc_full: std::rc::Rc<std::cell::Cell<f32>>,
    /// `menu_closed` stops the click that closed the menu from reopening it.
    menu: bool,
    menu_closed: Option<std::time::Instant>,
    /// Chapters after the scanlator filter, and the rows left after the search.
    visible: Arc<Vec<Value>>,
    rows: Vec<usize>,
    search: Entity<TextInput>,
    list: ListState,
    /// The list caches row heights, so re-measure after a zoom change.
    zoom_seen: f32,
    /// The average row, a guess for rows not drawn yet
    tall: gpui::Pixels,
    items: Vec<Item>,
    status: SharedString,
    updating: bool,
    /// The last update didn't load, so the site may want a sign-in.
    failed: bool,
    /// Read state of each chapter in `visible`, and the bookmarked urls, from the saved record.
    read: Vec<bool>,
    partial: Vec<Option<ChapterProgress>>,
    bookmarks: std::collections::BTreeSet<String>,
    /// Folder names of the chapters on disk.
    downloaded: std::collections::HashSet<String>,
    /// The categories menu, and when it last closed so the click that closed it doesn't reopen it.
    cat_menu: bool,
    cat_closed: Option<std::time::Instant>,
    cat_scroll: ScrollHandle,
    scan_scroll: ScrollHandle,
    cat_focus: FocusHandle,
    cat_prev: Option<FocusHandle>,
    cat_typed: Entity<TextInput>,
    /// Forgets what was typed after a pause
    cat_forget: Option<gpui::Task<()>>,
    /// The chapter whose actions menu is open, and where.
    row_menu: Option<(usize, gpui::Point<gpui::Pixels>)>,
    /// The trackers drawer, over the panel while open.
    tracking: Option<Entity<crate::tracking::Tracking>>,
    /// Bumped when the store, downloads, chapters, scanlator filter or search change. The chapter rows are only
    /// rebuilt then, since that copies every chapter.
    data_gen: u64,
    built: Option<u64>,
    /// The search text the rows are filtered by.
    query: String,
    groups: Vec<(String, usize)>,
    desc_blocks: Vec<crate::rich::Block>,
    dl_completed_gen: u64,
    had_active_downloads: bool,
    /// The download choices beside the chapter sort, and when they last closed
    dl_menu: bool,
    dl_closed: Option<std::time::Instant>,
    /// How far each tracker icon's colour has filled, for the ones that have been hovered
    link_fills: std::collections::HashMap<i64, Fill>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<MangaEvent> for MangaView {}

impl MangaView {
    pub fn new(source: Source, cache: Entity<ImageCache>, store: Entity<Store>, manga: Value, cx: &mut Context<Self>) -> Self {
        Self::build(source, cache, store, manga, None, cx)
    }

    /// A series shown from its downloads alone: no network, and only these chapters.
    pub fn local(source: Source, cache: Entity<ImageCache>, store: Entity<Store>, manga: Value, chapters: Vec<Value>, cx: &mut Context<Self>) -> Self {
        Self::build(source, cache, store, manga, Some(chapters), cx)
    }

    fn build(source: Source, cache: Entity<ImageCache>, store: Entity<Store>, mut manga: Value, local: Option<Vec<Value>>, cx: &mut Context<Self>) -> Self {
        let is_local = local.is_some();
        // Saved series show their stored chapters straight away until the update below lands.
        let saved = store.read(cx).get(&source.id, manga["url"].as_str().unwrap_or_default()).cloned();
        // It may be saved under an older address
        if let Some(s) = &saved {
            manga["url"] = s.url().into();
        }
        let search = cx.new(|cx| TextInput::new("Search chapters…", cx));
        let downloads = crate::downloads::get(cx);
        let (dl_completed_gen, had_active_downloads) = {
            let dl = downloads.read(cx);
            (dl.completed_gen, dl.touches_series(&source.id, manga["title"].as_str().unwrap_or_default()))
        };
        let cat_focus = cx.focus_handle();
        let cat_typed = cx.new(|cx| TextInput::unseen(cat_focus.clone(), cx));
        let subs = vec![
            cx.observe(&cat_typed, Self::on_cat_typed),
            cx.on_release(|this, cx| {
                let backdrop = this.backdrop.take().map(|(_, blurred)| blurred);
                let large = this.zoom.take().filter(|z| z.full).map(|z| z.image);
                crate::drop_images(cx, None, backdrop.into_iter().chain(large).collect());
            }),
            cx.observe(&store, |this, _, cx| this.changed(cx)),
            cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify()),
            // The input only emits on Enter, and also notifies when just the cursor moves, so compare the text.
            cx.observe(&search, |this, search, cx| {
                let query = search.read(cx).text.trim().to_lowercase();
                if query != this.query {
                    this.query = query;
                    this.changed(cx);
                }
            }),
            cx.observe(&downloads, |this, downloads, cx| this.on_downloads(downloads, cx)),
        ];
        let status = if is_local {
            String::new()
        } else if !source.installed {
            format!("{} isn't installed. Showing what was saved.", source.name)
        } else {
            String::new()
        };
        let downloaded = crate::downloads::downloaded(&source, manga["title"].as_str().unwrap_or_default());
        let chapters = local.map(Arc::new).or_else(|| saved.as_ref().map(|s| s.chapters.clone())).unwrap_or_default();
        let groups = scanlator_counts(&chapters);
        let desc_blocks = manga["description"].as_str().filter(|t| !t.trim().is_empty()).map(crate::rich::parse).unwrap_or_default();
        let title = manga["title"].as_str().unwrap_or_default();
        let folder = is_local.then(|| crate::downloads::series_dir(&source, title)).flatten().map(|dir| Folder { key: local_key(&dir), chapter: earliest_chapter(&chapters), dir });
        let mut view = MangaView {
            folder,
            source,
            cache,
            store,
            covers: Covers::default(),
            backdrop: None,
            backdrop_light: false,
            zoom: None,
            thumb_at: Default::default(),
            manga,
            chapters,
            hidden: if is_local { vec![] } else { saved.as_ref().map(|s| s.hidden_scanlators.clone()).unwrap_or_default() },
            chosen: is_local || saved.as_ref().is_some_and(|s| s.scanlators_chosen),
            tags_open: false,
            desc_open: false,
            desc_moves: 0,
            desc_full: Default::default(),
            local: is_local,
            // NANO_DEMO_MODE=series-menu opens with the scanlator menu shown (for testing).
            menu: crate::demo_mode() == "series-menu",
            menu_closed: None,
            visible: Arc::default(),
            rows: vec![],
            search,
            zoom_seen: 0.,
            tall: gpui::px(0.),
            list: ListState::new(0, ListAlignment::Top, u(800.)),
            items: vec![],
            read: vec![],
            partial: vec![],
            bookmarks: Default::default(),
            row_menu: None,
            cat_menu: false,
            cat_closed: None,
            cat_scroll: ScrollHandle::new(),
            scan_scroll: ScrollHandle::new(),
            cat_focus,
            cat_prev: None,
            cat_typed,
            cat_forget: None,
            downloaded,
            tracking: None,
            status: status.into(),
            data_gen: 0,
            built: None,
            query: String::new(),
            groups,
            desc_blocks,
            dl_completed_gen,
            had_active_downloads,
            dl_menu: false,
            dl_closed: None,
            link_fills: Default::default(),
            updating: false,
            failed: false,
            _subs: subs,
        };
        view.update(cx);
        view
    }

    fn update(&mut self, cx: &mut Context<Self>) {
        if self.updating || self.local || !self.source.installed {
            return; // extension's gone, so show what was saved
        }
        let saved = self.store.read(cx).get(&self.source.id, self.url()).map(|s| s.manga.clone());
        // The saved id may be missing or wrong
        let request = match saved.as_ref().and_then(|s| crate::store::with_found_id(s, &self.manga)) {
            Some(manga) => json!({ "manga": manga, "chapters": [] }),
            None => json!({ "manga": saved.as_ref().unwrap_or(&self.manga), "chapters": &*self.chapters }),
        };
        let source = self.source.clone();
        self.updating = true;
        self.failed = false;
        self.status = if self.chapters.is_empty() { "loading chapters…".into() } else { "".into() };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = source.call(cx, "update", request).await;
            let _ = this.update(cx, |this, cx| {
                this.updating = false;
                match result {
                    Ok(v) => {
                        this.manga = v["manga"].clone();
                        this.desc_blocks = this.manga["description"].as_str().filter(|t| !t.trim().is_empty()).map(crate::rich::parse).unwrap_or_default();
                        this.chapters = Arc::new(v["chapters"].as_array().cloned().unwrap_or_default());
                        let (source, url, site, chapters) = (this.source.id.clone(), this.url().to_string(), v["siteUrl"].as_str(), this.chapters.clone());
                        if this.store.update(cx, |s, cx| s.follow_rename(&source, &url, site, &chapters, cx)) {
                            this.manga["siteUrl"] = v["siteUrl"].clone();
                        }
                        this.groups = scanlator_counts(&this.chapters);
                        this.changed(cx);
                        this.status = "".into();
                        this.save(cx, |_| {});
                        if crate::demo().is_some() && !this.chapters.is_empty() && !crate::demo_mode().starts_with("series") {
                            let last = this.chapters.len() - 1;
                            let url = this.chapters[last]["url"].as_str().unwrap_or_default();
                            let page = this.store.read(cx).get(&this.source.id, this.url()).map_or(0, |s| s.resume_page(url));
                            cx.emit(MangaEvent::Read { chapters: this.chapters.clone(), index: last, page });
                        }
                    }
                    Err(e) => {
                        this.status = e.into();
                        this.failed = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the source's site in the app to sign in, then loads the series again.
    fn open_site(&mut self, cx: &mut Context<Self>) {
        let closed = crate::challenge::browse(cx, &self.source);
        cx.spawn(async move |this, cx| {
            if closed.await.is_ok() {
                let _ = this.update(cx, |this, cx| this.update(cx));
            }
        })
        .detach();
    }

    /// Saves details, chapters and the filter to the series' record. `force` creates the record.
    fn save(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut crate::store::Series)) {
        let (source, manga, chapters, hidden, chosen, local) =
            (self.source.clone(), self.manga.clone(), self.chapters.clone(), self.hidden.clone(), self.chosen, self.local);
        self.store.update(cx, |store, cx| {
            if store.get(&source.id, manga["url"].as_str().unwrap_or_default()).is_some() {
                store.update(&source.id, &source.name, &manga, cx, |s| {
                    s.manga = manga.clone();
                    if !local || s.chapters.is_empty() {
                        s.chapters = chapters;
                        s.hidden_scanlators = hidden;
                        s.scanlators_chosen = chosen;
                    }
                    f(s);
                });
            }
        });
    }

    fn toggle_library(&mut self, cx: &mut Context<Self>) {
        let (source, manga) = (self.source.clone(), self.manga.clone());
        if self.store.read(cx).get(&self.source.id, self.url()).is_some_and(|s| s.in_library) {
            self.save(cx, |_| {});
            let url = self.url().to_string();
            return self.store.update(cx, |store, cx| store.remove_from_library(&[(source.id.clone(), url)], cx));
        }
        self.store.update(cx, |store, cx| store.update(&source.id, &source.name, &manga, cx, |s| s.in_library = true));
        self.save(cx, |s| {
            s.in_library = true;
            s.added_at = now_ms();
        });
    }

    /// `None` toggles all of them: shows every one, or hides them all if they're already shown.
    fn toggle_scanlator(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        match name {
            None if self.chosen && self.hidden.is_empty() => self.hidden = scanlator_counts(&self.chapters).into_iter().map(|(g, _)| g).collect(),
            None => self.hidden.clear(),
            Some(name) => match self.hidden.iter().position(|h| *h == name) {
                Some(i) => _ = self.hidden.remove(i),
                None => self.hidden.push(name),
            },
        }
        self.chosen = true;
        self.save(cx, |_| {});
        self.changed(cx);
    }

    fn title(&self) -> String {
        self.manga["title"].as_str().unwrap_or_default().to_string()
    }

    /// Opens the series' page on the source's site in the default browser. The extension builds the link.
    fn open_in_browser(&mut self, cx: &mut Context<Self>) {
        let (source, manga) = (self.source.clone(), self.manga.clone());
        cx.spawn(async move |this, cx| {
            let result = source.call(cx, "mangaUrl", json!({ "manga": manga })).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(v) if v.as_str().is_some_and(|u| u.starts_with("http")) => cx.open_url(v.as_str().unwrap_or_default()),
                Ok(_) => {
                    this.status = "The source didn't give a link for this series".into();
                    cx.notify();
                }
                Err(e) => {
                    this.status = e.into();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh_downloaded(&mut self, cx: &mut Context<Self>) {
        self.downloaded = crate::downloads::downloaded(&self.source, &self.title());
        self.changed(cx);
    }

    fn on_downloads(&mut self, downloads: Entity<crate::downloads::Downloads>, cx: &mut Context<Self>) {
        let title = self.title();
        let (completed_gen, last_completed, touches) = {
            let dl = downloads.read(cx);
            (dl.completed_gen, dl.last_completed.clone(), dl.touches_series(&self.source.id, &title))
        };
        let mut notify = false;
        if completed_gen != self.dl_completed_gen {
            self.dl_completed_gen = completed_gen;
            if let Some((sid, t, ch_name)) = last_completed
                && sid == self.source.id
                && t == title
            {
                self.downloaded.insert(ch_name);
                if self.local {
                    self.data_gen += 1;
                }
                notify = true;
            }
        }
        if touches || self.had_active_downloads {
            self.had_active_downloads = touches;
            notify = true;
        }
        if notify {
            cx.notify();
        }
    }

    /// Something the chapter rows are built from changed.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.data_gen += 1;
        cx.notify();
    }

    fn job(&self, i: usize) -> crate::downloads::Job {
        crate::downloads::Job { source: self.source.clone(), title: self.title(), manga: self.manga.clone(), chapter: self.visible[i].clone() }
    }

    fn is_downloaded(&self, i: usize) -> bool {
        self.downloaded.contains(&crate::downloads::chapter_name(&self.visible[i]))
    }

    fn download(&mut self, rows: Vec<usize>, cx: &mut Context<Self>) {
        let jobs = rows.into_iter().map(|i| self.job(i)).collect();
        crate::downloads::get(cx).update(cx, |d, cx| d.enqueue(jobs, cx));
        self.row_menu = None;
        cx.notify();
    }

    /// Changes the saved record, creating it if needed.
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut crate::store::Series)) {
        let (source, manga) = (self.source.clone(), self.manga.clone());
        self.store.update(cx, |store, cx| store.update(&source.id, &source.name, &manga, cx, |_| {}));
        self.save(cx, f);
        self.row_menu = None;
        crate::sync::run(self.store.clone(), cx);
        cx.notify();
    }

    fn open_tracking(&mut self, cx: &mut Context<Self>) {
        let key = (self.source.id.clone(), self.url().to_string());
        let (store, cache, title) = (self.store.clone(), self.cache.clone(), self.title());
        let view = cx.new(|cx| crate::tracking::Tracking::new(store, cache, key, title, cx));
        self._subs.push(cx.subscribe(&view, |this, _, _: &crate::tracking::Close, cx| {
            this.tracking = None;
            cx.notify();
        }));
        self.tracking = Some(view);
        cx.notify();
    }

    pub fn close_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.zoom.is_some() {
            self.close_cover(cx);
            return true;
        }
        if self.tracking.take().is_some() {
            cx.notify();
            return true;
        }
        if self.dl_menu {
            self.dl_menu = false;
            cx.notify();
            return true;
        }
        if self.menu {
            self.menu = false;
            cx.notify();
            return true;
        }
        if self.row_menu.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    fn url_of(&self, i: usize) -> String {
        self.visible[i]["url"].as_str().unwrap_or_default().to_string()
    }

    fn open_cats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cat_menu = true;
        self.cat_prev = window.focused(cx);
        self.cat_typed.update(cx, |t, cx| t.clear(cx));
        self.cat_scroll.set_offset(Point::default());
        window.focus(&self.cat_focus, cx);
        cx.notify();
    }

    fn close_cats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.cat_menu {
            return;
        }
        self.cat_menu = false;
        match self.cat_prev.take() {
            Some(prev) => window.focus(&prev, cx),
            None => window.blur(cx),
        }
        cx.notify();
    }

    fn on_cat_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let erase = k.key == "backspace" && !(k.modifiers.platform || k.modifiers.control || k.modifiers.alt);
        if erase || self.cat_typed.read(cx).is_composing() {
            self.cat_typed.update(cx, |t, cx| t.on_key(ev, window, cx));
        } else if k.key == "escape" {
            self.close_cats(window, cx);
            cx.stop_propagation();
        }
    }

    /// Scrolls to the category being typed
    fn on_cat_typed(&mut self, typed: Entity<TextInput>, cx: &mut Context<Self>) {
        let needle = typed.read(cx).text.to_lowercase();
        self.cat_forget = None;
        cx.notify();
        if needle.is_empty() {
            return;
        }
        if let Some(i) = self.store.read(cx).categories().iter().position(|c| c.name.to_lowercase().starts_with(&needle)) {
            self.cat_scroll.scroll_to_top_of_item(i);
        }
        self.cat_forget = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
            typed.update(cx, |t, cx| {
                if !t.is_composing() {
                    t.clear(cx);
                }
            });
        }));
    }

    /// An icon per tracker, opening the linked entry, or else a search for the title
    fn tracker_links(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tracks = self.store.read(cx).get(&self.source.id, self.url()).map(|s| s.tracks.clone()).unwrap_or_default();
        let title = self.title();
        div().w_full().flex().justify_center().gap(u(18.)).children(crate::track::TRACKERS.map(|tracker| {
            // Synced entries can come from elsewhere, so only web addresses are opened
            let entry = tracks
                .iter()
                .find(|t| t.tracker == tracker && (t.url.starts_with("https://") || t.url.starts_with("http://")))
                .map(|t| t.url.clone());
            let linked = entry.is_some();
            let url = entry.unwrap_or_else(|| crate::track::search_url(tracker, &title));
            let tip = format!("{} {}", if linked { "Open on" } else { "Search" }, crate::track::name(tracker));
            let (plain, colour) = crate::track::icons(tracker);
            let fill = self.link_fills.get(&tracker).copied();
            let layer = div().absolute().top_0().left_0().size_full();
            let colour = match fill {
                None => layer.into_any_element(),
                Some(f) if f.since.elapsed() >= FILL => layer.when(f.over, |d| d.child(ink(colour, 1.))).into_any_element(),
                Some(f) => layer
                    .with_animation(("tracker-fill", tracker as usize * 100_000 + f.moves), gpui::Animation::new(FILL).with_easing(gpui::ease_in_out), move |d, t| d.child(ink(colour, f.from + (f.target() - f.from) * t)))
                    .into_any_element(),
            };
            div()
                .id(("tracker-link", tracker as usize))
                .relative()
                .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                    let last = this.link_fills.get(&tracker).copied();
                    let next = Fill { over: *over, moves: last.map_or(0, |f| f.moves + 1), from: last.map_or(0., |f| f.now()), since: std::time::Instant::now() };
                    this.link_fills.insert(tracker, next);
                    cx.notify();
                }))
                .flex_none()
                .size(u(28.))
                .rounded(u(8.))
                .bg(rgb(crate::theme::TILE))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(if plain.ends_with(".svg") {
                    gpui::svg().path(plain).size(u(24.)).text_color(rgb(crate::theme::SHADE)).into_any_element()
                } else {
                    img(plain).size(u(28.)).rounded(u(8.)).into_any_element()
                })
                .child(colour)
                .when(linked, |d| d.child(div().absolute().bottom(u(-3.)).right(u(-3.)).size(u(10.)).rounded(u(5.)).border_2().border_color(rgb(crate::PANEL_BG)).bg(rgb(crate::ACCENT))))
                .tooltip(move |_, cx| cx.new(|_| crate::Tip(tip.clone().into())).into())
                .on_click(move |_, _, cx| cx.open_url(&url))
        }))
    }

    fn categories_button(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let all = self.store.read(cx).categories();
        let mine = self.store.read(cx).get(&self.source.id, self.url()).map(|s| s.categories.clone()).unwrap_or_default();
        let names: Vec<String> = all.iter().filter(|c| mine.contains(&c.id)).map(|c| c.name.clone()).collect();
        let label = match names.len() {
            0 => "No category".to_string(),
            1 => names[0].clone(),
            n => format!("{} + {}", names[0], n - 1),
        };
        let button = pill("categories", label, false).on_click(cx.listener(|this, _, window, cx| {
            let just_closed = this.cat_closed.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300));
            if !this.cat_menu && !just_closed {
                this.open_cats(window, cx);
            } else {
                this.close_cats(window, cx);
            }
        }));
        let rows = all.into_iter().map(|c| {
            let on = mine.contains(&c.id);
            let id = c.id;
            div()
                .id(("category", id as usize))
                .px(u(12.))
                .py(u(8.))
                .flex()
                .items_center()
                .gap(u(10.))
                .rounded(u(6.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(crate::HOVER)))
                .child(
                    div()
                        .flex_none()
                        .size(u(16.))
                        .rounded(u(4.))
                        .border_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(on, |d| d.bg(rgb(crate::ACCENT)).border_color(rgb(crate::ACCENT)).child(crate::check(12., crate::theme::ON_ACCENT)))
                        .when(!on, |d| d.border_color(rgb(LINE))),
                )
                .child(div().flex_1().min_w_0().truncate().text_size(u(13.)).child(c.name))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit(cx, |s| {
                        if let Some(i) = s.categories.iter().position(|o| *o == id) {
                            s.categories.remove(i);
                        } else {
                            s.categories.push(id);
                        }
                    })
                }))
        });
        let empty = self.store.read(cx).categories().is_empty();
        let bar = scrollbar(self.cat_scroll.clone());
        let typed = self.cat_typed.read(cx);
        let preview = typed
            .is_composing()
            .then(|| typed.composed().px(u(10.)).py(u(6.)).border_b_1().border_color(rgb(RULE)).text_size(u(12.5)).text_color(rgb(TEXT)));
        let panel = div()
            .id("categories-menu")
            .track_focus(&self.cat_focus)
            .on_key_down(cx.listener(Self::on_cat_key))
            .occlude()
            .w(u(240.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(crate::theme::INSET))
            .shadow_lg()
            .child(div().absolute().top_0().left(u(10.)).right_0().h(u(28.)).child(ime_hook(self.cat_typed.clone())))
            .children(preview)
            .child(
                div()
                    .id("categories-scroll")
                    .track_scroll(&self.cat_scroll)
                    .max_h(u(360.))
                    .overflow_y_scroll()
                    .p(u(5.))
                    .children(rows)
                    .when(empty, |d| d.child(div().p(u(10.)).text_size(u(13.)).text_color(rgb(MUTED)).child("No categories yet. Add them in Settings."))),
            )
            .child(bar)
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.cat_closed = Some(std::time::Instant::now());
                this.close_cats(window, cx);
            }));
        div()
            .relative()
            .max_w_full()
            .child(button)
            .when(self.cat_menu, |d| d.child(gpui::deferred(panel.absolute().top(u(50.)).left_0()).with_priority(2)))
            .into_any_element()
    }

    /// Chapters that aren't on disk or in the queue, oldest first so they finish in reading order
    fn not_downloaded(&self, unread_only: bool, cx: &App) -> Vec<usize> {
        let states = &crate::downloads::get(cx).read(cx).states;
        (0..self.visible.len())
            .rev()
            .filter(|&i| !(unread_only && self.read.get(i).copied().unwrap_or(false)) && !self.is_downloaded(i) && !states.contains_key(self.visible[i]["url"].as_str().unwrap_or_default()))
            .collect()
    }

    fn download_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let button = div()
            .id("download-chapters")
            .size(u(40.))
            .rounded(u(20.))
            .border_1()
            .border_color(rgb(LINE))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(crate::theme::ROW)))
            .child(gpui::svg().path("icons/download.svg").size(u(15.)).text_color(rgb(crate::TEXT)))
            .tooltip(|_, cx| cx.new(|_| crate::Tip("Download".into())).into())
            .on_click(cx.listener(|this, _, _, cx| {
                let just_closed = this.dl_closed.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300));
                this.dl_menu = !this.dl_menu && !just_closed;
                cx.notify();
            }));
        let panel = self.dl_menu.then(|| {
            let choices: Vec<AnyElement> = [("download-unread", "Download unread", true), ("download-all", "Download all", false)]
                .into_iter()
                .filter_map(|(id, label, unread_only)| {
                    let count = self.not_downloaded(unread_only, cx).len();
                    (count > 0).then(|| {
                        div()
                            .id(id)
                            .px(u(12.))
                            .py(u(7.))
                            .flex()
                            .justify_between()
                            .gap(u(12.))
                            .rounded(u(6.))
                            .text_size(u(13.))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(crate::HOVER)))
                            .child(label)
                            .child(mono(div()).text_color(rgb(FAINT)).child(count.to_string()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.dl_menu = false;
                                let rows = this.not_downloaded(unread_only, cx);
                                this.download(rows, cx)
                            }))
                            .into_any_element()
                    })
                })
                .collect();
            let nothing = choices.is_empty();
            let own = {
                let store = self.store.read(cx);
                store.get(&self.source.id, self.url()).filter(|s| s.in_library).map(|s| (s.auto_download, store.prefs().auto_downloads(&s.categories)))
            };
            let auto = own.map(|(own, follows)| {
                let options = [("auto-follow", "Follow Settings", None), ("auto-always", "Always download", Some(true)), ("auto-never", "Never download", Some(false))].map(|(id, label, value)| {
                    let on = own == value;
                    div()
                        .id(id)
                        .px(u(12.))
                        .py(u(7.))
                        .flex()
                        .justify_between()
                        .gap(u(12.))
                        .rounded(u(6.))
                        .text_size(u(13.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(rgb(crate::HOVER)).text_color(rgb(crate::ACCENT_TEXT)))
                        .hover(|s| s.bg(rgb(crate::HOVER)))
                        .child(label)
                        .when(value.is_none(), |d| d.child(mono(div()).text_color(rgb(FAINT)).child(if follows { "on" } else { "off" })))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let (source, url) = (this.source.id.clone(), this.url().to_string());
                            this.store.update(cx, |s, cx| s.set_auto_download(&source, &url, value, cx));
                            cx.notify();
                        }))
                });
                div()
                    .flex()
                    .flex_col()
                    .gap(u(2.))
                    .child(div().h(px(1.)).my(u(5.)).bg(rgb(LINE)))
                    .child(div().px(u(12.)).pt(u(3.)).pb(u(2.)).text_size(u(12.)).text_color(rgb(MUTED)).child("When a new chapter comes out"))
                    .children(options)
            });
            let panel = div()
                .id("download-choices")
                .occlude()
                .w(u(240.))
                .p(u(5.))
                .rounded(u(10.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(crate::theme::INSET))
                .shadow_lg()
                .children(choices)
                .when(nothing, |d| d.child(div().px(u(12.)).py(u(7.)).text_size(u(13.)).text_color(rgb(MUTED)).child("Nothing left to download")))
                .children(auto)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.dl_menu = false;
                    this.dl_closed = Some(std::time::Instant::now());
                    cx.notify();
                }));
            below_button(panel, 1)
        });
        div().flex_none().relative().child(button).children(panel).into_any_element()
    }

    fn download_badge(&self, i: usize, cx: &App) -> Option<AnyElement> {
        use crate::downloads::State;
        let state = crate::downloads::get(cx).read(cx).states.get(&self.url_of(i)).cloned();
        let text = |t: String, color: u32| mono(div()).flex_none().text_size(u(11.)).text_color(rgb(color)).child(t).into_any_element();
        match state {
            Some(State::Running(done, total)) => Some(text(format!("{done}/{total}"), crate::ACCENT_TEXT)),
            Some(State::Queued) => Some(text("queued".into(), FAINT)),
            Some(State::Failed(_)) => Some(text("failed".into(), crate::theme::BAD)),
            None if self.is_downloaded(i) => Some(gpui::svg().path("icons/downloaded.svg").flex_none().size(u(13.)).text_color(rgb(FAINT)).into_any_element()),
            None => None,
        }
    }

    /// How tall a chapter row is, on average
    fn row_height(&self) -> gpui::Pixels {
        use crate::scrollbar::line;
        let share = |n: usize| n as f32 / self.rows.len().max(1) as f32;
        let named = self.rows.iter().filter(|&&i| self.visible[i]["scanlator"].as_str().is_some_and(|s| !s.is_empty())).count();
        let partial = self.rows.iter().filter(|&&i| !self.read[i] && self.partial[i].is_some_and(|p| p.partial())).count();
        u(18.) + gpui::px(1.) + line(14.) + line(12.) * share(named) + (line(11.) + u(2.)) * share(partial)
    }

    fn row_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (i, at) = self.row_menu?;
        let read = self.read.get(i).copied().unwrap_or(false);
        let bookmarked = self.bookmarks.contains(&self.url_of(i));
        let older = self.visible.len().saturating_sub(i + 1);
        let item = |id: &'static str, label: String| {
            div().id(id).px(u(12.)).py(u(7.)).rounded(u(6.)).text_size(u(13.)).cursor_pointer().hover(|s| s.bg(rgb(crate::HOVER))).child(label)
        };
        let menu = div()
            .id("chapter-actions")
            .occlude()
            .w(u(230.))
            .p(u(5.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(crate::theme::INSET))
            .shadow_lg()
            .child(item("mark", if read { "Mark as unread".into() } else { "Mark as read".into() }).on_click(cx.listener(move |this, _, _, cx| {
                let url = this.url_of(i);
                this.edit(cx, |s| s.mark(&[url], !read));
            })))
            .when(older > 0, |d| {
                d.child(item("mark-older", format!("Mark the {older} before it as read")).on_click(cx.listener(move |this, _, _, cx| {
                    let urls: Vec<String> = (i + 1..this.visible.len()).map(|j| this.url_of(j)).collect();
                    this.edit(cx, |s| s.mark(&urls, true));
                })))
            })
            .child(item("bookmark", if bookmarked { "Remove bookmark".into() } else { "Bookmark".into() }).on_click(cx.listener(move |this, _, _, cx| {
                let url = this.url_of(i);
                this.edit(cx, |s| s.toggle_bookmark(&url));
            })))
            .map(|d| {
                let url = self.url_of(i);
                if crate::downloads::get(cx).read(cx).states.contains_key(&url) {
                    d.child(item("cancel-download", "Cancel download".into()).on_click(cx.listener(move |this, _, _, cx| {
                        let url = this.url_of(i);
                        crate::downloads::get(cx).update(cx, |d, cx| d.cancel(&url, cx));
                        this.row_menu = None;
                    })))
                } else if self.is_downloaded(i) {
                    d.child(item("delete-download", "Delete download".into()).on_click(cx.listener(move |this, _, _, cx| {
                        let job = this.job(i);
                        crate::downloads::delete(&job.source, &job.title, &job.chapter);
                        this.row_menu = None;
                        this.refresh_downloaded(cx);
                    })))
                } else if self.source.installed {
                    d.child(item("download", "Download".into()).on_click(cx.listener(move |this, _, _, cx| this.download(vec![i], cx))))
                } else {
                    d
                }
            })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.row_menu = None;
                cx.notify();
            }));
        Some(gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(u(8.)).child(menu)).with_priority(2).into_any_element())
    }

    fn read(&mut self, index: usize, page: usize, cx: &mut Context<Self>) {
        let page = if page > 0 {
            page
        } else {
            let url = self.visible.get(index).and_then(|c| c["url"].as_str()).unwrap_or_default();
            self.store.read(cx).get(&self.source.id, self.url()).map_or(0, |s| s.resume_page(url))
        };
        cx.emit(MangaEvent::Read { chapters: self.visible.clone(), index, page });
    }

    fn url(&self) -> &str {
        self.manga["url"].as_str().unwrap_or_default()
    }

    fn text(&self, key: &str) -> Option<SharedString> {
        self.manga[key].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string().into())
    }

    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.items.get(ix).copied() {
            Some(Item::Hero) => self.hero(cx),
            Some(Item::Bar) => self.bar(cx),
            Some(Item::Header) => div()
                .w_full()
                .px(u(PAD))
                .pt(u(14.))
                .child(
                    mono(div())
                        .w_full()
                        .text_size(u(11.))
                        .text_color(rgb(FAINT))
                        .flex()
                        .py_2()
                        .px(u(4.))
                        .gap_3()
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .child(div().flex_1().child("CHAPTER"))
                        .child(div().w(u(DATE_W)).child("DATE"))
                        .child(div().w(u(24.))),
                )
                .into_any_element(),
            Some(Item::Row(r)) => {
                let i = self.rows[r];
                let ch = &self.visible[i];
                let name: SharedString = ch["name"].as_str().unwrap_or("Chapter").to_string().into();
                let date = ch["dateUpload"].as_i64().filter(|ms| *ms > 0).map(ymd).unwrap_or_default();
                let group = ch["scanlator"].as_str().unwrap_or("").to_string();
                let read = self.read.get(i).copied().unwrap_or(false);
                let partial = self.partial.get(i).copied().flatten().filter(|p| !read && p.partial());
                let bookmarked = ch["url"].as_str().is_some_and(|u| self.bookmarks.contains(u));
                let open = self.row_menu.is_some_and(|(m, _)| m == i);
                div()
                    .w_full()
                    .px(u(PAD))
                    .child(
                        div()
                            .id(("chapter", i))
                            .group("chapter-row")
                            .when(open, |d| d.bg(rgb(crate::theme::INSET)))
                            .w_full()
                            .flex()
                            .items_center()
                            .py(u(9.))
                            .px(u(4.))
                            .border_b_1()
                            .border_color(rgb(RULE))
                            .hover(|s| s.bg(rgb(crate::theme::ROW)))
                            .cursor_pointer()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(u(6.))
                                            .when(bookmarked, |d| d.child(gpui::svg().path("icons/bookmark.svg").flex_none().size(u(12.)).text_color(rgb(crate::ACCENT))))
                                            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(rgb(if read { FAINT } else { crate::TEXT })).child(name)),
                                    )
                                    .when(!group.is_empty(), |d| d.child(div().truncate().text_size(u(12.)).text_color(rgb(FAINT)).child(group)))
                                    .when_some(partial, |d, p| {
                                        let pct = ((p.fraction() * 100.).round() as usize).clamp(1, 99);
                                        d.child(
                                            mono(div())
                                                .mt(u(2.))
                                                .text_size(u(11.))
                                                .text_color(rgb(FAINT))
                                                .flex()
                                                .items_center()
                                                .gap(u(4.))
                                                .child(format!("Page {} of {} ·", p.page + 1, p.pages))
                                                .child(div().text_color(rgb(crate::theme::PART)).child(format!("{pct}%"))),
                                        )
                                    }),
                            )
                            .children(self.download_badge(i, cx))
                            .child(mono(div()).flex_none().w(u(DATE_W)).text_color(rgb(if read { FAINT } else { MUTED })).child(date))
                            .child(
                                div()
                                    .id(("more", i))
                                    .flex_none()
                                    .w(u(24.))
                                    .h(u(24.))
                                    .rounded(u(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(rgb(MUTED))
                                    .invisible()
                                    .when(open, |d| d.visible())
                                    .group_hover("chapter-row", |s| s.visible())
                                    .hover(|s| s.bg(rgb(crate::HOVER)).text_color(rgb(crate::TEXT)))
                                    .child("⋯")
                                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.row_menu = if this.row_menu.is_some_and(|(m, _)| m == i) { None } else { Some((i, ev.position())) };
                                        cx.notify();
                                    })),
                            )
                            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.row_menu = Some((i, ev.position));
                                cx.notify();
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| this.read(i, 0, cx))),
                    )
                    .into_any_element()
            }
            Some(Item::Empty) => div()
                .px(u(PAD))
                .py_6()
                .text_color(rgb(MUTED))
                .child(if self.status.is_empty() { "No chapters match." } else { "" })
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    fn bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let note = if self.visible.len() == self.chapters.len() {
            format!("{}", self.chapters.len())
        } else {
            format!("{} of {}", self.visible.len(), self.chapters.len())
        };
        let picker = (self.groups.len() > 1).then(|| self.scanlator_menu(&self.groups.clone(), cx));
        let download = (self.source.installed && !self.local && !self.visible.is_empty()).then(|| self.download_menu(cx));
        let oldest_first = self.store.read(cx).prefs().chapters_oldest_first;
        let sort = div()
            .id("sort-chapters")
            .h(u(40.))
            .px(u(16.))
            .rounded(u(20.))
            .border_1()
            .border_color(rgb(LINE))
            .flex()
            .items_center()
            .text_size(u(13.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(crate::theme::ROW)))
            .child(if oldest_first { "Oldest first" } else { "Newest first" })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.chapters_oldest_first = !oldest_first));
                this.list.remeasure();
            }));
        div()
            .w_full()
            .px(u(PAD))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(div().w_full().flex().items_end().gap_4().child(div().flex_1().min_w_0().child(heading("Chapters", note))).child(div().flex().items_end().gap(u(8.)).children(download).child(sort)))
                    .child(div().w_full().flex().items_center().gap(u(8.)).child(div().flex_1().min_w_0().child(self.search.clone())).children(picker)),
            )
            .into_any_element()
    }

    fn scanlator_menu(&mut self, groups: &[(String, usize)], cx: &mut Context<Self>) -> AnyElement {
        let shown: Vec<&String> = groups.iter().map(|(g, _)| g).filter(|g| !self.hidden.contains(g)).collect();
        let label = match shown.len() {
            n if self.chosen && n == groups.len() => "All scanlators".to_string(),
            0 => "No scanlators".to_string(),
            1 => shown[0].clone(),
            n => format!("{} + {}", shown[0], n - 1),
        };
        let button = div()
            .id("scanlators")
            .h(u(40.))
            .max_w(u(280.))
            .px(u(16.))
            .rounded(u(20.))
            .border_1()
            .border_color(rgb(LINE))
            .flex()
            .items_center()
            .gap(u(8.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(crate::theme::ROW)))
            .child(div().min_w_0().truncate().text_size(u(13.)).child(label))
            .child(div().flex_none().text_size(u(10.)).text_color(rgb(FAINT)).child("▼"))
            .on_click(cx.listener(|this, _, _, cx| {
                let just_closed = this.menu_closed.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300));
                this.menu = !this.menu && !just_closed;
                cx.notify();
            }));
        let row = |id: SharedString, on: bool, name: String, count: Option<usize>| {
            div()
                .id(id)
                .px(u(14.))
                .py(u(8.))
                .flex()
                .items_center()
                .gap(u(10.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(crate::HOVER)))
                .child(
                    div()
                        .flex_none()
                        .size(u(16.))
                        .rounded(u(4.))
                        .border_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(u(11.))
                        .when(on, |d| d.bg(rgb(crate::ACCENT)).border_color(rgb(crate::ACCENT)).child(crate::check(12., crate::theme::ON_ACCENT)))
                        .when(!on, |d| d.border_color(rgb(LINE))),
                )
                .child(div().flex_1().min_w_0().truncate().text_size(u(13.)).child(name))
                .children(count.map(|n| mono(div()).text_color(rgb(FAINT)).child(n.to_string())))
        };
        let all = self.chosen && groups.len() == shown.len();
        let mut items = vec![row("sc-all".into(), all, "All scanlators".into(), None)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_scanlator(None, cx)))
            .into_any_element()];
        for (i, (g, n)) in groups.iter().enumerate() {
            let name = g.clone();
            items.push(
                row(format!("sc-{i}").into(), !self.hidden.contains(g), g.clone(), Some(*n))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_scanlator(Some(name.clone()), cx)))
                    .into_any_element(),
            );
        }
        let panel = div()
            .id("scanlator-list")
            .track_scroll(&self.scan_scroll)
            .w(u(280.))
            .max_h(u(360.))
            .overflow_y_scroll()
            .py(u(6.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(crate::theme::INSET))
            .shadow_lg()
            .occlude()
            .children(items)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = false;
                this.menu_closed = Some(std::time::Instant::now());
                cx.notify();
            }));
        div().flex_none().relative().child(button).when(self.menu, |d| d.child(below_button(div().child(panel).child(scrollbar(self.scan_scroll.clone())), 0))).into_any_element()
    }

    fn blurred_cover(&mut self, cover: Arc<gpui::RenderImage>, cx: &mut Context<Self>) -> Option<Arc<gpui::RenderImage>> {
        let light = crate::theme::light();
        if self.backdrop_light != light || !self.backdrop.as_ref().is_some_and(|(from, _)| Arc::ptr_eq(from, &cover)) {
            let blurred = crate::images::blurred(&cover, light)?;
            self.backdrop_light = light;
            if let Some((_, old)) = self.backdrop.replace((cover, blurred)) {
                // Deferred so this window frees it too.
                cx.defer(|cx| crate::drop_images(cx, None, vec![old]));
            }
        }
        self.backdrop.as_ref().map(|(_, blurred)| blurred.clone())
    }

    fn open_cover(&mut self, thumb: Arc<gpui::RenderImage>, cx: &mut Context<Self>) {
        let url = self.manga["thumbnailUrl"].as_str().map(str::to_string);
        let custom = self
            .store
            .read(cx)
            .get(&self.source.id, self.url())
            .and_then(|s| s.custom_cover.clone());
        cx.spawn(async move |this, cx| {
            let picture = crate::covers::load_full(cx, url.as_deref(), custom).await;
            let _ = this.update(cx, |this, cx| {
                let large = picture.and_then(|p| p.first().cloned());
                let full = large.is_some();
                this.zoom = Some(Zoom { image: large.unwrap_or(thumb), full, closing: false });
                cx.notify();
            });
        })
        .detach();
    }

    fn close_cover(&mut self, cx: &mut Context<Self>) {
        let Some(zoom) = self.zoom.as_mut().filter(|z| !z.closing) else { return };
        zoom.closing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ZOOM_OUT).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(zoom) = this.zoom.take() {
                    if zoom.full {
                        crate::drop_images(cx, None, vec![zoom.image]);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The large cover, growing out of the small one.
    fn cover_overlay(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let zoom = self.zoom.as_ref()?;
        let view = crate::titlebar::viewport(window);
        let (vw, vh) = (f32::from(view.width), f32::from(view.height));
        let size = zoom.image.size(0);
        let aspect = u32::from(size.width) as f32 / u32::from(size.height).max(1) as f32;
        let h = (vh * 0.86).min(vw * 0.9 / aspect);
        let w = h * aspect;
        let (image, closing, thumb) = (zoom.image.clone(), zoom.closing, self.thumb_at.clone());
        let (name, time) = if closing { ("cover-out", ZOOM_OUT) } else { ("cover-in", ZOOM_IN) };
        let overlay = div()
            .id("cover-zoom")
            .relative()
            .w(view.width)
            .h(view.height)
            .occlude()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.close_cover(cx)))
            .with_animation(name, Animation::new(time), move |d, t| {
                // 0 is the small cover and 1 is fully open.
                let open = if closing { 1. - gpui::ease_in_out(t) } else { gpui::ease_in_out(t) };
                let from = thumb.get();
                let lerp = |a: f32, b: f32, p: f32| a + (b - a) * p;
                let cw = lerp(f32::from(from.size.width), w, open);
                let ch = lerp(f32::from(from.size.height), h, open);
                let x = lerp(f32::from(from.center().x), vw / 2., open) - cw / 2.;
                let y = lerp(f32::from(from.center().y), vh / 2., open) - ch / 2.;
                d.bg(gpui::rgba((open * 225.) as u32)).child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .w(px(cw))
                        .h(px(ch))
                        .child(img(image.clone()).size_full().rounded(px(lerp(4., 10., open))).object_fit(ObjectFit::Cover)),
                )
            });
        Some(gpui::deferred(gpui::anchored().position(point(px(0.), px(0.))).child(overlay)).with_priority(4).into_any_element())
    }

    fn hero(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let url = self.manga["thumbnailUrl"].as_str().map(str::to_string);
        let fetch = self.source.installed.then(|| Fetch::Cover(self.source.clone()));
        let custom = self
            .store
            .read(cx)
            .get(&self.source.id, self.url())
            .and_then(|s| s.custom_cover.clone());
        let cover = self.covers.get_custom(
            &self.cache,
            custom.as_deref(),
            fetch,
            url.as_deref(),
            self.folder.as_ref(),
            |m: &mut MangaView| &mut m.covers,
            cx,
        );
        let (has_saved, in_library, tracked, resume) = {
            let store = self.store.read(cx);
            match store.get(&self.source.id, self.url()) {
                Some(s) => {
                    let resume = s.progress.as_ref().and_then(|p| {
                        Some((self.visible.iter().position(|c| c["url"] == p.chapter_url.as_str())?, p.page, p.chapter_name.clone()))
                    });
                    (true, s.in_library, !s.tracks.is_empty(), resume)
                }
                None => (false, false, false, None),
            }
        };
        let installed = self.source.installed || self.local;
        let status = match self.manga["status"].as_i64() {
            Some(1) => "ongoing",
            Some(2) => "completed",
            Some(3) => "licensed",
            Some(4) => "publishing finished",
            Some(5) => "cancelled",
            Some(6) => "on hiatus",
            _ => "",
        };
        let updating = self.updating;
        let kicker = [self.source.name.as_str(), status, &self.status].iter().filter(|s| !s.is_empty()).map(|s| s.to_uppercase()).collect::<Vec<_>>().join(" · ");
        let people: SharedString = [self.text("author"), self.text("artist")]
            .into_iter()
            .flatten()
            .map(|s| s.to_string())
            .fold(Vec::<String>::new(), |mut v, s| {
                if !v.contains(&s) {
                    v.push(s)
                }
                v
            })
            .join(", ")
            .into();
        let tags: Vec<SharedString> = self
            .text("genre")
            .map(|g| g.split(',').map(|t| t.trim().to_string().into()).filter(|t: &SharedString| !t.is_empty()).collect())
            .unwrap_or_default();
        let shown = if self.tags_open { tags.len() } else { tags.len().min(TAGS_SHOWN) };
        let more = tags.len() - shown;
        let tags_open = self.tags_open;
        let title = self.text("title").unwrap_or_default();
        let has_chapters = !self.visible.is_empty();
        let backdrop = cover.clone().filter(|_| !self.store.read(cx).prefs().hide_cover_hero).and_then(|c| self.blurred_cover(c, cx));

        div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(u(14.))
            .px(u(PAD))
            .pt(u(22.))
            .pb(u(28.))
            // The cover, fading into the panel.
            .children(backdrop.map(|image| {
                let light = crate::theme::light();
                let fade = gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(crate::theme::alpha(crate::PANEL_BG, if light { 0x80 } else { 0xD6 }), 0.),
                    gpui::linear_color_stop(rgb(crate::PANEL_BG), 1.),
                );
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(u(420.))
                    .overflow_hidden()
                    .child(img(image).size_full().object_fit(ObjectFit::Cover).when(crate::theme::floating(), |d| d.rounded_t(u(crate::theme::ROUND))))
                    // A light page shows more of the cover
                    .when(light, |d| d.child(div().absolute().top_0().left_0().w_full().h(u(147.)).bg(crate::theme::alpha(crate::PANEL_BG, 0x80))))
                    .child(div().absolute().bottom_0().left_0().w_full().h(u(if light { 273. } else { 420. })).bg(fade))
            }))
            .when(updating, |d| {
                let bar = div().absolute().top_0().h_full().w(relative(0.3)).bg(rgb(ACCENT)).with_animation(
                    "update-sweep",
                    Animation::new(std::time::Duration::from_millis(1100)).repeat(),
                    |d, t| d.left(relative(t * 1.3 - 0.3)),
                );
                d.child(div().absolute().top_0().left_0().w_full().h(u(2.)).overflow_hidden().child(bar))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(mono(div()).flex_1().min_w_0().truncate().text_size(u(11.)).text_color(rgb(crate::theme::HERO_KICKER)).child(kicker))
                    .when(self.source.installed && !self.local, |d| {
                        let icon = gpui::svg().path("icons/refresh.svg").size(u(15.)).text_color(rgb(MUTED)).group_hover("refresh", |s| s.text_color(rgb(TEXT)));
                        let icon = if updating {
                            icon.with_animation("refresh-spin", Animation::new(std::time::Duration::from_millis(900)).repeat(), |s, t| {
                                s.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::TAU * t)))
                            })
                            .into_any_element()
                        } else {
                            icon.into_any_element()
                        };
                        d.child(
                            div()
                                .id("refresh")
                                .group("refresh")
                                .flex_none()
                                .size(u(30.))
                                .rounded(u(15.))
                                .border_1()
                                .border_color(rgb(LINE))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(!updating, |d| d.cursor_pointer().hover(|s| s.bg(rgb(crate::theme::ROW))))
                                .child(icon)
                                .tooltip(move |_, cx| cx.new(|_| crate::Tip(if updating { "Refreshing…" } else { "Refresh" }.into())).into())
                                .on_click(cx.listener(|this, _, _, cx| this.update(cx))),
                        )
                    })
                    .child(
                        div()
                            .id("close")
                            .flex_none()
                            .size(u(30.))
                            .rounded(u(15.))
                            .border_1()
                            .border_color(rgb(LINE))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgb(MUTED))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(crate::theme::ROW)).text_color(rgb(TEXT)))
                            .child("✕")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MangaEvent::Back))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(u(16.))
                    .child(
                        div()
                            .id("cover")
                            .relative()
                            .flex_none()
                            .w(u(120.))
                            .h(u(180.))
                            .rounded(u(4.))
                            .overflow_hidden()
                            .bg(rgb(crate::theme::INSET))
                            .when_some(cover, |d, image| {
                                let (big, at) = (image.clone(), self.thumb_at.clone());
                                d.cursor_pointer()
                                    .child(canvas(move |bounds, _, _| at.set(bounds), |_, _, _, _| {}).absolute().size_full())
                                    .on_click(cx.listener(move |this, _, _, cx| this.open_cover(big.clone(), cx)))
                                    .child(img(image).size_full().object_fit(ObjectFit::Cover))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(u(8.))
                            .child(
                                div()
                                    .font_family(crate::fonts::display())
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .text_size(u(28.))
                                    .line_height(relative(1.))
                                    .line_clamp(4)
                                    .text_ellipsis()
                                    .child(title.to_uppercase()),
                            )
                            .when(!people.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(crate::theme::HERO_NOTE)).child(people)))
                            .when(!tags.is_empty(), |d| {
                                let toggle = (more > 0 || tags_open).then(|| {
                                    let label = if tags_open { "Show less".to_string() } else { format!("+{more} more") };
                                    div()
                                        .id("tags-toggle")
                                        .px(u(9.))
                                        .py(u(2.))
                                        .rounded(u(11.))
                                        .border_1()
                                        .border_color(rgb(LINE))
                                        .text_size(u(12.))
                                        .text_color(rgb(MUTED))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(HOVER)))
                                        .child(label)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.tags_open = !this.tags_open;
                                            cx.notify();
                                        }))
                                });
                                d.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(u(6.))
                                        .mt_1()
                                        .children(tags.into_iter().take(shown).map(|t| {
                                            div().px(u(9.)).py(u(2.)).rounded(u(11.)).border_1().border_color(rgb(LINE)).text_size(u(12.)).text_color(rgb(BODY)).child(t)
                                        }))
                                        .children(toggle),
                                )
                            }),
                    ),
            )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(u(8.))
                            .when(!installed, |d| d.child(pill("migrate", "Migrate to another source", true).on_click(cx.listener(|_, _, _, cx| cx.emit(MangaEvent::Migrate)))))
                            .when(installed, |d| d.map(|d| match resume {
                                Some((index, page, name)) => d.child(
                                    pill("continue", format!("Continue · {name}"), true).on_click(cx.listener(move |this, _, _, cx| this.read(index, page, cx))),
                                ),
                                None if has_chapters => d.child(pill("first", "Start reading", true).on_click(cx.listener(|this, _, _, cx| {
                                    let last = this.visible.len() - 1;
                                    this.read(last, 0, cx)
                                }))),
                                None => d,
                            }))
                            .when(installed && has_chapters, |d| d.child(pill("newest", "Latest chapter", false).on_click(cx.listener(|this, _, _, cx| this.read(0, 0, cx)))))
                            .child(
                                pill("library", if in_library { "In library" } else { "+ Add to library" }, false)
                                    .when(in_library, |d| d.gap_2().child(crate::check(16., TEXT)).flex_row_reverse())
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_library(cx))),
                            )
                            .when(in_library, |d| d.child(self.categories_button(cx)))
                            .when(in_library, |d| {
                                d.child(
                                    pill("tracking", if tracked { "Tracked" } else { "Tracking" }, false)
                                        .when(tracked, |d| d.gap_2().child(crate::check(16., TEXT)).flex_row_reverse())
                                        .on_click(cx.listener(|this, _, _, cx| this.open_tracking(cx))),
                                )
                            })
                            .when(installed && has_saved, |d| d.child(pill("migrate", "Migrate", false).on_click(cx.listener(|_, _, _, cx| cx.emit(MangaEvent::Migrate)))))
                            .when(self.failed && !self.source.base_url.is_empty(), |d| {
                                d.child(pill("open-site", "Open the site", false).on_click(cx.listener(|this, _, _, cx| this.open_site(cx))))
                            })
                            .when(self.source.installed && !self.local, |d| {
                                d.child(pill("browser", "Open in browser", false).on_click(cx.listener(|this, _, _, cx| this.open_in_browser(cx))))
                            }),
            )
            .child(self.tracker_links(cx))
            .when(!self.desc_blocks.is_empty(), |d| {
                // Judged by length, since the real height isn't known until it's drawn
                let long = self.manga["description"].as_str().is_some_and(|t| t.chars().count() > DESC_FOLD_CHARS || t.lines().count() > 4);
                let (open, moves, full) = (self.desc_open, self.desc_moves, self.desc_full.get());
                let text = div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .text_size(u(14.))
                    .line_height(relative(1.55))
                    .text_color(rgb(BODY))
                    .child(crate::rich::render_blocks(&self.desc_blocks))
                    .child(measure(self.desc_full.clone()));
                if !long {
                    return d.child(text);
                }
                let fold = DESC_FOLD_H.min(if full > 0. { full } else { DESC_FOLD_H });
                let fade = || {
                    div().absolute().bottom_0().left_0().right_0().h(u(48.)).bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(crate::theme::alpha(crate::PANEL_BG, 0), 0.),
                        gpui::linear_color_stop(rgb(crate::PANEL_BG), 1.),
                    ))
                };
                let ease = || Animation::new(std::time::Duration::from_millis(260)).with_easing(gpui::ease_out_quint());
                // Moves only once the full height is known, which it is by the first click
                let moving = moves > 0 && full > fold;
                let (from, to) = if open { (fold, full) } else { (full, fold) };
                let body = div().relative().w_full().overflow_hidden().child(text);
                let body = match (moving, open) {
                    (true, _) => body
                        .child(fade().with_animation(("desc-fade", moves), ease(), move |d, t| d.opacity(if open { 1. - t } else { t })))
                        .with_animation(("desc-fold", moves), ease(), move |d, t| d.h(u(from + (to - from) * t)))
                        .into_any_element(),
                    (false, true) => body.into_any_element(),
                    (false, false) => body.h(u(fold)).child(fade()).into_any_element(),
                };
                let arrow = gpui::svg().path("icons/chevron.svg").flex_none().size(u(14.)).text_color(rgb(FAINT));
                let arrow = if moving {
                    arrow
                        .with_animation(("desc-arrow", moves), ease(), move |s, t| {
                            let turn = if open { t } else { 1. - t };
                            s.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI * turn)))
                        })
                        .into_any_element()
                } else if open {
                    arrow.with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI))).into_any_element()
                } else {
                    arrow.into_any_element()
                };
                let toggle = div()
                    .id("desc-more")
                    .pt(u(4.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .cursor_pointer()
                    .text_color(rgb(MUTED))
                    .hover(|s| s.text_color(rgb(TEXT)))
                    .child(div().text_size(u(12.)).child(if open { "Show less" } else { "Show more" }))
                    .child(arrow)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.desc_open = !this.desc_open;
                        this.desc_moves += 1;
                        cx.notify();
                    }));
                d.child(div().flex().flex_col().items_center().child(div().w_full().child(body)).child(toggle))
            })
            .into_any_element()
    }
}

/// Hangs a menu under a 40px header button, lined up with its right edge and kept inside the window
fn below_button(menu: impl IntoElement, priority: usize) -> impl IntoElement {
    let menu = gpui::anchored().anchor(gpui::Anchor::TopRight).snap_to_window_with_margin(u(8.)).child(menu);
    div().absolute().top(u(46.)).right_0().child(gpui::deferred(menu).with_priority(priority))
}

const FILL: std::time::Duration = std::time::Duration::from_millis(550);

/// One icon's colour on its way up or back down
#[derive(Clone, Copy)]
struct Fill {
    over: bool,
    /// Counts hover changes, so each one starts its own animation
    moves: usize,
    from: f32,
    since: std::time::Instant,
}

impl Fill {
    fn target(self) -> f32 {
        if self.over { 1. } else { 0. }
    }

    /// Where the fill is, so turning back midway carries on from there
    fn now(self) -> f32 {
        let t = (self.since.elapsed().as_secs_f32() / FILL.as_secs_f32()).min(1.);
        self.from + (self.target() - self.from) * gpui::ease_in_out(t)
    }
}

/// The colour logo seeping in from all four edges, `fill` of the way to the middle, with a faint wet edge ahead
fn ink(logo: &'static str, fill: f32) -> impl IntoElement {
    const SIZE: f32 = 28.;
    let frame = |depth: f32, strength: f32| {
        let side = SIZE - 2. * depth;
        [(0., 0., SIZE, depth), (0., SIZE - depth, SIZE, depth), (0., depth, depth, side), (SIZE - depth, depth, depth, side)].map(|(x, y, w, h)| {
            // Each strip is a window onto the whole logo, so the strips line up
            div().absolute().left(u(x)).top(u(y)).w(u(w)).h(u(h.max(0.))).overflow_hidden().opacity(strength).child(img(logo).absolute().left(u(-x)).top(u(-y)).size(u(SIZE)).rounded(u(8.)))
        })
    };
    let depth = fill * SIZE / 2.;
    let wet = (depth + 3. * (fill * 4.).min(1.)).min(SIZE / 2.);
    div().size_full().relative().when(fill > 0., |d| d.children(frame(wet, 0.35)).children(frame(depth, 1.)))
}

fn measure(into: std::rc::Rc<std::cell::Cell<f32>>) -> impl IntoElement {
    canvas(move |bounds, _, _| into.set(f32::from(bounds.size.height) / crate::zoom()), |_, _, _, _| {}).absolute().size_full()
}

fn mono(d: gpui::Div) -> gpui::Div {
    d.font_family(crate::fonts::mono()).text_size(u(12.))
}

impl Render for MangaView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.zoom_seen != crate::zoom() {
            self.zoom_seen = crate::zoom();
            self.list.remeasure();
        }
        if self.built != Some(self.data_gen) {
            let mut visible = if self.chosen {
                visible_chapters(&self.chapters, &self.hidden)
            } else {
                let saved = self.store.read(cx).get(&self.source.id, self.url());
                let reading = saved.and_then(|s| s.progress.as_ref()).map(|p| p.chapter_url.as_str());
                let none = Default::default();
                let list = default_visible(&self.chapters, reading, saved.map_or(&none, |s| &s.marks));
                // The menu ticks the groups that made the list
                let shown: std::collections::HashSet<&str> = list.iter().map(crate::store::scanlator).collect();
                self.hidden = self.groups.iter().map(|(g, _)| g).filter(|g| !shown.contains(g.as_str())).cloned().collect();
                list
            };
            if self.local {
                visible.retain(|c| self.downloaded.contains(&crate::downloads::chapter_name(c)));
            }
            self.visible = Arc::new(visible);
            let saved = self.store.read(cx).get(&self.source.id, self.url());
            self.read = saved.map_or_else(|| vec![false; self.visible.len()], |s| s.read_flags(&self.visible));
            self.partial = saved.map_or_else(
                || vec![None; self.visible.len()],
                |s| self.visible.iter().map(|c| s.chapter_progress.get(c["url"].as_str().unwrap_or_default()).copied()).collect(),
            );
            self.bookmarks = saved.map(|s| s.bookmarks.clone()).unwrap_or_default();
            self.rows = (0..self.visible.len())
                .filter(|&i| self.query.is_empty() || self.visible[i]["name"].as_str().unwrap_or("").to_lowercase().contains(&self.query))
                .collect();
            if self.store.read(cx).prefs().chapters_oldest_first {
                self.rows.reverse();
            }
            self.built = Some(self.data_gen);
        }
        let mut items = vec![Item::Hero, Item::Bar, Item::Header];
        if self.rows.is_empty() {
            items.push(Item::Empty);
        }
        items.extend((0..self.rows.len()).map(Item::Row));
        // The scrollbar goes by this for rows not drawn yet
        let tall = self.row_height();
        let old = self.list.item_count();
        if old == 0 {
            self.list.reset_with_uniform_height(items.len(), tall);
        } else if items.len() != old {
            // Only the rows changed, so keep the scroll position.
            self.list.splice(3..old, items.len() - 3);
            self.list.clone().with_uniform_item_height(tall);
        } else if (tall - self.tall).abs() > gpui::px(1.) {
            crate::scrollbar::guess_rows(&self.list, 3, tall);
        }
        self.tall = tall;
        self.list.remeasure_items(0..3.min(items.len()));
        self.items = items;
        let this = cx.entity();
        let menu = self.row_menu(cx);
        let big_cover = self.cover_overlay(window, cx);
        div()
            .relative()
            .size_full()
            .pb(u(24.))
            .child(list(self.list.clone(), move |ix, _, cx| this.update(cx, |this, cx| this.item(ix, cx))).size_full())
            .child(scrollbar((self.list.clone(), tall)))
            .children(menu)
            .children(self.tracking.clone())
            .children(big_cover)
    }
}

/// Epoch milliseconds to YYYY-MM-DD (UTC) without a date library.
pub fn ymd(ms: i64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn formats_dates() {
        assert_eq!(super::ymd(0), "1970-01-01");
        assert_eq!(super::ymd(951_782_400_000), "2000-02-29");
        assert_eq!(super::ymd(1_763_337_600_000), "2025-11-17");
    }
}
