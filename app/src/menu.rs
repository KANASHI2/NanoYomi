//! The right-click menu for a series, shared by every list of them.

use crate::browse::OpenManga;
use crate::images::ImageCache;
use crate::library::Resume;
use crate::saved::OpenSaved;
use crate::store::{Series, Store, now_ms};
use crate::{ACCENT, LINE, MUTED, SURFACE, Source, u};
use crate::theme::rgb;
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, EventEmitter, Global, InteractiveElement, IntoElement,
    MouseDownEvent, ParentElement, Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, div, prelude::FluentBuilder, px, };
use serde_json::{Value, json};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone)]
struct Target {
    source: Source,
    manga: Value,
    /// The chapters on disk, when it was opened from Downloaded
    local: Option<Vec<Value>>,
    /// Whether the menu offers Select
    select: bool,
}

/// Starts selecting in the library with this series
pub struct Select(pub String, pub String);

impl Target {
    fn url(&self) -> &str {
        self.manga["url"].as_str().unwrap_or_default()
    }
}

pub struct SeriesMenu {
    store: Entity<Store>,
    cache: Entity<ImageCache>,
    open: Option<(Target, Point<Pixels>)>,
    error: Option<SharedString>,
    menu_categories: bool,
    /// "Delete all chapters" takes a second click
    confirm_delete: bool,
    categories_scroll: ScrollHandle,
    /// Where the Categories row and its list were last drawn
    categories_row: Rc<Cell<Bounds<Pixels>>>,
    categories_list: Rc<Cell<Bounds<Pixels>>>,
    _sub: Subscription,
}

impl EventEmitter<OpenManga> for SeriesMenu {}
impl EventEmitter<OpenSaved> for SeriesMenu {}
impl EventEmitter<Resume> for SeriesMenu {}
impl EventEmitter<Select> for SeriesMenu {}

struct Shared(Entity<SeriesMenu>);
impl Global for Shared {}

pub fn init(store: Entity<Store>, cache: Entity<ImageCache>, cx: &mut App) -> Entity<SeriesMenu> {
    let menu = cx.new(|cx| SeriesMenu {
        _sub: cx.observe(&store, |_, _, cx| cx.notify()),
        store,
        cache,
        open: None,
        error: None,
        menu_categories: false,
        confirm_delete: false,
        categories_scroll: ScrollHandle::new(),
        categories_row: Default::default(),
        categories_list: Default::default(),
    });
    cx.set_global(Shared(menu.clone()));
    menu
}

pub fn show(source: Source, manga: Value, local: Option<Vec<Value>>, at: Point<Pixels>, cx: &mut App) {
    open(Target { source, manga, local, select: false }, at, cx);
}

pub fn show_with_select(source: Source, manga: Value, at: Point<Pixels>, cx: &mut App) {
    open(Target { source, manga, local: None, select: true }, at, cx);
}

fn open(target: Target, at: Point<Pixels>, cx: &mut App) {
    cx.global::<Shared>().0.clone().update(cx, |m, cx| {
        m.open = Some((target, at));
        m.error = None;
        m.menu_categories = false;
        m.confirm_delete = false;
        m.categories_scroll = ScrollHandle::new();
        cx.notify();
    });
}

