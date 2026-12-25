//! Selecting several series, and the bar that acts on them.

use super::Library;
use crate::downloads::{self, Job};
use crate::store::series_count;
use crate::theme::{alpha, rgb};
use crate::{ACCENT, BODY, FAINT, HOVER, LINE, MUTED, SURFACE, TEXT, u};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString, Stateful, StatefulInteractiveElement,
    Styled, div, prelude::FluentBuilder, px,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// A series, by source and url.
type Key = (String, String);

/// Below this width the bar takes two rows
const ONE_ROW: f32 = 860.;

static BAR: AtomicU32 = AtomicU32::new(0);

/// Room the bar takes at the bottom of the window, or 0.
pub fn bar_room() -> f32 {
    BAR.load(Ordering::Relaxed) as f32
}

#[derive(Clone, Copy, PartialEq)]
enum BarMenu {
    Categories,
    Download,
}

#[derive(Default)]
pub(super) struct Picks {
    pub on: bool,
    keys: HashSet<Key>,
    /// Where a range starts
    last: Option<Key>,
    menu: Option<BarMenu>,
    closed: Option<(BarMenu, Instant)>,
    /// Chapters left to download, unread and in all
    left: (usize, usize),
}

impl Picks {
    pub fn has(&self, source: &str, url: &str) -> bool {
        self.on && self.keys.contains(&(source.to_string(), url.to_string()))
    }

    /// A range adds everything from the last one clicked.
    fn click(&mut self, key: Key, range: bool, shown: &[Key]) {
        self.on = true;
        self.menu = None;
        let at = |k: &Key| shown.iter().position(|s| s == k);
        match (self.last.as_ref().filter(|_| range).and_then(at), at(&key)) {
            (Some(a), Some(b)) => self.keys.extend(shown[a.min(b)..=a.max(b)].iter().cloned()),
            _ if self.keys.contains(&key) => _ = self.keys.remove(&key),
            _ => _ = self.keys.insert(key.clone()),
        }
        self.last = Some(key);
    }

    /// Drops hidden series, so they are never changed.
    fn keep(&mut self, shown: &[Key]) {
        let shown: HashSet<&Key> = shown.iter().collect();
        self.keys.retain(|k| shown.contains(k));
    }
}

/// The circle that shows whether a series is picked.
pub(super) fn circle(on: bool, on_cover: bool) -> Div {
    let d = div().flex_none().size(u(24.)).rounded(u(12.)).flex().items_center().justify_center();
    match (on, on_cover) {
        (true, _) => d.bg(rgb(ACCENT)).child(crate::check(14., crate::theme::ON_ACCENT)),
        (false, true) => d.border_2().border_color(rgb(crate::theme::ON_SHADE)).bg(alpha(crate::theme::SHADE, 0x99)),
        (false, false) => d.border_1().border_color(rgb(FAINT)),
    }
}

fn button(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(u(36.))
        .px(u(13.))
        .rounded(u(18.))
        .flex()
        .items_center()
        .gap(u(7.))
        .text_size(u(13.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(HOVER)))
        .child(label.into())
}

fn row(id: impl Into<gpui::ElementId>) -> Stateful<Div> {
    div().id(id).px(u(12.)).py(u(7.)).flex().items_center().gap(u(10.)).rounded(u(6.)).text_size(u(13.)).cursor_pointer().hover(|s| s.bg(rgb(HOVER)))
}

fn note(text: String) -> Div {
    div().flex_none().font_family(crate::fonts::mono()).text_size(u(12.)).text_color(rgb(FAINT)).child(text)
}

fn up() -> impl IntoElement {
    gpui::svg()
        .path("icons/chevron.svg")
        .flex_none()
        .size(u(12.))
        .text_color(rgb(MUTED))
        .with_transformation(gpui::Transformation::rotate(gpui::radians(std::f32::consts::PI)))
}

impl Library {
    fn key(&self, i: usize) -> Key {
        (self.series[i].source.clone(), self.series[i].url().to_string())
    }

    fn shown_keys(&self) -> Vec<Key> {
        self.shown.iter().map(|&i| self.key(i)).collect()
    }

    pub(super) fn is_picked(&self, i: usize) -> bool {
        self.picks.has(&self.series[i].source, self.series[i].url())
    }

    pub(super) fn pick(&mut self, i: usize, range: bool, cx: &mut Context<Self>) {
        let (key, shown) = (self.key(i), self.shown_keys());
        self.picks.click(key, range, &shown);
        cx.notify();
    }

