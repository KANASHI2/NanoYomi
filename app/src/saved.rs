//! Everything downloaded, as covers: only series with chapters on disk, and only those chapters inside.

use crate::migrate::chapter_number;
use crate::covers::{CARD_H, CARD_W, Covers, Fetch, Folder, cover, earliest_chapter, grid, local_key};
use crate::images::ImageCache;
use crate::registry::Registry;
use crate::store::Store;
use crate::{FAINT, MUTED, Source, heading, u};
use crate::scrollbar::line;
use crate::theme::rgb;
use gpui::{
    UniformListScrollHandle,
    AnyElement, Context, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, div, uniform_list,
};
use serde_json::{Value, json};
use std::ops::Range;

const PAD: f32 = 40.;
const GAP: f32 = 24.;

struct Row {
    source: Source,
    manga: Value,
    chapters: Vec<Value>,
    folder: Folder,
    /// The library record this folder was matched to, which may have a different URL than the sidecar.
    library: Option<(String, String)>,
}

pub struct Saved {
    /// Held here so the position survives the reader covering this screen
    grid: UniformListScrollHandle,
    place: crate::place::Place,
    flow: crate::flow::Flow,
    store: Entity<Store>,
    registry: Entity<Registry>,
    cache: Entity<ImageCache>,
    covers: Covers,
    rows: Vec<Row>,
    /// Indexes into `rows` that aren't hidden as NSFW.
    shown: Vec<usize>,
    scanned: bool,
    disk_seen: u64,
    cols: usize,
    card_w: f32,
    _subs: Vec<Subscription>,
}

/// Opens a series from its downloads: only these chapters, no network.
pub struct OpenSaved {
    pub source: Source,
    pub manga: Value,
    pub chapters: Vec<Value>,
}

impl EventEmitter<OpenSaved> for Saved {}

impl Saved {
    pub fn new(store: Entity<Store>, registry: Entity<Registry>, cache: Entity<ImageCache>, cx: &mut Context<Self>) -> Self {
        let downloads = crate::downloads::get(cx);
        let subs = vec![cx.observe(&downloads, |this, _, cx| {
            // Page progress notifies too, and changes nothing here
            if this.disk_seen != crate::downloads::disk_gen() {
                this.rescan(cx);
            }
        }), cx.observe(&store, |_, _, cx| cx.notify())];
        let mut this = Saved { grid: UniformListScrollHandle::new(), place: Default::default(), flow: Default::default(), store, registry, cache, covers: Covers::default(), rows: vec![], shown: vec![], scanned: false, disk_seen: 0, cols: 1, card_w: CARD_W, _subs: subs };
        this.rescan(cx);
        this
    }

    /// Looks at the disk again, off the main thread.
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        self.disk_seen = crate::downloads::disk_gen();
        cx.spawn(async move |this, cx| {
            let found = cx.background_executor().spawn(async { crate::downloads::scan().into_iter().map(|f| (local_key(&f.dir), f)).collect::<Vec<_>>() }).await;
            let _ = this.update(cx, |this, cx| {
                this.rows = found.into_iter().map(|(key, f)| this.resolve(f, key, cx)).collect();
                this.scanned = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// Pairs a folder on disk with its source and series details: from the files' own record, else the library's, else just the folder names.
    fn resolve(&self, found: crate::downloads::Found, local_key: String, cx: &Context<Self>) -> Row {
        let registry = self.registry.read(cx);
        let store = self.store.read(cx);
        let title = found.title.as_str();
        let name = |t: &str| crate::downloads::valid_name(t, 240);
        let from_library = store.all_series().iter().find(|s| found.source_dir.starts_with(&format!("{} (", name(&s.source_name))) && name(s.title()) == name(title));
        let source = registry.by_folder(&found.source_dir).unwrap_or_else(|| match from_library {
            Some(s) => registry.source_or_saved(&s.source, &s.source_name),
            None => {
                let label = found.source_dir.rsplit_once(" (").map_or(found.source_dir.as_str(), |(n, _)| n);
                registry.source_or_saved(label, label)
            }
        });
        let manga = match (&found.saved["manga"], from_library) {
            (m, _) if m.is_object() => m.clone(),
            (_, Some(s)) => s.manga.clone(),
            _ => json!({ "title": title, "url": format!("local:{}/{}", found.source_dir, title) }),
        };
        let listed = from_library.map(|s| (*s.chapters).clone()).unwrap_or_default();
        let known = found.saved["chapters"].as_array().cloned().unwrap_or_default().into_iter().chain(listed.iter().cloned());
        let mut have = std::collections::HashSet::new();
        let mut chapters: Vec<Value> = known
            .filter(|c| {
                let n = crate::downloads::chapter_name(c);
                found.names.contains(&n) && have.insert(n)
            })
            .collect();
        let mut rest: Vec<&String> = found.names.iter().filter(|n| !have.contains(*n)).collect();
        rest.sort();
        chapters.extend(rest.into_iter().map(|n| json!({ "name": n, "url": format!("local:{}/{}/{}", found.source_dir, title, n), "scanlator": "" })));
        newest_first(&mut chapters, &listed);
        let library = from_library.map(|s| (s.source.clone(), s.url().to_string()));
        let folder = Folder { chapter: earliest_chapter(&chapters), dir: found.dir, key: local_key };
        Row { source, manga, chapters, folder, library }
    }

    fn card(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[i];
        let how = row.source.installed.then(|| Fetch::Cover(row.source.clone()));
        let url = row.manga["thumbnailUrl"].as_str().filter(|u| !u.is_empty()).map(str::to_string);
        let title = row.manga["title"].as_str().unwrap_or_default().to_string();
        let count = row.chapters.len();
        let custom = library_series(self.store.read(cx), row).and_then(|s| s.custom_cover.clone());
        let field: fn(&mut Saved) -> &mut Covers = |s| &mut s.covers;
        let image = self.covers.get_custom(
            &self.cache,
            custom.as_deref(),
            how,
            url.as_deref(),
            Some(&row.folder),
            field,
            cx,
        );
        let w = self.card_w;
        div()
            .id(("saved", i))
            .on_mouse_down(gpui::MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                let row = &this.rows[i];
                let manga = library_series(this.store.read(cx), row)
                    .map_or_else(|| row.manga.clone(), |s| s.manga.clone());
                crate::menu::show(row.source.clone(), manga, Some(row.chapters.clone()), ev.position, cx);
            }))
            .w(u(w))
            .flex()
            .flex_col()
            .gap(u(4.))
            .cursor_pointer()
            .child(div().mb(u(4.)).child(cover(image, &title, w, w * CARD_H / CARD_W, 0)))
            .child(div().text_size(u(13.5)).font_weight(FontWeight::SEMIBOLD).truncate().child(title))
            .child(div().font_family(crate::fonts::mono()).text_size(u(12.)).text_color(rgb(FAINT)).truncate().child(format!("{count} {}", if count == 1 { "chapter" } else { "chapters" })))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(k) = this.shown.iter().position(|&s| s == i) {
                    this.place.opened(k);
                }
                let row = &this.rows[i];
                cx.emit(OpenSaved { source: row.source.clone(), manga: row.manga.clone(), chapters: row.chapters.clone() });
            }))
            .into_any_element()
    }
}