impl SeriesMenu {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
    }

    /// Changes the series' record, creating it if needed
    fn edit(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Series)) {
        let Some((t, _)) = self.open.clone() else { return };
        self.store.update(cx, |store, cx| store.update(&t.source.id, &t.source.name, &t.manga, cx, f));
        crate::sync::run(self.store.clone(), cx);
        cx.notify();
    }

    /// A series added from a source has no chapters yet, so fetch them
    fn add(&mut self, cx: &mut Context<Self>) {
        let Some((t, _)) = self.open.clone() else { return };
        self.edit(cx, |s| {
            s.in_library = true;
            s.added_at = now_ms();
        });
        self.close(cx);
        let known = self.store.read(cx).get(&t.source.id, t.url()).is_some_and(|s| !s.chapters.is_empty());
        if known || !t.source.installed {
            return;
        }
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            let Ok(v) = t.source.call(cx, "update", json!({ "manga": t.manga, "chapters": [] })).await else { return };
            store.update(cx, |store, cx| {
                if store.get(&t.source.id, t.url()).is_some() {
                    store.update(&t.source.id, &t.source.name, &t.manga, cx, |s| {
                        s.manga = v["manga"].clone();
                        s.chapters = Arc::new(v["chapters"].as_array().cloned().unwrap_or_default());
                    });
                }
            });
        })
        .detach();
    }

    fn resume(&mut self, cx: &mut Context<Self>) {
        let Some((t, _)) = self.open.clone() else { return };
        let saved = self.store.read(cx).get(&t.source.id, t.url());
        let chapters = t.local.clone().unwrap_or_else(|| saved.map(Series::visible).unwrap_or_default());
        let target = match saved {
            Some(s) => s.resume_at(&chapters),
            None => chapters.len().checked_sub(1).map(|i| (i, 0)),
        };
        // With nothing to read next, or no extension to read it with, the series page is the place to go
        let Some((index, page)) = target.filter(|_| t.local.is_some() || t.source.installed) else {
            return self.open_series(cx);
        };
        self.open = None;
        cx.notify();
        cx.emit(Resume { source: t.source, manga: t.manga, chapters: Arc::new(chapters), index, page });
    }

    fn open_series(&mut self, cx: &mut Context<Self>) {
        let Some((t, _)) = self.open.take() else { return };
        cx.notify();
        match t.local {
            Some(chapters) => cx.emit(OpenSaved { source: t.source, manga: t.manga, chapters }),
            None => cx.emit(OpenManga { source: t.source, manga: t.manga }),
        }
    }

    fn delete(&mut self, chapters: &[Value], cx: &mut Context<Self>) {
        let Some((t, _)) = self.open.take() else { return };
        for chapter in chapters {
            crate::downloads::delete(&t.source, t.manga["title"].as_str().unwrap_or_default(), chapter);
        }
        // The Downloaded page looks at the disk again when the downloads change
        crate::downloads::get(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn mark_all(&mut self, urls: &[String], read: bool, cx: &mut Context<Self>) {
        self.edit(cx, |s| s.mark(urls, read));
        self.close(cx);
    }
    fn evict_custom_cover(&mut self, name: &str, cx: &mut Context<Self>) {
        let key = format!("custom:{name}");
        let evicted = self.cache.update(cx, |cache, _| cache.remove(&key));
        if let Some(picture) = evicted {
            crate::drop_images(cx, None, picture.to_vec());
        }
    }

    fn show_error(&mut self, message: String, cx: &mut Context<Self>) {
        eprintln!("cover: {message}");
        self.error = Some(message.into());
        cx.notify();
    }

    fn change_cover(&mut self, cx: &mut Context<Self>) {
        let Some((t, _)) = self.open.clone() else { return };
        self.close(cx);
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose cover".into()),
        });
        let store = self.store.clone();
        cx.spawn(async move |this, cx| {
            let paths = match rx.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |this, cx| this.show_error(format!("Couldn't choose a cover: {e}"), cx));
                    return;
                }
                Err(_) => return,
            };
            let Some(path) = paths.into_iter().next() else { return };
            let key = format!("{}:{}", t.source.id, t.url());
            let saved = cx.background_executor().spawn(async move { crate::covers::save_custom(&path, &key) }).await;
            let name = match saved {
                Ok(name) => name,
                Err(e) => {
                    let _ = this.update(cx, |this, cx| this.show_error(format!("Couldn't set cover: {e}"), cx));
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                let old = store.read(cx).get(&t.source.id, t.url()).and_then(|s| s.custom_cover.clone());
                let new_name = name.clone();
                store.update(cx, |store, cx| {
                    store.update(&t.source.id, &t.source.name, &t.manga, cx, |s| s.custom_cover = Some(new_name));
                });
                if let Some(old) = old.filter(|old| old != &name) {
                    this.evict_custom_cover(&old, cx);
                    store.read(cx).remove_custom_cover_if_unused(&old);
                }
                this.error = None;
                cx.notify();
            });
        })
        .detach();
    }

    fn reset_cover(&mut self, cx: &mut Context<Self>) {
        let Some((t, _)) = self.open.clone() else { return };
        let old = self.store.read(cx).get(&t.source.id, t.url()).and_then(|s| s.custom_cover.clone());
        self.edit(cx, |s| s.custom_cover = None);
        if let Some(old) = old {
            self.evict_custom_cover(&old, cx);
            self.store.read(cx).remove_custom_cover_if_unused(&old);
        }
        self.close(cx);
    }
}

