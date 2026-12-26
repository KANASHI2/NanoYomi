//! Migration, as in Mihon: move or copy a saved series to another source, keeping your place.

use crate::catalog::{chip, small_button};
use crate::covers::{CARD_H, CARD_W, Covers, Fetch, cover};
use crate::ext_settings::{Close, ExtSettings};
use crate::extensions::{site_of, split_sites};
use crate::filters::{self, Filtered, Path};
use crate::images::ImageCache;
use crate::input::{InputEvent, TextInput};
use crate::registry::{Registry, SourceInfo};
use crate::store::{Progress, Series, Store, ago, default_visible, now_ms, scanlator_counts};
use crate::theme::{BAD, PANEL_BG};
use crate::{FAINT, HOVER, LINE, MUTED, RULE, Source, TEXT, heading, u};
use crate::theme::rgb;
use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder, };
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const PER_SOURCE: usize = 8;
const CARD: f32 = 0.7; // result covers at 70% of a library card
/// The comparison sits beside results at least this wide
const ROOMY: f32 = 800.;
const SIDE: f32 = 340.;

pub enum MigrateEvent {
    Cancel,
    Done { source: Source, manga: Value },
}

enum Found {
    Searching,
    Results(Vec<Value>),
    Failed(String),
}

struct Target {
    source: Source,
    found: Found,
    /// Counts searches, so a late answer is ignored
    asked: u64,
    /// Its results' scroll, and the arrow slide on it
    shelf: ScrollHandle,
    slide: Option<Task<()>>,
    /// The filters in use, and their starting values
    filters: Vec<Value>,
    defaults: Vec<Value>,
}

impl Target {
    fn new(source: Source) -> Self {
        Target { source, found: Found::Searching, asked: 0, shelf: ScrollHandle::new(), slide: None, filters: vec![], defaults: vec![] }
    }
}

/// The open filters drawer, used once you search again
struct Draft {
    source: Source,
    note: &'static str,
    filters: Vec<Value>,
    inputs: HashMap<Path, Entity<TextInput>>,
    scroll: ScrollHandle,
}

const ONLY_HERE: &str = "For this search only. Browse isn't affected.";

/// A source's id and a series' address there
type Key = (String, String);

enum Preview {
    Loading,
    Ready(Arc<Match>),
    Failed(String),
}

/// What a source has of a series
struct Side {
    /// Releases of one chapter by several groups count once
    count: usize,
    latest: String,
    date: i64,
    groups: Vec<String>,
}

impl Side {
    fn of(counted: &[Value], all: &[Value]) -> Self {
        let number = |c: &Value| chapter_number(c).unwrap_or(-1.);
        // The first of equals, since the newest comes first
        let latest = counted.iter().rev().max_by(|a, b| number(a).total_cmp(&number(b)));
        Side {
            count: counted.len(),
            latest: latest.map(label).unwrap_or_default(),
            date: latest.and_then(|c| c["dateUpload"].as_i64()).unwrap_or(0),
            groups: scanlator_counts(all).into_iter().map(|(g, _)| g).collect(),
        }
    }
}

/// A picked series, and what would carry over to it
struct Match {
    source: Source,
    manga: Value,
    chapters: Vec<Value>,
    side: Side,
    carried: Carried,
}

struct Carried {
    progress: Option<Progress>,
    read: Vec<String>,
    bookmarks: Vec<String>,
    /// The read chapters in words, like "Chapters up to 29"
    note: Option<String>,
}

impl Carried {
    fn new(from: &Series, chapters: &[Value], count: usize) -> Self {
        let (read, bookmarks) = carry(from, chapters);
        let urls: HashSet<&str> = read.iter().map(String::as_str).collect();
        let is_read = |c: &&Value| c["url"].as_str().is_some_and(|u| urls.contains(u));
        let top = chapters.iter().filter(is_read).max_by(|a, b| chapter_number(a).unwrap_or(-1.).total_cmp(&chapter_number(b).unwrap_or(-1.)));
        let note = top.map(|c| if urls.len() == chapters.len() && count > 1 { format!("All {count} chapters") } else { format!("Chapters up to {}", label(c).trim_start_matches("Chapter ")) });
        Carried { progress: from.progress.as_ref().and_then(|p| map_progress(p, &from.chapters, chapters)), read, bookmarks, note }
    }
}

/// Whether your progress carries over, and why
fn verdict(from: &Series, carried: &Carried, with_chapters: bool) -> (bool, &'static str, String) {
    const KEPT: &str = "Your progress carries over";
    const LOST: &str = "Your progress won't carry over";
    if from.progress.is_none() && !from.marks.values().any(|read| *read) {
        return (true, "Nothing read yet", "There's no progress to carry over.".into());
    }
    if !with_chapters {
        return (false, LOST, "Chapters isn't included below.".into());
    }
    match (&from.progress, &carried.progress, &carried.note) {
        (Some(p), None, note) => {
            let marked = note.as_ref().map(|n| format!(" {n} would be marked read.")).unwrap_or_default();
            (false, LOST, format!("There's no {} here.{marked}", reading(p, &from.chapters)))
        }
        (None, _, None) => (false, LOST, "None of the chapters you've read are here.".into()),
        (_, _, note) => (true, KEPT, note.as_ref().map(|n| format!("{n} stay read.")).unwrap_or_default()),
    }
}