    /// Starts from Select in the right-click menu.
    pub fn pick_first(&mut self, key: Key, cx: &mut Context<Self>) {
        self.picks = Picks::default();
        self.picks.click(key, false, &[]);
        cx.notify();
    }

    pub(super) fn keep_shown_picks(&mut self) {
        if self.picks.on {
            let shown = self.shown_keys();
            self.picks.keep(&shown);
        }
    }

    pub fn stop_picking(&mut self, cx: &mut Context<Self>) {
        self.picks = Picks::default();
        BAR.store(0, Ordering::Relaxed);
        cx.notify();
    }

    /// Closes the bar's menu, then the bar.
    pub fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.picks.on {
            return false;
        }
        if self.picks.menu.take().is_none() {
            self.stop_picking(cx);
        }
        cx.notify();
        true
    }

    /// The picked series, in the order shown.
    fn picked(&self) -> Vec<usize> {
        self.shown.iter().copied().filter(|&i| self.is_picked(i)).collect()
    }

    fn picked_keys(&self) -> Vec<Key> {
        self.picked().into_iter().map(|i| self.key(i)).collect()
    }

    fn mark_picked(&mut self, read: bool, cx: &mut Context<Self>) {
        let keys = self.picked_keys();
        if keys.is_empty() {
            return;
        }
        self.store.update(cx, |s, cx| s.mark_group(&keys, read, cx));
        crate::sync::run(self.store.clone(), cx);
        self.stop_picking(cx);
    }

    fn remove_picked(&mut self, cx: &mut Context<Self>) {
        let keys = self.picked_keys();
        if keys.is_empty() {
            return;
        }
        self.store.update(cx, |s, cx| s.remove_from_library(&keys, cx));
        crate::sync::run(self.store.clone(), cx);
        self.stop_picking(cx);
    }

    fn set_category(&mut self, id: i64, on: bool, cx: &mut Context<Self>) {
        let keys = self.picked_keys();
        self.store.update(cx, |s, cx| {
            s.edit_group(&keys, cx, |s| {
                s.categories.retain(|c| *c != id);
                if on {
                    s.categories.push(id);
                }
            })
        });
        crate::sync::run(self.store.clone(), cx);
        cx.notify();
    }

    /// Series, chapter and whether it is unread, oldest first.
    fn left_to_download(&self, cx: &App) -> Vec<(usize, usize, bool)> {
        let queue = downloads::get(cx);
        let states = &queue.read(cx).states;
        let mut left = vec![];
        for i in self.picked() {
            let s = &self.series[i];
            let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
            if !source.installed {
                continue;
            }
            let (on_disk, read) = (downloads::downloaded(&source, s.title()), s.read_flags(&s.chapters));
            left.extend(
                s.chapters
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, c)| !states.contains_key(c["url"].as_str().unwrap_or_default()) && !on_disk.contains(&downloads::chapter_name(c)))
                    .map(|(c, _)| (i, c, !read[c])),
            );
        }
        left
    }

    fn download_picked(&mut self, unread_only: bool, cx: &mut Context<Self>) {
        let left: Vec<_> = self.left_to_download(cx).into_iter().filter(|(_, _, unread)| *unread || !unread_only).collect();
        let jobs: Vec<Job> = left
            .iter()
            .map(|&(i, c, _)| {
                let s = &self.series[i];
                let source = self.registry.read(cx).source_or_saved(&s.source, &s.source_name);
                Job { source, title: s.title().to_string(), manga: s.manga.clone(), chapter: s.chapters[c].clone() }
            })
            .collect();
        if jobs.is_empty() {
            return;
        }
        let chapters = if jobs.len() == 1 { "1 chapter".to_string() } else { format!("{} chapters", jobs.len()) };
        let from = left.iter().map(|(i, ..)| i).collect::<HashSet<_>>().len();
        downloads::get(cx).update(cx, |d, cx| d.enqueue(jobs, cx));
        self.store.update(cx, |s, cx| s.show_group_note(format!("Downloading {chapters} from {}.", series_count(from)), vec![], cx));
        self.stop_picking(cx);
    }

    fn open_bar_menu(&mut self, menu: BarMenu, cx: &mut Context<Self>) {
        // The click that closes a menu also lands on its button
        let just_closed = self.picks.closed.is_some_and(|(m, t)| m == menu && t.elapsed() < Duration::from_millis(300));
        if just_closed || self.picked().is_empty() {
            return;
        }
        if menu == BarMenu::Download {
            let left = self.left_to_download(cx);
            self.picks.left = (left.iter().filter(|(_, _, unread)| *unread).count(), left.len());
        }
        self.picks.menu = Some(menu);
        cx.notify();
    }

    pub(super) fn select_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = self.picks.on;
        div()
            .id("select-series")
            .h(u(40.))
            .px(u(16.))
            .flex_none()
            .rounded(u(20.))
            .border_1()
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(u(13.))
            .map(|d| {
                if on {
                    d.bg(rgb(crate::theme::SEL)).border_color(rgb(crate::theme::SEL)).text_color(rgb(crate::theme::ON_SEL))
                } else {
                    d.border_color(rgb(LINE)).text_color(rgb(BODY)).hover(|s| s.bg(rgb(crate::theme::ROW)))
                }
            })
            .child("Select")
            .on_click(cx.listener(|this, _, _, cx| {
                let start = !this.picks.on;
                this.stop_picking(cx);
                this.picks.on = start;
            }))
    }

    /// Opens above its button.
    fn bar_menu(&self, menu: BarMenu, width: f32, rows: Vec<AnyElement>, cx: &mut Context<Self>) -> Div {
        let panel = div()
            .id("bar-menu")
            .occlude()
            .w(u(width))
            .max_h(u(360.))
            .overflow_y_scroll()
            .p(u(5.))
            .rounded(u(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .children(rows)
            .on_mouse_down_out(cx.listener(move |this, _, _, cx| {
                this.picks.menu = None;
                this.picks.closed = Some((menu, Instant::now()));
                cx.notify();
            }));
        let panel = gpui::anchored().anchor(gpui::Anchor::BottomLeft).snap_to_window_with_margin(u(8.)).child(panel);
        div().absolute().top(u(-10.)).left_0().child(gpui::deferred(panel).with_priority(2))
    }

    fn category_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let picked = self.picked();
        let rows = self.store.read(cx).categories().into_iter().map(|c| {
            let have = picked.iter().filter(|&&i| self.series[i].categories.contains(&c.id)).count();
            (c.id, c.name, have, have == picked.len())
        });
        rows.collect::<Vec<_>>()
            .into_iter()
            .map(|(id, name, have, all)| {
                let some = have > 0 && !all;
                let mark = div()
                    .flex_none()
                    .size(u(16.))
                    .rounded(u(4.))
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_color(rgb(if all { ACCENT } else if some { MUTED } else { LINE }))
                    .when(all, |d| d.bg(rgb(ACCENT)).child(crate::check(12., crate::theme::ON_ACCENT)))
                    .when(some, |d| d.child(div().w(u(8.)).h(px(2.)).bg(rgb(TEXT))));
                row(("bar-category", id as usize))
                    .child(mark)
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(some, |d| d.child(note(format!("{have} of {}", picked.len()))))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_category(id, !all, cx)))
                    .into_any_element()
            })
            .collect()
    }

    fn download_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (unread, all) = self.picks.left;
        if all == 0 {
            return vec![div().px(u(12.)).py(u(7.)).text_size(u(13.)).text_color(rgb(MUTED)).child("Nothing left to download").into_any_element()];
        }
        [("bar-download-unread", "Download unread", unread, true), ("bar-download-all", "Download all", all, false)]
            .into_iter()
            .filter(|(_, _, count, _)| *count > 0)
            .map(|(id, label, count, unread_only)| {
                row(id)
                    .child(div().flex_1().child(label))
                    .child(note(count.to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| this.download_picked(unread_only, cx)))
                    .into_any_element()
            })
            .collect()
    }

    /// Floats over the bottom of the library while selecting.
    pub(super) fn bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.picks.on || self.updates_page {
            return None;
        }
        let one_row = self.width / crate::zoom() >= ONE_ROW;
        BAR.store(if one_row { 62 } else { 108 }, Ordering::Relaxed);
        let (count, shown) = (self.picked().len(), self.shown.len());
        let all_on = count > 0 && count == shown;
        let menu = self.picks.menu.filter(|_| count > 0);
        let any_categories = !self.store.read(cx).categories().is_empty();
        let (mut categories, mut download) = (None, None);
        match menu {
            Some(BarMenu::Categories) => categories = Some(self.bar_menu(BarMenu::Categories, 240., self.category_rows(cx), cx)),
            Some(BarMenu::Download) => download = Some(self.bar_menu(BarMenu::Download, 220., self.download_rows(cx), cx)),
            None => {}
        }

        let head = div()
            .flex()
            .items_center()
            .child(div().pl(u(10.)).pr(u(6.)).text_size(u(13.)).font_weight(FontWeight::SEMIBOLD).child(if count > 0 { format!("{count} selected") } else { "None selected".into() }))
            .when(shown > 0, |d| {
                d.child(button("bar-all", if all_on { "Clear".to_string() } else { format!("Select all {shown}") }).text_color(rgb(BODY)).on_click(cx.listener(move |this, _, _, cx| {
                    this.picks.keys = if all_on { HashSet::new() } else { this.shown_keys().into_iter().collect() };
                    cx.notify();
                })))
            });
        let actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(u(2.))
            .when(count == 0, |d| d.opacity(0.4))
            .when(any_categories, |d| {
                d.child(
                    div().relative().children(categories).child(
                        button("bar-categories", "Categories")
                            .child(up())
                            .when(menu == Some(BarMenu::Categories), |d| d.bg(rgb(HOVER)))
                            .on_click(cx.listener(|this, _, _, cx| this.open_bar_menu(BarMenu::Categories, cx))),
                    ),
                )
            })
            .child(button("bar-read", "Mark read").on_click(cx.listener(|this, _, _, cx| this.mark_picked(true, cx))))
            .child(button("bar-unread", "Mark unread").on_click(cx.listener(|this, _, _, cx| this.mark_picked(false, cx))))
            .child(
                div().relative().children(download).child(
                    button("bar-download", "Download")
                        .child(up())
                        .when(menu == Some(BarMenu::Download), |d| d.bg(rgb(HOVER)))
                        .on_click(cx.listener(|this, _, _, cx| this.open_bar_menu(BarMenu::Download, cx))),
                ),
            )
            .child(button("bar-remove", "Remove").text_color(rgb(crate::theme::BAD)).on_click(cx.listener(|this, _, _, cx| this.remove_picked(cx))));
        let close = div()
            .id("bar-close")
            .flex_none()
            .size(u(36.))
            .rounded(u(18.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(HOVER)))
            .child(gpui::svg().path("icons/win-close.svg").size(u(12.)).text_color(rgb(MUTED)))
            .on_click(cx.listener(|this, _, _, cx| this.stop_picking(cx)));
        let rule = || div().flex_none().w(px(1.)).h(u(22.)).mx(u(6.)).bg(rgb(LINE));
        let bar = div()
            .id("select-bar")
            .occlude()
            .max_w_full()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .shadow_lg()
            .text_color(rgb(TEXT))
            .map(|d| {
                if one_row {
                    d.h(u(52.)).px(u(8.)).rounded(u(26.)).flex().items_center().child(head).child(rule()).child(actions).child(rule()).child(close)
                } else {
                    d.p(u(8.))
                        .rounded(u(22.))
                        .flex()
                        .flex_col()
                        .gap(u(4.))
                        .child(div().flex().items_center().justify_between().child(head).child(close))
                        .child(div().h(px(1.)).bg(rgb(LINE)))
                        .child(actions)
                }
            });
        Some(div().absolute().bottom_0().left_0().w(px(self.width)).px(u(16.)).flex().justify_center().child(bar).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::{Key, Picks};

    #[test]
    fn a_range_runs_from_the_last_click_and_hidden_series_drop_out() {
        let shown: Vec<Key> = (0..6).map(|n| ("1".to_string(), format!("/m{n}"))).collect();
        let picked = |p: &Picks| (0..6).filter(|&n| p.has("1", &format!("/m{n}"))).collect::<Vec<_>>();
        let mut p = Picks::default();
        // With nothing to run from, one series is picked
        p.click(shown[4].clone(), true, &shown);
        assert_eq!((p.on, picked(&p)), (true, vec![4]));
        // Ranges go up as well as down, and only ever add
        p.click(shown[2].clone(), true, &shown);
        assert_eq!(picked(&p), vec![2, 3, 4]);
        p.click(shown[3].clone(), false, &shown);
        assert_eq!(picked(&p), vec![2, 4]);
        p.keep(&shown[..3]);
        assert_eq!(picked(&p), vec![2]);
    }
}