/// Watches the whole window, since the pointer can leave the Categories row and its list for anywhere
fn on_leave(row: Rc<Cell<Bounds<Pixels>>>, list: Rc<Cell<Bounds<Pixels>>>, menu: Entity<SeriesMenu>) -> impl IntoElement {
    gpui::canvas(|_, _, _| {}, move |_, _, window, _| {
        window.on_mouse_event(move |ev: &gpui::MouseMoveEvent, phase, _, cx| {
            // A held button means the list's scrollbar is being dragged
            if phase != gpui::DispatchPhase::Bubble || ev.pressed_button.is_some() {
                return;
            }
            // Widened to cover the gap between the row and the list
            let (mut row, bridge) = (row.get(), px(7. * crate::zoom()));
            row.origin.x -= bridge;
            row.size.width += bridge * 2.;
            if !row.contains(&ev.position) && !list.get().contains(&ev.position) {
                menu.update(cx, |m, cx| {
                    m.menu_categories = false;
                    cx.notify();
                });
            }
        });
    })
    .absolute()
}

fn measure(into: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    gpui::canvas(move |bounds, _, _| into.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
}

impl SeriesMenu {
    /// Says what changed in the library, with Undo
    fn undo_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let store = self.store.read(cx);
        let (message, can_undo) = match (store.group_note(), store.library_undo()) {
            (Some(note), _) => (note.text.clone(), !note.marked.is_empty()),
            (_, []) => return None,
            (_, [one]) => (format!("Removed {} from library.", one.title()), true),
            (_, many) => (format!("Removed {} series from library.", many.len()), true),
        };
        // Stays clear of the update notice and the selection bar
        let bottom = crate::library::bar_room()
            + if crate::update::pending(store).is_some() || crate::ext_banner_visible() { 76. } else { 24. };
        let (undo, dismiss) = (self.store.clone(), self.store.clone());
        Some(
            div()
                .id("library-undo")
                .occlude()
                .absolute()
                .bottom(u(bottom))
                .right(u(24.))
                .h(u(52.))
                .max_w(u(480.))
                .pl(u(22.))
                .pr(u(12.))
                .flex()
                .items_center()
                .gap(u(14.))
                .rounded(u(26.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(SURFACE))
                .shadow_lg()
                .child(div().min_w_0().truncate().text_size(u(13.)).text_color(rgb(crate::BODY)).child(message))
                .when(can_undo, |d| {
                    d.child(crate::catalog::small_button("library-undo-button", "Undo", true).on_click(move |_, _, cx| {
                        undo.update(cx, |s, cx| if s.group_note().is_some() { s.undo_group(cx) } else { s.undo_library_removal(cx) });
                        crate::sync::run(undo.clone(), cx);
                    }))
                })
                .child(
                    div()
                        .id("library-undo-dismiss")
                        .flex_none()
                        .size(u(24.))
                        .rounded(u(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(rgb(crate::HOVER)).text_color(rgb(crate::TEXT)))
                        .child(gpui::svg().path("icons/win-close.svg").size(u(12.)).text_color(rgb(MUTED)))
                        .on_click(move |_, _, cx| {
                            dismiss.update(cx, |s, cx| {
                                s.dismiss_group_note(cx);
                                s.dismiss_library_undo(cx);
                            })
                        }),
                )
                .into_any_element(),
        )
    }
}

impl SeriesMenu {
    fn error_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let message = self.error.clone()?;
        let store = self.store.read(cx);
        let mut bottom = crate::library::bar_room() + if crate::update::pending(store).is_some() { 76. } else { 24. };
        if store.group_note().is_some() || !store.library_undo().is_empty() {
            bottom += 64.; // the undo pill's 52 and a gap
        }
        Some(
            div()
                .id("cover-error")
                .occlude()
                .absolute()
                .bottom(u(bottom))
                .right(u(24.))
                .h(u(48.))
                .max_w(u(480.))
                .pl(u(18.))
                .pr(u(10.))
                .flex()
                .items_center()
                .gap(u(12.))
                .rounded(u(24.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(SURFACE))
                .shadow_lg()
                .child(div().min_w_0().truncate().text_size(u(13.)).text_color(rgb(crate::theme::BAD)).child(message))
                .child(
                    div()
                        .id("cover-error-dismiss")
                        .flex_none()
                        .size(u(24.))
                        .rounded(u(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.bg(rgb(crate::HOVER)).text_color(rgb(crate::TEXT)))
                        .child(gpui::svg().path("icons/win-close.svg").size(u(12.)).text_color(rgb(MUTED)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

impl Render for SeriesMenu {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .children(self.undo_pill(cx))
            .children(self.error_pill(cx))
            .children(self.panel(window, cx))
    }
}

impl SeriesMenu {
    fn panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (t, at) = self.open.clone()?;
        let window_width = window.viewport_size().width;
        let saved = self.store.read(cx).get(&t.source.id, t.url());
        let chapters = t.local.clone().unwrap_or_else(|| saved.map(Series::visible).unwrap_or_default());
        let flags = saved.map(|s| s.read_flags(&chapters)).unwrap_or_else(|| vec![false; chapters.len()]);
        let has_chapters = !chapters.is_empty();
        let started = saved.is_some_and(|s| s.progress.is_some());
        let in_library = saved.is_some_and(|s| s.in_library);
        let has_custom_cover = saved.is_some_and(|s| s.custom_cover.is_some());
        let unread = flags.contains(&false);
        let any_read = flags.contains(&true);
        let mine = saved.map(|s| s.categories.clone()).unwrap_or_default();
        let urls: Rc<Vec<String>> = Rc::new(chapters.iter().filter_map(|c| c["url"].as_str().map(String::from)).collect());
        let (all_read, all_unread) = (urls.clone(), urls);
        let on_disk = t.local.clone().unwrap_or_default();
        let read_on_disk: Vec<Value> = on_disk.iter().zip(&flags).filter(|(_, read)| **read).map(|(c, _)| c.clone()).collect();
        let confirm = self.confirm_delete;
        let item = |id: &'static str, label: &'static str| {
            div().id(id).px(u(12.)).py(u(7.)).rounded(u(6.)).text_size(u(13.)).cursor_pointer().hover(|s| s.bg(rgb(crate::HOVER))).child(label)
        };
        let rule = || div().my(u(4.)).h(px(1.)).bg(rgb(LINE));
        let categories: Vec<AnyElement> = self
            .store
            .read(cx)
            .categories()
            .into_iter()
            .filter(|_| in_library)
            .map(|c| {
                let (id, on) = (c.id, mine.contains(&c.id));
                div()
                    .id(("menu-category", id as usize))
                    .px(u(12.))
                    .py(u(7.))
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .rounded(u(6.))
                    .text_size(u(13.))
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
                            .when(on, |d| d.bg(rgb(ACCENT)).border_color(rgb(ACCENT)).child(crate::check(12., crate::theme::ON_ACCENT)))
                            .when(!on, |d| d.border_color(rgb(LINE))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(c.name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit(cx, |s| match s.categories.iter().position(|o| *o == id) {
                            Some(i) => _ = s.categories.remove(i),
                            None => s.categories.push(id),
                        })
                    }))
                    .into_any_element()
            })
            .collect();
        let panel = || div().occlude().p(u(5.)).rounded(u(10.)).border_1().border_color(rgb(LINE)).bg(rgb(SURFACE)).shadow_lg();
        let any_categories = !categories.is_empty();
        let categories_row = item("menu-categories", "Categories")
            .relative()
            .flex()
            .justify_between()
            .when(self.menu_categories, |d| d.bg(rgb(crate::HOVER)))
            .child(gpui::svg().path("icons/chevron.svg").flex_none().size(u(12.)).text_color(rgb(MUTED)).with_transformation(gpui::Transformation::rotate(gpui::radians(-std::f32::consts::FRAC_PI_2))))
            .child(measure(self.categories_row.clone()))
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if *over && !this.menu_categories {
                    this.menu_categories = true;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.menu_categories = true;
                cx.notify();
            }));
        // Beside the menu, on whichever side has room
        let list = (self.menu_categories && any_categories).then(|| {
            let (row, z) = (self.categories_row.get(), crate::zoom());
            let (width, edge) = (px(210. * z), px(5. * z));
            let right = row.origin.x + row.size.width + edge;
            let x = if right + width + px(8.) > window_width { row.origin.x - edge - width } else { right };
            let list = panel()
                .relative()
                .w(width)
                .child(measure(self.categories_list.clone()))
                .child(div().id("category-list").track_scroll(&self.categories_scroll).max_h(u(280.)).overflow_y_scroll().children(categories))
                .child(crate::scrollbar(self.categories_scroll.clone()));
            gpui::deferred(gpui::anchored().position(gpui::point(x, row.origin.y - edge)).snap_to_window_with_margin(u(8.)).child(list)).with_priority(3)
        });
        let menu = panel()
            .id("series-actions")
            .w(u(230.))
            .when(has_chapters, |d| {
                d.child(item("resume", if started { "Continue reading" } else { "Start reading" }).on_click(cx.listener(|this, _, _, cx| this.resume(cx))))
            })
            .child(item("open", "Open series").on_click(cx.listener(|this, _, _, cx| this.open_series(cx))))
            .child(item("change-cover", "Change cover").on_click(cx.listener(|this, _, _, cx| this.change_cover(cx))))
            .when(has_custom_cover, |d| {
                d.child(item("reset-cover", "Reset cover").on_click(cx.listener(|this, _, _, cx| this.reset_cover(cx))))
            })
            .when(t.select, |d| {
                d.child(item("select", "Select").on_click(cx.listener(|this, _, _, cx| {
                    let Some((t, _)) = this.open.take() else { return };
                    cx.emit(Select(t.source.id.clone(), t.url().to_string()));
                    cx.notify();
                })))
            })
            .when(has_chapters, |d| {
                d.child(rule())
                    .when(unread, |d| d.child(item("mark-read", "Mark all as read").on_click(cx.listener(move |this, _, _, cx| this.mark_all(&all_read, true, cx)))))
                    .when(any_read, |d| d.child(item("mark-unread", "Mark all as unread").on_click(cx.listener(move |this, _, _, cx| this.mark_all(&all_unread, false, cx)))))
            })
            .when(any_categories, |d| d.child(rule()).child(categories_row))
            .when(!on_disk.is_empty(), |d| {
                d.child(rule())
                    .when(!read_on_disk.is_empty(), |d| {
                        d.child(item("delete-read", "Delete read chapters").text_color(rgb(crate::theme::BAD)).on_click(cx.listener(move |this, _, _, cx| this.delete(&read_on_disk, cx))))
                    })
                    .child(item("delete-all", if confirm { "Click again to delete all" } else { "Delete all chapters" }).text_color(rgb(crate::theme::BAD)).when(confirm, |d| d.bg(rgb(crate::HOVER))).on_click(cx.listener(move |this, _, _, cx| {
                        if this.confirm_delete {
                            this.delete(&on_disk, cx);
                        } else {
                            this.confirm_delete = true;
                            cx.notify();
                        }
                    })))
            })
            .child(rule())
            .when(started, |d| {
                d.child(item("forget", "Remove from history").on_click(cx.listener(|this, _, _, cx| {
                    let Some((t, _)) = this.open.take() else { return };
                    this.store.update(cx, |store, cx| store.remove_from_history(&t.source.id, t.url(), cx));
                    crate::sync::run(this.store.clone(), cx);
                    cx.notify();
                })))
            })
            .map(|d| {
                if in_library {
                    d.child(item("remove", "Remove from library").text_color(rgb(crate::theme::BAD)).on_click(cx.listener(|this, _, _, cx| {
                        let Some((t, _)) = this.open.take() else { return };
                        this.store.update(cx, |store, cx| store.remove_from_library(&[(t.source.id.clone(), t.url().to_string())], cx));
                        crate::sync::run(this.store.clone(), cx);
                        cx.notify();
                    })))
                } else {
                    d.child(item("add", "Add to library").on_click(cx.listener(|this, _, _, cx| this.add(cx))))
                }
            })
            .on_mouse_down_out(cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                // A press in the category list is outside this panel but still in the menu
                if !(this.menu_categories && this.categories_list.get().contains(&ev.position)) {
                    this.close(cx);
                }
            }));
        let menu = gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(u(8.)).child(menu)).with_priority(2);
        let watch = self.menu_categories.then(|| on_leave(self.categories_row.clone(), self.categories_list.clone(), cx.entity()));
        Some(div().absolute().child(menu).children(list).children(watch).into_any_element())
    }
}