pub struct Migrate {
    scroll: gpui::ScrollHandle,
    registry: Entity<Registry>,
    store: Entity<Store>,
    cache: Entity<ImageCache>,
    from: Series,
    /// The source being left, and how many of the series' chapters are downloaded from it
    old: Source,
    downloaded: usize,
    /// What the old source has
    side: Side,
    side_scroll: ScrollHandle,
    targets: Vec<Target>,
    picked: Option<(usize, usize)>,
    query: Entity<TextInput>,
    covers: Covers,
    previews: HashMap<Key, Preview>,
    draft: Option<Draft>,
    /// The open settings drawer, and its source
    settings: Option<(Entity<ExtSettings>, SourceInfo, Subscription)>,
    /// Moves once its chapters load, true keeps the old one
    pending: Option<(Key, bool)>,
    status: SharedString,
    busy: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<MigrateEvent> for Migrate {}

impl Migrate {
    pub fn new(mut from: Series, registry: &Entity<Registry>, store: Entity<Store>, cache: Entity<ImageCache>, cx: &mut Context<Self>) -> Self {
        let title = from.title().to_string();
        let query = cx.new(|cx| {
            let mut t = TextInput::new("Search for…", cx);
            t.text = title;
            t
        });
        let targets = others(registry, &store, &from.source, cx).into_iter().map(Target::new).collect();
        let old = registry.read(cx).source_or_saved(&from.source, &from.source_name);
        let downloaded = crate::downloads::downloaded(&old, from.title()).len();
        from.migrate_read_marks();
        let side = Side::of(&from.counted(), &from.chapters);
        let subs = vec![
            cx.subscribe(&query, |this, _, _: &InputEvent, cx| this.search(cx)),
            cx.observe(&store, |_, _, cx| cx.notify()),
        ];
        let mut this = Migrate { scroll: Default::default(), registry: registry.clone(), store, cache, from, old, downloaded, side, side_scroll: ScrollHandle::new(), targets, picked: None, query, covers: Covers::default(), previews: HashMap::new(), draft: None, settings: None, pending: None, status: "".into(), busy: false, _subs: subs };
        this.search(cx);
        this
    }