impl Render for Saved {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (cols, card_w) = grid(crate::content_width(window), PAD, GAP, CARD_W);
        let store = self.store.read(cx);
        self.shown = (0..self.rows.len()).filter(|&i| {
            let row = &self.rows[i];
            let saved = library_series(store, row);
            !(store.hides(crate::store::Area::Downloaded, &row.source.id) || saved.is_some_and(|s| store.hides_series(crate::store::Area::Downloaded, s)))
        }).collect();
        self.cols = cols;
        let count = self.shown.len();
        // A reflow needs this before rows are drawn
        let tall = crate::place::row(card_w, u(12.) + line(13.5) + line(12.));
        self.place.keep(&self.grid, cols, tall, count, window);
        self.card_w = self.flow.begin(cols, card_w, GAP, tall);
        let leaving = self.flow.before().into_iter().filter(|&k| k < count).collect::<Vec<_>>();
        let leaving = leaving.into_iter().map(|k| (k, self.card(self.shown[k], cx))).collect();
        let leaving = self.flow.leaving(leaving);
        let chapters: usize = self.shown.iter().map(|&i| self.rows[i].chapters.len()).sum();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().px(u(PAD)).pt(u(28.)).pb(u(12.)).child(heading("Downloaded", format!("{count} series · {chapters} chapters"))))
            .children((count == 0 && self.scanned).then(|| div().px(u(PAD)).pt(u(20.)).text_color(rgb(MUTED)).child("Nothing downloaded yet. Right-click a chapter on a series' page to download it.")))
            .child(
                div().relative().flex_1().min_h_0().mr(-crate::flow::spill()).child(uniform_list(
                    "saved",
                    count.div_ceil(cols),
                    cx.processor(move |this, range: Range<usize>, _window, cx| {
                        range
                            .map(|row| {
                                let cards: Vec<AnyElement> = (row * cols..((row + 1) * cols).min(this.shown.len())).map(|k| { let card = this.card(this.shown[k], cx); this.flow.card(k, card_w, card).into_any_element() }).collect();
                                div().h(tall).flex().gap(u(GAP)).px(u(PAD)).py(u(GAP / 2.)).children(cards)
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.grid)
                .size_full())
                .children(leaving),
            )
            .child(crate::scrollbar(self.grid.clone()))
    }
}

/// Finds the library record for a downloaded folder, even when its sidecar has another or no URL.
fn library_series<'a>(store: &'a Store, row: &Row) -> Option<&'a crate::store::Series> {
    row.library
        .as_ref()
        .and_then(|(source, url)| store.get(source, url))
        .or_else(|| store.get(&row.source.id, row.manga["url"].as_str().unwrap_or_default()))
        .or_else(|| {
            let title = row.manga["title"].as_str().unwrap_or_default();
            store.all_series().iter().find(|s| s.source == row.source.id && s.title() == title)
        })
}

fn newest_first(chapters: &mut [Value], listed: &[Value]) {
    let place = |c: &Value| listed.iter().position(|l| l["url"] == c["url"]);
    if listed.len() > chapters.len() && chapters.iter().all(|c| place(c).is_some()) {
        chapters.sort_by_cached_key(place);
    } else {
        chapters.sort_by(|a, b| chapter_number(b).partial_cmp(&chapter_number(a)).unwrap_or(std::cmp::Ordering::Equal));
    }
}

#[test]
fn downloads_list_newest_first_whatever_order_they_arrived_in() {
    let ch = |n: u32| json!({ "url": format!("/c{n}"), "name": format!("Chapter {n}") });
    let urls = |list: &[Value]| list.iter().map(|c| c["url"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let mut got = vec![ch(41), ch(45), ch(42), ch(50)];
    let copy = got.clone();
    newest_first(&mut got, &copy);
    assert_eq!(urls(&got), ["/c50", "/c45", "/c42", "/c41"]);
    let mut got = vec![ch(9), ch(1)];
    newest_first(&mut got, &[ch(1), ch(10), ch(9)]);
    assert_eq!(urls(&got), ["/c1", "/c9"]);
}