    fn page(&mut self, t: usize, dir: i32, cx: &mut Context<Self>) {
        if let Some(slide) = crate::library::page_shelf(self.targets[t].shelf.clone(), dir, cx) {
            self.targets[t].slide = Some(slide);
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        for t in 0..self.targets.len() {
            self.search_one(t, cx);
        }
    }

    fn search_one(&mut self, t: usize, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.picked.is_some_and(|(at, _)| at == t) {
            self.picked = None;
        }
        let query = self.query.read(cx).text.trim().to_string();
        let target = &mut self.targets[t];
        target.found = Found::Searching;
        target.asked += 1;
        target.shelf = ScrollHandle::new();
        target.slide = None;
        let (source, asked) = (target.source.clone(), target.asked);
        let mut params = json!({ "page": 1, "query": query });
        if !target.filters.is_empty() {
            params["filters"] = json!(target.filters);
        }
        self.previews.retain(|(id, _), _| *id != source.id);
        cx.spawn(async move |this, cx| {
            let result = source.call(cx, "search", params).await;
            let _ = this.update(cx, |this, cx| {
                let Some(target) = this.targets.iter_mut().find(|t| t.source.id == source.id && t.asked == asked) else { return };
                target.found = match result {
                    Ok(v) => Found::Results(v["mangas"].as_array().into_iter().flatten().take(PER_SOURCE).cloned().collect()),
                    Err(e) => Found::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_filters(&mut self, t: usize, cx: &mut Context<Self>) {
        let Some(t) = self.settle(t, cx) else { return };
        let target = &self.targets[t];
        let (source, filters) = (target.source.clone(), target.filters.clone());
        let known = !filters.is_empty();
        let inputs = filters::text_inputs(&filters, cx);
        self.draft = Some(Draft { source: source.clone(), note: if known { ONLY_HERE } else { "Loading…" }, filters, inputs, scroll: ScrollHandle::new() });
        cx.notify();
        if known {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = source.call(cx, "filters", json!({})).await;
            let _ = this.update(cx, |this, cx| {
                let Some(draft) = this.draft.as_mut().filter(|d| d.source.id == source.id) else { return };
                match result {
                    Ok(Value::Array(list)) if !list.is_empty() => {
                        draft.note = ONLY_HERE;
                        draft.inputs = filters::text_inputs(&list, cx);
                        draft.filters = list.clone();
                        if let Some(target) = this.targets.iter_mut().find(|t| t.source.id == source.id) {
                            target.defaults = list;
                        }
                    }
                    Ok(_) => draft.note = "This source has no filters.",
                    Err(e) => {
                        eprintln!("filters for {}: {e}", source.name);
                        draft.note = "Couldn't load its filters.";
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Closes any drawer, which can move the source's row
    fn settle(&mut self, t: usize, cx: &mut Context<Self>) -> Option<usize> {
        let id = self.targets[t].source.id.clone();
        self.draft = None;
        self.close_settings(cx);
        cx.notify();
        self.targets.iter().position(|t| t.source.id == id)
    }

    fn open_settings(&mut self, t: usize, cx: &mut Context<Self>) {
        let Some(t) = self.settle(t, cx) else { return };
        let r = self.registry.read(cx);
        let Some(info) = r.sources.iter().find(|s| s.id == self.targets[t].source.id).cloned() else { return };
        let site = site_of(&info.name);
        let names: Vec<_> = r.sources.iter().filter(|s| s.pkg == info.pkg).map(|s| (s.lang.clone(), s.name.clone())).collect();
        let site = (!split_sites(&names).is_empty()).then_some(site.as_str());
        let Some(view) = ExtSettings::open(&self.registry, &self.store, &info.pkg, site, Some(&info.id), cx) else { return };
        view.update(cx, |v, _| v.note = format!("The same settings as in Extensions. {} is searched again if you change any.", info.name).into());
        let sub = cx.subscribe(&view, |this, _, _: &Close, cx| this.close_settings(cx));
        self.settings = Some((view, info, sub));
    }

    /// Searches again if a setting changed
    fn close_settings(&mut self, cx: &mut Context<Self>) {
        let Some((view, info, _)) = self.settings.take() else { return };
        cx.notify();
        if !view.read(cx).changed {
            return;
        }
        // Picking a language there can add or remove a source here
        let picked = self.picked.map(|(t, r)| (self.targets[t].source.id.clone(), r));
        let mut old = std::mem::take(&mut self.targets);
        self.targets = others(&self.registry, &self.store, &self.from.source, cx)
            .into_iter()
            .map(|s| match old.iter().position(|t| t.source.id == s.id) {
                Some(i) => old.swap_remove(i),
                None => Target::new(s),
            })
            .collect();
        self.picked = picked.and_then(|(id, r)| Some((self.targets.iter().position(|t| t.source.id == id)?, r)));
        let changed: HashSet<String> = self.registry.read(cx).sources.iter().filter(|s| s.pkg == info.pkg).map(|s| s.id.clone()).collect();
        for t in 0..self.targets.len() {
            if changed.contains(&self.targets[t].source.id) {
                self.search_one(t, cx);
            }
        }
    }

    fn picked(&self) -> Option<(Key, &Source, &Value)> {
        let (t, r) = self.picked?;
        let Target { source, found: Found::Results(results), .. } = &self.targets[t] else { return None };
        let manga = results.get(r)?;
        Some(((source.id.clone(), manga["url"].as_str().unwrap_or_default().to_string()), source, manga))
    }

    fn pick(&mut self, t: usize, r: usize, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.picked = Some((t, r));
        self.status = "".into();
        let known = self.picked().is_some_and(|(key, ..)| matches!(self.previews.get(&key), Some(Preview::Loading | Preview::Ready(_))));
        if !known {
            self.load(cx);
        }
        cx.notify();
    }

    /// Fetches the picked series' chapters to compare
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some((key, source, manga)) = self.picked() else { return };
        let (source, manga) = (source.clone(), manga.clone());
        self.previews.insert(key.clone(), Preview::Loading);
        cx.spawn(async move |this, cx| {
            let result = source.call(cx, "update", json!({ "manga": manga, "chapters": [] })).await;
            let _ = this.update(cx, |this, cx| {
                let pending = this.pending.take_if(|(k, _)| *k == key).map(|(_, keep_old)| keep_old);
                let preview = match result {
                    Ok(v) => {
                        // The host keeps the search result's URL and title when the details leave them out.
                        let chapters = v["chapters"].as_array().cloned().unwrap_or_default();
                        let side = Side::of(&default_visible(&chapters, None, &Default::default()), &chapters);
                        let carried = Carried::new(&this.from, &chapters, side.count);
                        let found = Arc::new(Match { source, manga: v["manga"].clone(), chapters, side, carried });
                        if let Some(keep_old) = pending {
                            this.finish(&found, keep_old, cx);
                        }
                        Preview::Ready(found)
                    }
                    Err(e) => {
                        if pending.is_some() {
                            this.busy = false;
                            this.status = format!("Couldn't load it: {e}").into();
                        }
                        Preview::Failed(e)
                    }
                };
                // Searching again drops the ones still loading
                if let Some(p) = this.previews.get_mut(&key) {
                    *p = preview;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves to the picked series, once its chapters are here
    fn migrate(&mut self, keep_old: bool, cx: &mut Context<Self>) {
        let Some((key, source, _)) = self.picked() else { return };
        let name = source.name.clone();
        self.busy = true;
        let loading = match self.previews.get(&key) {
            Some(Preview::Ready(found)) => {
                let found = found.clone();
                return self.finish(&found, keep_old, cx);
            }
            preview => matches!(preview, Some(Preview::Loading)),
        };
        self.status = format!("Fetching chapters from {name}…").into();
        self.pending = Some((key, keep_old));
        if !loading {
            self.load(cx);
        }
        cx.notify();
    }

    /// Saves the match, and drops the old record unless `keep_old` is set.
    fn finish(&mut self, found: &Match, keep_old: bool, cx: &mut Context<Self>) {
        let Match { source, manga, chapters, carried, .. } = found;
        let prefs = self.store.read(cx).prefs();
        let (with_chapters, with_categories) = (!prefs.migrate_skip_chapters, !prefs.migrate_skip_categories);
        // A copy keeps the old series, so it keeps its downloads too
        let delete = !keep_old && prefs.migrate_delete_downloads && self.downloaded > 0;
        let from = &self.from;
        let key = format!("{}:{}", source.id, manga["url"].as_str().unwrap_or_default());
        let cover = match transfer_cover(from.custom_cover.as_deref(), keep_old, &key, crate::covers::has_custom, crate::covers::copy_custom) {
            Ok(cover) => cover,
            Err(e) => {
                self.busy = false;
                self.status = format!("Couldn't copy the cover: {e}").into();
                return cx.notify();
            }
        };
        self.store.update(cx, |store, cx| {
            store.update(&source.id, &source.name, manga, cx, |s| {
                s.manga = manga.clone();
                s.chapters = Arc::new(chapters.clone());
                s.in_library = from.in_library || s.in_library;
                s.added_at = from.added_at;
                if let Some(name) = cover {
                    s.custom_cover = Some(name);
                }
                if with_chapters {
                    s.migrate_read_marks();
                    if let Some(p) = &carried.progress {
                        s.set_progress(p.clone());
                    }
                    s.mark(&carried.read, true);
                    s.bookmarks.extend(carried.bookmarks.iter().cloned());
                }
                if with_categories {
                    s.categories = from.categories.clone();
                }
                s.reader_zoom = from.reader_zoom.or(s.reader_zoom);
                s.auto_download = from.auto_download.or(s.auto_download);
                for track in &from.tracks {
                    s.tracks.retain(|t| t.tracker != track.tracker);
                    s.tracks.push(track.clone());
                }
            });
            if !keep_old {
                // A record with no library entry and no progress gets dropped.
                store.update(&from.source, &from.source_name, &from.manga, cx, |s| {
                    s.in_library = false;
                    s.custom_cover = None;
                    // Reading history stays on the old series when it wasn't carried over
                    if with_chapters {
                        s.clear_progress();
                    }
                });
            }
        });
        if delete {
            for chapter in from.chapters.iter() {
                crate::downloads::delete(&self.old, from.title(), chapter);
            }
            crate::downloads::get(cx).update(cx, |_, cx| cx.notify());
        }
        cx.emit(MigrateEvent::Done { source: source.clone(), manga: manga.clone() });
    }

    /// The picked series' icon, title and note
    fn summary(&self, with_chapters: bool) -> (Option<bool>, SharedString, SharedString) {
        match self.picked().and_then(|(key, ..)| self.previews.get(&key)) {
            None => (None, "Pick a match to compare".into(), "Its chapters show up here before anything moves.".into()),
            Some(Preview::Loading) => (None, "Checking its chapters…".into(), "".into()),
            Some(Preview::Failed(e)) => (Some(false), "Couldn't load its chapters".into(), e.clone().into()),
            Some(Preview::Ready(found)) => {
                let (good, title, why) = verdict(&self.from, &found.carried, with_chapters);
                (Some(good), title.into(), why.into())
            }
        }
    }

    fn ready(&self) -> Option<Arc<Match>> {
        match self.previews.get(&self.picked()?.0)? {
            Preview::Ready(found) => Some(found.clone()),
            _ => None,
        }
    }

    fn failed(&self) -> bool {
        self.picked().is_some_and(|(key, ..)| matches!(self.previews.get(&key), Some(Preview::Failed(_))))
    }

    fn retry(&self, id: &'static str, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.failed().then(|| small_button(id, "Try again", false).on_click(cx.listener(|this, _, _, cx| {
            this.load(cx);
            cx.notify();
        })))
    }

    /// The old series beside the picked one
    fn compare(&mut self, with_chapters: bool, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // Covers get the height the rest of the page leaves
        let spare = f32::from(crate::titlebar::viewport(window).height) / crate::zoom() - 665.;
        let w = (spare * CARD_W / CARD_H).clamp(104., 147.);
        let h = w * CARD_H / CARD_W;
        let picked = self.picked().map(|(_, source, manga)| (source.clone(), manga.clone()));
        let (old, old_manga) = (self.old.clone(), self.from.manga.clone());
        let old_custom = self.from.custom_cover.clone().filter(|n| crate::covers::has_custom(n));
        let new_custom = old_custom.clone().or_else(|| {
            let (source, manga) = picked.as_ref()?;
            let url = manga["url"].as_str().unwrap_or_default();
            self.store.read(cx).get(&source.id, url)?.custom_cover.clone()
        });
        let mut art = |source: &Source, manga: &Value, custom: Option<&str>, name: String, color: u32| {
            let how = source.installed.then(|| Fetch::Cover(source.clone()));
            let image = self.covers.get_custom(&self.cache, custom, how, manga["thumbnailUrl"].as_str(), None, |m: &mut Migrate| &mut m.covers, cx);
            half().child(cover(image, manga["title"].as_str().unwrap_or("Untitled"), w, h, 0)).child(caption(name, color))
        };
        let before = art(&old, &old_manga, old_custom.as_deref(), format!("{} · NOW", self.from.source_name.to_uppercase()), MUTED);
        let after = match &picked {
            Some((source, manga)) => art(source, manga, new_custom.as_deref(), source.name.to_uppercase(), TEXT),
            None => half().child(div().w(u(w)).h(u(h)).rounded(u(4.)).border_1().border_dashed().border_color(rgb(LINE))).child(caption("NOT PICKED".into(), FAINT)),
        };
        let (good, title, why) = self.summary(with_chapters);
        let found = self.ready();
        let then = found.as_ref().map(|f| &f.side);
        let now = now_ms();
        let when = |s: &Side| if s.date > 0 { ago(s.date, now) } else { String::new() };
        let groups = |s: &Side| {
            let more = s.groups.len().saturating_sub(2);
            s.groups.iter().take(2).cloned().chain((more > 0).then(|| format!("+{more} more"))).collect::<Vec<_>>()
        };
        let mut facts = vec![
            fact("Chapters", vec![self.side.count.to_string()], then.map(|s| vec![s.count.to_string(), difference(self.side.count, s.count)]).unwrap_or_default(), then.is_some_and(|s| s.count < self.side.count)),
            fact("Latest", vec![self.side.latest.clone(), when(&self.side)], then.map(|s| vec![s.latest.clone(), when(s)]).unwrap_or_default(), false),
            fact("Scanlators", groups(&self.side), then.map(groups).unwrap_or_default(), false),
        ];
        if let Some(p) = &self.from.progress {
            let at = reading(p, &self.from.chapters);
            let page = p.page + 1;
            let (lines, bad) = match &found {
                None => (vec![], false),
                Some(_) if !with_chapters => (vec!["Not included".into()], true),
                Some(f) => match &f.carried.progress {
                    Some(p) => (vec![reading(p, &f.chapters), format!("page {page}")], false),
                    None => (vec![format!("No {at}")], true),
                },
            };
            let of = if p.pages > 0 { format!("page {page} of {}", p.pages) } else { String::new() };
            facts.push(fact("Progress", vec![at, of], lines, bad));
        }
        div()
            .id("compare")
            .track_scroll(&self.side_scroll)
            // The list scrolls under it once it has no more to show
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, window, cx| {
                let down = f32::from(ev.delta.pixel_delta(window.line_height()).y) < 0.;
                let (at, max) = (-this.side_scroll.offset().y, this.side_scroll.max_offset().y);
                let more = if down { at < max } else { at > gpui::px(0.) };
                if more {
                    cx.stop_propagation();
                }
            }))
            .absolute()
            .top(u(16.))
            .right(u(40.))
            .bottom(u(16.))
            .w(u(SIDE))
            .overflow_y_scroll()
            .p(u(16.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(RULE))
            .bg(rgb(PANEL_BG))
            .child(div().flex().gap(u(12.)).child(before).child(after))
            .child(
                div().pt(u(12.)).pb(u(14.)).flex().gap(u(10.)).children(good.map(|g| div().pt(u(3.)).child(mark(g)))).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(4.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .when(!why.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(MUTED)).child(why)))
                        .children(self.retry("compare-again", cx).map(|b| div().pt(u(6.)).flex().child(b))),
                ),
            )
            .children(facts)
            .into_any_element()
    }

    /// The comparison in one line, for a narrow window
    fn strip(&self, with_chapters: bool, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.picked()?;
        let (good, title, why) = self.summary(with_chapters);
        let line = self.ready().map_or(why, |f| {
            let mut parts = vec![format!("{} chapter{}", f.side.count, if f.side.count == 1 { "" } else { "s" }), difference(self.side.count, f.side.count), f.side.latest.clone()];
            parts.extend((f.side.date > 0).then(|| ago(f.side.date, now_ms())));
            parts.extend(f.side.groups.first().map(|g| if f.side.groups.len() > 1 { format!("{g} and {} more", f.side.groups.len() - 1) } else { g.clone() }));
            parts.retain(|p| !p.is_empty());
            parts.join(" · ").into()
        });
        Some(
            div()
                .px(u(40.))
                .py(u(12.))
                .border_t_1()
                .border_color(rgb(RULE))
                .bg(rgb(PANEL_BG))
                .flex()
                .items_center()
                .gap(u(10.))
                .children(good.map(mark))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
                        .when(!line.is_empty(), |d| d.child(div().truncate().text_size(u(13.)).text_color(rgb(MUTED)).child(line))),
                )
                .children(self.retry("strip-again", cx)),
        )
    }
}

/// Every source you can browse but the one being left
fn others(registry: &Entity<Registry>, store: &Entity<Store>, from: &str, cx: &gpui::App) -> Vec<Source> {
    let r = registry.read(cx);
    r.browsable(store.read(cx)).iter().filter(|s| s.id != from).filter_map(|s| r.source(&s.id)).collect()
}

impl Filtered for Migrate {
    fn set_filter(&mut self, p: Path, value: usize, cx: &mut Context<Self>) {
        if let Some(f) = self.draft.as_mut().and_then(|d| filters::get_mut(&mut d.filters, p)) {
            f["state"] = filters::next_state(f, value);
            cx.notify();
        }
    }

    fn apply_filters(&mut self, cx: &mut Context<Self>) {
        let Some(mut draft) = self.draft.take() else { return };
        cx.notify();
        let Some(t) = self.targets.iter().position(|t| t.source.id == draft.source.id) else { return };
        filters::sync_texts(&mut draft.filters, &draft.inputs, cx);
        let target = &mut self.targets[t];
        // Some filters fill in late, so load untouched ones again
        target.filters = if filters::changed(&draft.filters, &target.defaults) > 0 { draft.filters } else { vec![] };
        self.search_one(t, cx);
    }

    fn reset_filters(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.draft else { return };
        if let Some(target) = self.targets.iter().find(|t| t.source.id == draft.source.id) {
            draft.filters = target.defaults.clone();
            draft.inputs = filters::text_inputs(&draft.filters, cx);
        }
        cx.notify();
    }

    fn close_filters(&mut self, cx: &mut Context<Self>) {
        self.draft = None;
        cx.notify();
    }
}

/// Filters or Settings beside a source's name
fn quiet(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .h(u(26.))
        .px(u(10.))
        .rounded(u(13.))
        .flex()
        .items_center()
        .text_size(u(12.5))
        .cursor_pointer()
        .text_color(rgb(if on { TEXT } else { MUTED }))
        .when(on, |d| d.bg(rgb(HOVER)).font_weight(FontWeight::SEMIBOLD))
        .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
        .child(label.into())
}

fn half() -> gpui::Div {
    div().flex_1().min_w_0().flex().flex_col().gap(u(7.))
}

fn caption(name: String, color: u32) -> impl IntoElement {
    div().truncate().font_family(crate::fonts::mono()).text_size(u(11.)).text_color(rgb(color)).child(name)
}

fn mark(good: bool) -> AnyElement {
    if good {
        return crate::check(16., TEXT).into_any_element();
    }
    gpui::svg().path("icons/warning.svg").flex_none().size(u(16.)).text_color(rgb(BAD)).into_any_element()
}

fn difference(now: usize, then: usize) -> String {
    match then.cmp(&now) {
        std::cmp::Ordering::Less => format!("{} fewer", now - then),
        std::cmp::Ordering::Equal => String::new(),
        std::cmp::Ordering::Greater => format!("{} more", then - now),
    }
}

/// One compared thing, with each side under its cover
fn fact(name: &'static str, now: Vec<String>, then: Vec<String>, bad: bool) -> impl IntoElement + use<> {
    let column = |lines: Vec<String>, first: u32, rest: u32| {
        div().flex_1().min_w_0().children(lines.into_iter().filter(|l| !l.is_empty()).enumerate().map(move |(i, line)| {
            div().truncate().text_size(u(if i == 0 { 13. } else { 12. })).text_color(rgb(if i == 0 { first } else { rest })).child(line)
        }))
    };
    let (first, rest) = if bad { (BAD, BAD) } else { (TEXT, FAINT) };
    div()
        .pt(u(9.))
        .pb(u(10.))
        .border_t_1()
        .border_color(rgb(RULE))
        .flex()
        .flex_col()
        .gap(u(3.))
        .child(div().text_size(u(12.)).text_color(rgb(FAINT)).child(name))
        .child(div().flex().gap(u(12.)).child(column(now, MUTED, FAINT)).child(column(then, first, rest)))
}

/// "Chapter 30", or its name when it has no number
fn label(c: &Value) -> String {
    match chapter_number(c) {
        Some(n) => format!("Chapter {}", (n * 1000.).round() / 1000.),
        None => c["name"].as_str().unwrap_or("Chapter").to_string(),
    }
}

/// The chapter you're on, as `label` puts it
fn reading(p: &Progress, chapters: &[Value]) -> String {
    match chapters.iter().find(|c| c["url"] == p.chapter_url.as_str()) {
        Some(c) => label(c),
        None => label(&json!({ "name": p.chapter_name })),
    }
}

/// Moves the old filename to the target, or makes a separate copy for Copy.
fn transfer_cover(
    name: Option<&str>,
    keep_old: bool,
    key: &str,
    exists: impl Fn(&str) -> bool,
    copy: impl FnOnce(&str, &str) -> Result<String, String>,
) -> Result<Option<String>, String> {
    match name {
        Some(name) if exists(name) => {
            if keep_old {
                copy(name, key).map(Some)
            } else {
                Ok(Some(name.to_string()))
            }
        }
        _ => Ok(None),
    }
}

/// The source's chapter number, or one read from the name when it's unset (as Mihon does).
pub fn chapter_number(c: &Value) -> Option<f64> {
    c["chapterNumber"].as_f64().filter(|n| *n >= 0.).or_else(|| c["name"].as_str().and_then(name_number))
}

/// Reads the number after "ch", "chapter", "ep" or "episode", or else the first number in the name.
pub fn name_number(name: &str) -> Option<f64> {
    let lower = name.to_lowercase();
    let number_at = |s: &str| -> Option<f64> {
        let s = s.trim_start_matches(|c: char| c == '.' || c == ':' || c == '#' || c.is_whitespace());
        let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
        s[..end].trim_end_matches('.').parse().ok()
    };
    ["chapter", "episode", "ch", "ep"]
        .iter()
        .find_map(|k| lower.find(k).and_then(|i| number_at(&lower[i + k.len()..])))
        .or_else(|| lower.find(|c: char| c.is_ascii_digit()).and_then(|i| number_at(&lower[i..])))
}

/// The new chapters to mark read and to bookmark, matched by chapter number as Mihon does
fn carry(from: &Series, chapters: &[Value]) -> (Vec<String>, Vec<String>) {
    let url = |c: &Value| c["url"].as_str().unwrap_or_default().to_string();
    let read_to = from.chapters.iter().filter(|c| from.marks.get(&url(c)) == Some(&true)).filter_map(chapter_number).reduce(f64::max);
    let bookmarked: Vec<f64> = from.chapters.iter().filter(|c| from.bookmarks.contains(&url(c))).filter_map(chapter_number).collect();
    let pick = |keep: &dyn Fn(f64) -> bool| chapters.iter().filter(|c| chapter_number(c).is_some_and(keep)).map(url).collect();
    (pick(&|n| read_to.is_some_and(|to| n <= to)), pick(&|n| bookmarked.contains(&n)))
}

/// Finds the chapter with the same number, or else the same name.
pub fn map_progress(p: &Progress, old: &[Value], new: &[Value]) -> Option<Progress> {
    let old_ch = old.iter().find(|c| c["url"] == p.chapter_url.as_str());
    let number = old_ch.and_then(chapter_number).or_else(|| name_number(&p.chapter_name));
    let name = old_ch.and_then(|c| c["name"].as_str()).unwrap_or(&p.chapter_name).to_lowercase();
    let hit = number
        .and_then(|n| new.iter().find(|c| chapter_number(c).is_some_and(|m| (m - n).abs() < 0.001)))
        .or_else(|| new.iter().find(|c| c["name"].as_str().is_some_and(|s| s.to_lowercase() == name)))?;
    Some(Progress {
        chapter_url: hit["url"].as_str()?.to_string(),
        chapter_name: hit["name"].as_str().unwrap_or("Chapter").to_string(),
        page: p.page,
        pages: p.pages,
        at: p.at,
    })
}

impl Render for Migrate {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (w, h) = (CARD_W * CARD, CARD_H * CARD);
        let picked = self.picked;
        let mut rows = vec![];
        for t in 0..self.targets.len() {
            let target = &self.targets[t];
            let (id, name) = (target.source.id.clone(), target.source.name.clone());
            let set = filters::changed(&target.filters, &target.defaults);
            let filtering = self.draft.as_ref().is_some_and(|d| d.source.id == id);
            let setting = self.settings.as_ref().is_some_and(|(_, s, _)| s.id == id);
            let head = div()
                .h(u(26.))
                .flex()
                .items_center()
                .mr(u(-10.))
                .child(div().flex_1().min_w_0().truncate().font_family(crate::fonts::mono()).text_size(u(12.)).text_color(rgb(MUTED)).child(name.to_uppercase()))
                .when(!self.busy, |d| {
                    d.child(quiet(("filters", t), if set > 0 { format!("Filters · {set}") } else { "Filters".into() }, set > 0 || filtering).on_click(cx.listener(move |this, _, _, cx| if filtering { this.close_filters(cx) } else { this.open_filters(t, cx) })))
                        .child(quiet(("settings", t), "Settings", setting).on_click(cx.listener(move |this, _, _, cx| if setting { this.close_settings(cx) } else { this.open_settings(t, cx) })))
                });
            let body = match &self.targets[t].found {
                Found::Searching => div().text_size(u(13.)).text_color(rgb(FAINT)).child("searching…").into_any_element(),
                Found::Failed(e) => div()
                    .flex()
                    .items_center()
                    .gap(u(12.))
                    .child(div().min_w_0().text_size(u(13.)).text_color(rgb(FAINT)).truncate().child(e.clone()))
                    .child(small_button(("search-again", t), "Try again", false).on_click(cx.listener(move |this, _, _, cx| this.search_one(t, cx))))
                    .into_any_element(),
                Found::Results(list) if list.is_empty() => div().text_size(u(13.)).text_color(rgb(FAINT)).child("nothing found").into_any_element(),
                Found::Results(list) => {
                    let list = list.clone();
                    let source = self.targets[t].source.clone();
                    let cards: Vec<_> = list
                        .iter()
                        .enumerate()
                        .map(|(r, m)| {
                            let title = m["title"].as_str().unwrap_or("Untitled").to_string();
                            let url = m["thumbnailUrl"].as_str().map(str::to_string);
                            let custom = self
                                .store
                                .read(cx)
                                .get(&source.id, m["url"].as_str().unwrap_or_default())
                                .and_then(|s| s.custom_cover.clone());
                            let image = self.covers.get_custom(
                                &self.cache,
                                custom.as_deref(),
                                Some(Fetch::Cover(source.clone())),
                                url.as_deref(),
                                None,
                                |v: &mut Migrate| &mut v.covers,
                                cx,
                            );
                            let on = picked == Some((t, r));
                            div()
                                .id(("pick", t * 1000 + r))
                                .flex_none()
                                .flex()
                                .flex_col()
                                .gap(u(6.))
                                .cursor_pointer()
                                .p(u(4.))
                                .rounded(u(6.))
                                .border_2()
                                .border_color(rgb(if on { TEXT } else { crate::BG }))
                                .on_click(cx.listener(move |this, _, _, cx| this.pick(t, r, cx)))
                                .child(cover(image, &title, w, h, 0))
                                .child(div().w(u(w)).text_size(u(12.5)).line_clamp(2).child(title))
                        })
                        .collect();
                    let group = SharedString::from(format!("m-shelf-{t}"));
                    let arrow = |dir: i32| {
                        let left = dir < 0;
                        let id = SharedString::from(format!("m-arrow-{t}-{dir}"));
                        crate::library::shelf_arrow(id, if left { "‹" } else { "›" }, left, group.clone(), cx.listener(move |this, _, _, cx| {
                            this.page(t, dir, cx);
                            cx.stop_propagation();
                        }))
                        // Centred on the cover, inside the card's padding and border
                        .top(u(6.))
                        .h(u(h))
                    };
                    let (back, on) = (arrow(-1), arrow(1));
                    div()
                        .relative()
                        .flex()
                        .group(group.clone())
                        .child(div().id(("results", t)).flex_1().min_w_0().flex().gap(u(12.)).overflow_x_scroll().restrict_scroll_to_axis().track_scroll(&self.targets[t].shelf).children(cards))
                        .child(back)
                        .child(on)
                        .into_any_element()
                }
            };
            rows.push(
                div()
                    .py(u(14.))
                    .border_b_1()
                    .border_color(rgb(RULE))
                    .flex()
                    .flex_col()
                    .gap(u(10.))
                    .child(head)
                    .child(body),
            );
        }
        let can = picked.is_some() && !self.busy;
        let prefs = self.store.read(cx).prefs();
        let with_chapters = !prefs.migrate_skip_chapters;
        let mut choices = vec![("Chapters", !prefs.migrate_skip_chapters), ("Categories", !prefs.migrate_skip_categories)];
        if self.downloaded > 0 {
            choices.push(("Delete downloads", prefs.migrate_delete_downloads));
        }
        let choices: Vec<_> = choices
            .into_iter()
            .map(|(name, on)| {
                let label = if on { format!("✓ {name}") } else { name.to_string() };
                chip(name, label, on).on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |s, cx| {
                        s.edit_prefs(cx, |p| match name {
                            "Chapters" => p.migrate_skip_chapters = on,
                            "Categories" => p.migrate_skip_categories = on,
                            _ => p.migrate_delete_downloads = !on,
                        })
                    });
                    cx.notify();
                }))
            })
            .collect();
        let roomy = crate::content_width(window) / crate::zoom() - 80. >= ROOMY;
        let compare = (roomy && !self.targets.is_empty()).then(|| self.compare(with_chapters, window, cx));
        let strip = if roomy { None } else { self.strip(with_chapters, cx) };
        let include = div().flex().flex_wrap().items_center().gap(u(8.)).child(div().mr(u(4.)).text_size(u(13.)).text_color(rgb(MUTED)).child("Include")).children(choices);
        // The comparison already says to pick a match
        let hint = if roomy { "" } else { "Pick the matching series. Chapters are matched by number." };
        let status = div().flex_1().min_w_0().text_size(u(13.)).text_color(rgb(MUTED)).when(roomy, |d| d.truncate()).child(if self.status.is_empty() { hint.into() } else { self.status.clone() });
        let buttons = div()
            .flex_none()
            .flex()
            .gap(u(10.))
            .child(small_button("migrate-cancel", "Cancel", false).on_click(cx.listener(|_, _, _, cx| cx.emit(MigrateEvent::Cancel))))
            .child(small_button("migrate-copy", "Copy", false).when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.migrate(true, cx)))).when(!can, |d| d.opacity(0.4)))
            .child(
                small_button("migrate-move", "Migrate", true)
                    .when(can, |d| d.on_click(cx.listener(|this, _, _, cx| this.migrate(false, cx))))
                    .when(!can, |d| d.opacity(0.4))
                    .font_weight(FontWeight::SEMIBOLD),
            );
        let bar_in = if compare.is_some() { u(40. + SIDE + 10.) } else { gpui::px(0.) };
        let drawer = self.draft.as_ref().map(|d| filters::drawer(format!("{} filters", d.source.name), d.note.into(), "Search again", &d.filters, &d.inputs, &d.scroll, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(u(40.))
                    .pt(u(28.))
                    .flex()
                    .items_end()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(heading("Migrate", format!("{} · from {}", self.from.title(), self.from.source_name))))
                    .child(div().w(u(320.)).child(self.query.clone())),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("migrate-list")
                            .track_scroll(&self.scroll)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            // Without this a sideways swipe over a row also moves the page up and down
                            .restrict_scroll_to_axis()
                            .pl(u(40.))
                            .pr(u(if compare.is_some() { 40. + SIDE + 32. } else { 40. }))
                            .pt(u(8.))
                            .when(self.targets.is_empty(), |d| d.child(div().pt(u(24.)).text_color(rgb(MUTED)).child("No other sources installed. Add one in Extensions.")))
                            .children(rows),
                    )
                    .children(compare)
                    // In the gap between the list and the card
                    .child(crate::scrollbar((self.scroll.clone(), bar_in))),
            )
            .children(strip)
            .child(div().px(u(40.)).pt(u(14.)).border_t_1().border_color(rgb(LINE)).map(|d| {
                // One row when it fits
                if roomy { d.pb(u(14.)).flex().items_center().gap(u(16.)).child(include.flex_none()).child(status).child(buttons) } else { d.child(include).child(div().py(u(14.)).flex().items_center().gap(u(10.)).child(status).child(buttons)) }
            }))
            .children(drawer)
            .children(self.settings.as_ref().map(|(view, ..)| view.clone()))
    }
}

#[cfg(test)]
#[test]
fn migrating_carries_or_copies_the_custom_cover() {
    let exists = |n: &str| n == "cover.png";
    let copy = |name: &str, key: &str| Ok(format!("{key}-{name}"));
    let moved = transfer_cover(Some("cover.png"), false, "new", exists, copy).unwrap();
    assert_eq!(moved.as_deref(), Some("cover.png"));
    let copied = transfer_cover(Some("cover.png"), true, "new", exists, copy).unwrap();
    assert_eq!(copied.as_deref(), Some("new-cover.png"));
    assert_eq!(transfer_cover(None, false, "new", exists, copy).unwrap(), None);
    assert_eq!(transfer_cover(Some("missing.png"), true, "new", exists, copy).unwrap(), None);
    let failed = transfer_cover(Some("cover.png"), true, "new", exists, |_, _| Err("bad image".into()));
    assert_eq!(failed.unwrap_err(), "bad image");
}

#[cfg(test)]
#[test]
fn read_chapters_and_bookmarks_carry_over_by_number() {
    let chapter = |url: &str, n: f64| json!({ "url": url, "name": format!("Ch. {n}"), "chapterNumber": n });
    let mut from = Series { source: "1".into(), source_name: "A".into(), manga: json!({}), in_library: true, added_at: 0, chapters: std::sync::Arc::new(vec![chapter("/a/3", 3.), chapter("/a/2", 2.), chapter("/a/1", 1.)]), progress: None, hidden_scanlators: vec![], scanlators_chosen: false, sync: None, sync1: None, marks: Default::default(), bookmarks: Default::default(), categories: vec![], tracks: vec![], independent_chapters: true, history_cleared_at: 0, chapter_progress: Default::default(), reader_zoom: None, auto_download: None, custom_cover: None };
    from.mark(&["/a/2".into()], true);
    from.toggle_bookmark("/a/3");
    let new = [chapter("/b/3", 3.), chapter("/b/2", 2.), chapter("/b/1", 1.)];
    assert_eq!(carry(&from, &new), (vec!["/b/2".to_string(), "/b/1".to_string()], vec!["/b/3".to_string()]), "everything up to the highest read chapter");
}

#[cfg(test)]
#[test]
fn a_match_says_what_happens_to_your_progress() {
    let chapter = |n: i64, group: &str| json!({ "url": format!("/{group}/{n}"), "name": format!("Ch. {n}"), "chapterNumber": n, "scanlator": group, "dateUpload": n * 1000 });
    let list = |top: i64, group: &str| (1..=top).rev().map(|n| chapter(n, group)).collect::<Vec<_>>();
    let mut from = Series::new("1".into(), "A".into(), json!({}));
    from.chapters = Arc::new(list(48, "a"));
    let told = |from: &Series, new: &[Value], with: bool| {
        let (good, _, why) = verdict(from, &Carried::new(from, new, new.len()), with);
        (good, why)
    };
    assert_eq!(told(&from, &list(5, "b"), true), (true, "There's no progress to carry over.".into()));

    from.mark(&(1..30).map(|n| format!("/a/{n}")).collect::<Vec<_>>(), true);
    from.progress = Some(Progress { chapter_url: "/a/30".into(), chapter_name: "Ch. 30".into(), page: 13, pages: 22, at: 1 });
    assert_eq!(told(&from, &list(51, "b"), true), (true, "Chapters up to 29 stay read.".into()));
    assert_eq!(told(&from, &list(22, "b"), true), (false, "There's no Chapter 30 here. All 22 chapters would be marked read.".into()));
    assert_eq!(told(&from, &[], true), (false, "There's no Chapter 30 here.".into()));
    assert!(!told(&from, &list(51, "b"), false).0, "leaving chapters out leaves progress behind");

    from.progress = None;
    assert!(told(&from, &list(51, "b"), true).0);
    assert!(!told(&from, &[], true).0);
}

#[cfg(test)]
#[test]
fn several_releases_of_a_chapter_count_once() {
    let chapter = |n: i64, group: &str| json!({ "url": format!("/{group}/{n}"), "name": format!("Ch. {n}"), "chapterNumber": n, "scanlator": group, "dateUpload": n * 1000 });
    let all: Vec<Value> = [3, 2, 1].into_iter().flat_map(|n| [chapter(n, "a"), chapter(n, "b")]).chain([chapter(4, "b")]).collect();
    let side = Side::of(&default_visible(&all, None, &Default::default()), &all);
    assert_eq!((side.count, side.latest.as_str(), side.date), (4, "Chapter 4", 4000));
    assert_eq!(side.groups, ["b", "a"]);
    assert_eq!((difference(48, 51), difference(48, 22), difference(4, 4)), ("3 more".into(), "26 fewer".into(), String::new()));
}

#[cfg(test)]
#[test]
fn progress_maps_by_number_then_name() {
    let p = Progress { chapter_url: "/a/5".into(), chapter_name: "Ch. 5".into(), page: 3, pages: 20, at: 1 };
    let old = vec![json!({"url":"/a/5","name":"Ch. 5","chapterNumber":5.0})];
    let new = vec![json!({"url":"/b/6","name":"Episode 6","chapterNumber":6.0}), json!({"url":"/b/5","name":"Episode 5","chapterNumber":5.0})];
    let m = map_progress(&p, &old, &new).unwrap();
    assert_eq!((m.chapter_url.as_str(), m.page), ("/b/5", 3));
    let by_name = vec![json!({"url":"/c/x","name":"ch. 5","chapterNumber":-1.0})];
    let old_unnumbered = vec![json!({"url":"/a/5","name":"Ch. 5","chapterNumber":-1.0})];
    assert_eq!(map_progress(&p, &old_unnumbered, &by_name).unwrap().chapter_url, "/c/x");
    assert!(map_progress(&p, &old, &[json!({"url":"/z","name":"Other","chapterNumber":9.0})]).is_none());
    // MangaDex leaves numbers unset, but the name still has them.
    let md = vec![json!({"url":"/a/5","name":"Ch.5 - Things I Memorized","chapterNumber":-1.0})];
    let comix = vec![json!({"url":"/c/5","name":"Chapter 5: Things I Memorized","chapterNumber":5.0})];
    assert_eq!(map_progress(&p, &md, &comix).unwrap().chapter_url, "/c/5");
    assert_eq!(name_number("Episode 12.5"), Some(12.5));
    assert_eq!(name_number("Vol.2 Ch.10"), Some(10.));
}
