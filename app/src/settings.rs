use crate::catalog::small_button;
use crate::input::{InputEvent, TextInput};
use crate::registry::Registry;
use crate::sidebar::{item, ja};
use crate::store::{NO_CATEGORY, Store, SyncStatus};
use crate::{ACCENT, ACCENT_TEXT, BORDER, FAINT, HOVER, LINE, MUTED, RULE, SURFACE, TEXT, fonts, heading, u};
use crate::theme::rgb;
use gpui::{
    Animation, AnimationExt, AnyElement, AppContext, Context, DragMoveEvent, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, img, prelude::FluentBuilder, uniform_list,
};
use std::time::{Duration, Instant};
use std::rc::Rc;
use std::cell::Cell;

const PAD: f32 = 40.;
/// The widest a page of settings gets
const PAGE: f32 = 820.;
const ROW_H: f32 = 44.;
const SLIDE_MS: u64 = 220;
/// Each page's name, what it's for and its kanji.
const PAGES: [(&str, &str, &str); 6] = [
    ("Reading", "How chapters open and look while you read.", "読書"),
    ("Appearance", "How series pages look, and the fonts Nano uses.", "外観"),
    ("Library", "Where Nano opens, your categories and what stays hidden.", "書庫"),
    ("Downloads & storage", "Where chapters are saved and how much stays on disk.", "保存"),
    ("Accounts & sync", "Manage manga trackers, cross-device sync and library backups.", "同期"),
    ("Advanced", "Updates, Cloudflare checks and extension memory.", "詳細"),
];
use crate::theme::{BUSY, OK};

struct DraggedCategory(i64);

struct Renaming {
    id: i64,
    input: Entity<TextInput>,
    /// What had the keyboard before
    before: Option<gpui::FocusHandle>,
    _subs: [gpui::Subscription; 2],
}

struct CategoryDragPreview(SharedString, Rc<Cell<f32>>);

impl Render for CategoryDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let w = self.1.get();
        div()
            .w(if w > 0. { gpui::px(w) } else { u(480.) })
            .h(u(ROW_H))
            .px(u(12.))
            .flex()
            .items_center()
            .gap(u(12.))
            .rounded(u(10.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(LINE))
            .shadow_lg()
            .font_family(fonts::sans())
            .text_size(u(14.))
            .text_color(rgb(TEXT))
            .child(crate::sidebar::grip(1.))
            .child(self.0.clone())
            .with_animation(
                "category-lift",
                Animation::new(Duration::from_millis(140)).with_easing(gpui::ease_out_quint()),
                |d, t| d.opacity(0.6 + 0.4 * t),
            )
    }
}

struct CatDrag {
    from: usize,
    over: usize,
    slots: Vec<(f32, f32)>,
    since: Instant,
}

/// Where every row should sit, in rows from its resting place, while `from` is held over `over`.
fn slide_targets(n: usize, from: usize, over: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            if i == from {
                over as f32 - from as f32 // the open slot travels with the pointer
            } else if from < over && i > from && i <= over {
                -1.
            } else if from > over && i >= over && i < from {
                1.
            } else {
                0.
            }
        })
        .collect()
}

pub struct Settings {
    store: Entity<Store>,
    registry: Entity<Registry>,
    page: usize,
    /// Shows "Cleared" on the button until the next visit.
    covers_cleared: bool,
    pages_cleared: bool,
    sync_host: Entity<TextInput>,
    sync_key: Entity<TextInput>,
    solver: Entity<TextInput>,
    new_category: Entity<TextInput>,
    renaming: Option<Renaming>,
    /// The tracker waiting on the browser, and what the last sign-in said.
    signing_in: Option<i64>,
    track_note: String,
    /// The username and password tracker whose sign-in form is open.
    login_open: Option<i64>,
    login_user: Entity<TextInput>,
    login_pass: Entity<TextInput>,
    /// What the last export or import said.
    backup_note: String,
    font_open: Option<usize>,
    font_files: Vec<String>,
    font_matches: Vec<&'static str>,
    font_search: Entity<TextInput>,
    downloading: Vec<&'static str>,
    font_failed: Option<(&'static str, String)>,
    cat_drag: Option<CatDrag>,
    /// Used for animating category sliding.
    cat_moves: usize,
    cat_w: Rc<Cell<f32>>,
    scroll: gpui::ScrollHandle,
    font_scroll: gpui::UniformListScrollHandle,
}

impl Settings {
    pub fn new(store: Entity<Store>, registry: Entity<Registry>, cx: &mut Context<Self>) -> Self {
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        cx.observe(&registry, |_, _, cx| cx.notify()).detach();
        let plain = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            let (placeholder, text) = (placeholder.to_string(), text.to_string());
            cx.new(|cx| {
                let mut t = TextInput::new(placeholder, cx);
                t.text = text;
                t.icon = false;
                t
            })
        };
        let field = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            let input = plain(placeholder, text, cx);
            cx.subscribe(&input, |this, _, _: &InputEvent, cx| this.sync_now(cx)).detach();
            input
        };
        let cfg = store.read(cx).sync_config().clone();
        let sync_host = field("http://192.168.0.3:8282", &cfg.host, cx);
        let sync_key = field("Enter API key", &cfg.key, cx);
        sync_key.update(cx, |i, _| i.secret = true);
        let url = store.read(cx).solver_url().to_string();
        let solver = plain("Optional, e.g. http://192.168.0.5:8191", &url, cx);
        // The field has no change event, so save it whenever it redraws.
        cx.observe(&solver, |this, input, cx| {
            if input.read(cx).is_composing() {
                return;
            }
            let url = input.read(cx).text.clone();
            this.store.update(cx, |s, cx| s.set_solver_url(&url, cx));
        })
        .detach();
        let new_category = plain("New category name", "", cx);
        cx.subscribe(&new_category, |this, _, _: &InputEvent, cx| this.add_category(cx)).detach();
        let login_user = plain("Username", "", cx);
        let login_pass = plain("Password", "", cx);
        login_pass.update(cx, |i, _| i.secret = true);
        for input in [&login_user, &login_pass] {
            cx.subscribe(input, |this, _, _: &InputEvent, cx| this.password_sign_in(cx)).detach();
        }
        let font_search = plain("Search Google Fonts", "", cx);
        cx.observe(&font_search, |this, _, cx| this.filter_fonts(cx)).detach();
        Settings { scroll: Default::default(), font_scroll: Default::default(), store, registry, page: 0, covers_cleared: false, pages_cleared: false, sync_host, sync_key, solver, new_category, renaming: None, signing_in: None, track_note: String::new(), login_open: None, login_user, login_pass, backup_note: String::new(), font_open: None, font_files: vec![], font_matches: vec![], font_search, downloading: vec![], font_failed: None, cat_drag: None, cat_moves: 0, cat_w: Default::default(), }
    }

    /// When Nano looks for new chapters, and what it leaves out
    fn chapter_checks(&self, cx: &Context<Self>) -> Vec<gpui::Div> {
        let (store, registry) = (self.store.read(cx), self.registry.read(cx));
        let (prefs, library) = (store.prefs(), store.library());
        let off = prefs.launch_check_off;
        let switch = |id: &'static str, label: &'static str, value: bool| {
            let store = self.store.clone();
            small_button(id, label, off == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.launch_check_off = value)))
        };
        let opening = row(
            "Check when Nano opens",
            if off { "Nano only looks for new chapters when you click Check for new chapters." } else { "Looks for new chapters each time you start Nano." },
            div().child(switch("launch-check-off", "Off", true)).child(switch("launch-check-on", "On", false)),
        );

        // Sources with series, and any paused from the sidebar
        let mut sources: Vec<(String, String, usize)> = registry.sources.iter().filter(|s| prefs.paused_sources.contains(&s.id)).map(|s| (s.id.clone(), s.label(), 0)).collect();
        for s in &library {
            match sources.iter_mut().find(|(id, ..)| *id == s.source) {
                Some((_, _, count)) => *count += 1,
                None => {
                    let name = registry.sources.iter().find(|i| i.id == s.source).map_or_else(|| s.source_name.clone(), |i| i.label());
                    sources.push((s.source.clone(), name, 1));
                }
            }
        }
        sources.retain(|(id, ..)| !store.hides(crate::store::Area::Sources, id));
        sources.sort_by_key(|(_, name, _)| name.to_lowercase());
        let source_chips = sources
            .into_iter()
            .map(|(id, name, count)| {
                let (on, store) = (prefs.paused_sources.contains(&id), self.store.clone());
                count_chip(SharedString::from(format!("pause-source-{id}")).into(), name, count, on, true)
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| crate::store::flip(&mut p.paused_sources, id.clone()))))
            })
            .collect();
        let category_chips = store
            .categories()
            .into_iter()
            .map(|c| {
                let (id, on, store) = (c.id, prefs.paused_categories.contains(&c.id), self.store.clone());
                let count = library.iter().filter(|s| s.categories.contains(&id)).count();
                count_chip(("pause-category", id as usize).into(), c.name, count, on, true)
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| crate::store::flip(&mut p.paused_categories, id))))
            })
            .collect();

        let out = library.iter().filter(|s| prefs.pauses(s)).count();
        // Without its extension a series can't be checked either
        let missing = library.iter().filter(|s| !prefs.pauses(s) && registry.orphaned(&s.source)).count();
        let mut rows = vec![
            opening,
            chip_block("Paused sources", "Click a source to leave its series out. You can also right-click it in the sidebar.", source_chips, "No sources yet."),
            chip_block("Paused categories", "A series is left out if any of its categories is paused.", category_chips, "No categories yet."),
        ];
        if !library.is_empty() {
            rows.push(div().w_full().py(u(12.)).text_size(u(13.)).text_color(rgb(crate::BODY)).child(checked_line(library.len(), out, missing)));
        }
        rows
    }

    /// Which new chapters download by themselves
    fn auto_downloads(&self, cx: &Context<Self>) -> Vec<gpui::Div> {
        let store = self.store.read(cx);
        let (prefs, library) = (store.prefs(), store.library());
        let now = (prefs.auto_download, prefs.auto_download && prefs.auto_by_category);
        let mode = |id: &'static str, label: &'static str, value: (bool, bool)| {
            let store = self.store.clone();
            small_button(id, label, now == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| (p.auto_download, p.auto_by_category) = value)))
        };
        let mut rows = vec![row(
            "Download new chapters",
            "New chapters download as soon as a check finds them. Set Always or Never for one series from its download button.",
            div().child(mode("auto-off", "Off", (false, false))).child(mode("auto-all", "All series", (true, false))).child(mode("auto-category", "By category", (true, true))),
        )];
        if now.1 {
            let chips = store
                .categories()
                .into_iter()
                .map(|c| (c.id, c.name))
                .chain([(NO_CATEGORY, "No category".into())])
                .map(|(id, name)| {
                    let (on, store) = (prefs.auto_categories.contains(&id), self.store.clone());
                    let count = library.iter().filter(|s| if id == NO_CATEGORY { s.categories.is_empty() } else { s.categories.contains(&id) }).count();
                    count_chip(("auto-category", id as usize).into(), name, count, on, false)
                        .on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| crate::store::flip(&mut p.auto_categories, id))))
                })
                .collect();
            rows.push(chip_block("Categories to download", "A series downloads if any of its categories is chosen.", chips, ""));
        }
        let chosen: Vec<_> = library.iter().filter(|s| prefs.downloads(s)).collect();
        if !library.is_empty() && (now.0 || !chosen.is_empty()) {
            let own = |choice: bool| library.iter().filter(|s| s.auto_download == Some(choice)).count();
            let paused = chosen.iter().filter(|s| prefs.pauses(s)).count();
            rows.push(div().w_full().py(u(12.)).text_size(u(13.)).text_color(rgb(crate::BODY)).child(downloads_line(library.len(), chosen.len(), own(true), own(false), paused)));
        }
        rows
    }

    fn add_category(&mut self, cx: &mut Context<Self>) {
        let name = self.new_category.read(cx).text.clone();
        self.store.update(cx, |s, cx| s.add_category(&name, cx));
        self.new_category.update(cx, |i, cx| i.clear(cx));
        crate::sync::run(self.store.clone(), cx);
    }

    fn start_rename(&mut self, id: i64, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.renaming.take().map_or_else(|| window.focused(cx), |r| r.before);
        let input = cx.new(|cx| {
            let mut t = TextInput::new("Category name", cx);
            t.text = name.to_string();
            t.icon = false;
            t
        });
        input.update(cx, |i, cx| i.focus(window, cx));
        let _subs = [
            cx.subscribe_in(&input, window, |this, _, _: &InputEvent, window, cx| this.save_rename(window, cx)),
            cx.observe(&input, |_, _, cx| cx.notify()),
        ];
        self.renaming = Some(Renaming { id, input, before, _subs });
        cx.notify();
    }

    fn save_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = &self.renaming else { return };
        let (id, name) = (r.id, r.input.read(cx).text.clone());
        if name.trim().is_empty() || self.store.read(cx).category_name_taken(id, &name) {
            return;
        }
        self.store.update(cx, |s, cx| s.rename_category(id, &name, cx));
        self.stop_rename(window, cx);
        crate::sync::run(self.store.clone(), cx);
    }

    fn stop_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(before) = self.renaming.take().and_then(|r| r.before) {
            before.focus(window, cx);
        }
        cx.notify();
    }

    fn rename_row(&self, id: i64, input: Entity<TextInput>, cx: &mut Context<Self>) -> gpui::Div {
        let name = input.read(cx).text.clone();
        let taken = self.store.read(cx).category_name_taken(id, &name);
        let ready = !taken && !name.trim().is_empty();
        let save = small_button("rename-save", "Save", true);
        div()
            .w_full()
            .py(u(6.))
            .border_b_1()
            .border_color(rgb(RULE))
            // Before the field, which would only clear itself
            .capture_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" && this.renaming.as_ref().is_some_and(|r| !r.input.read(cx).is_composing()) {
                    cx.stop_propagation();
                    this.stop_rename(window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(12.))
                    .child(div().opacity(0.3).child(crate::sidebar::grip(1.)))
                    .child(div().flex_1().min_w_0().child(input))
                    .child(if ready { save.on_click(cx.listener(|this, _, window, cx| this.save_rename(window, cx))) } else { save.opacity(0.45).cursor_default() })
                    .child(small_button("rename-cancel", "Cancel", false).on_click(cx.listener(|this, _, window, cx| this.stop_rename(window, cx)))),
            )
            .children(taken.then(|| div().pt(u(6.)).pl(u(30.)).text_size(u(12.)).text_color(rgb(crate::theme::BAD)).child(format!("You already have a category called {}", name.trim()))))
    }

    fn drag_category_to(&mut self, from: usize, over: usize, n: usize, cx: &mut Context<Self>) {
        self.renaming = None; // its row is taller
        let target = slide_targets(n, from, over);
        let drag = self.cat_drag.get_or_insert_with(||
            CatDrag { from, over: from, slots: vec![(0., 0.); n], since: Instant::now() }
        );
        if drag.from == from && drag.over == over && drag.slots.len() == n {
            return;
        }

        let t = (drag.since.elapsed().as_millis() as f32 / SLIDE_MS as f32).min(1.);
        let eased = gpui::ease_out_quint()(t);
        let now: Vec<f32> = (0..n).map(|i| drag.slots.get(i).map_or(0., |&(a, b)| a + (b - a) * eased)).collect();
        drag.slots = now.into_iter().zip(target).collect();
        drag.from = from;
        drag.over = over;
        drag.since = Instant::now();
        self.cat_moves += 1;
        cx.notify();
    }

    /// Sends what's typed in the sign-in form to Kitsu or MangaUpdates.
    fn password_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(tracker) = self.login_open.filter(|_| self.signing_in.is_none()) else { return };
        let (user, pass) = (self.login_user.read(cx).text.trim().to_string(), self.login_pass.read(cx).text.clone());
        if user.is_empty() || pass.is_empty() {
            return;
        }
        self.signing_in = Some(tracker);
        self.track_note = format!("Signing in to {}…", crate::track::name(tracker));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { crate::track::password_login(tracker, &user, &pass) }).await;
            let _ = this.update(cx, |this, cx| {
                this.signing_in = None;
                this.track_note = match result {
                    Ok(login) => {
                        this.store.update(cx, |s, cx| s.set_login(tracker, Some(login), cx));
                        this.login_open = None;
                        for input in [&this.login_user, &this.login_pass] {
                            input.update(cx, |i, cx| i.clear(cx));
                        }
                        String::new()
                    }
                    Err(e) => e,
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens the site's sign-in page and waits on its own thread for the browser to come back.
    fn sign_in(&mut self, tracker: i64, cx: &mut Context<Self>) {
        let (url, state, verifier) = match crate::track::login_url(tracker) {
            Ok(x) => x,
            Err(e) => {
                self.track_note = e;
                return cx.notify();
            }
        };
        let (tx, rx) = futures::channel::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::track::finish_login(tracker, &state, &verifier));
        });
        cx.open_url(&url);
        self.signing_in = Some(tracker);
        self.track_note = format!("Finish signing in to {} in your browser…", crate::track::name(tracker));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = rx.await.unwrap_or_else(|_| Err("Signing in stopped.".into()));
            let _ = this.update(cx, |this, cx| {
                this.signing_in = None;
                this.track_note = match result {
                    Ok(login) => {
                        this.store.update(cx, |s, cx| s.set_login(tracker, Some(login), cx));
                        String::new()
                    }
                    Err(e) => e,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn export_backup(&mut self, cx: &mut Context<Self>) {
        let (bytes, count) = match self.store.read(cx).backup() {
            Ok(x) => x,
            Err(e) => {
                self.backup_note = e;
                return cx.notify();
            }
        };
        let home = std::env::home_dir().unwrap_or_default();
        let rx = cx.prompt_for_new_path(&home, Some("nano.tachibk"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let note = match std::fs::write(&path, bytes) {
                Ok(()) => format!("Saved {count} series to {}", path.display()),
                Err(e) => format!("Couldn't save the backup: {e}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.backup_note = note;
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_downloads(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| set_downloads(&this.store, cx, |p| p.download_dir = crate::portable::stored(&path)));
        })
        .detach();
    }

    fn pick_screenshots(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                this.store.update(cx, |s, cx| {
                    s.edit_prefs(cx, |p| p.screenshot_dir = crate::portable::stored(&path));
                });
            });
        })
        .detach();
    }

    fn import_backup(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                let restored = std::fs::read(&path).map_err(|e| format!("Couldn't open the file: {e}")).and_then(|b| this.store.update(cx, |s, cx| s.restore(b, cx)));
                this.backup_note = match restored {
                    Ok(n) => {
                        crate::sync::run(this.store.clone(), cx);
                        format!("Restored {n} series")
                    }
                    Err(e) => e,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn scan_fonts(&mut self, cx: &mut Context<Self>) {
        fonts::load(cx);
        self.font_files = fonts::files();
        self.filter_fonts(cx);
    }

    fn filter_fonts(&mut self, cx: &mut Context<Self>) {
        let query = self.font_search.read(cx).text.trim().to_lowercase();
        self.font_matches = fonts::google().iter().copied().filter(|n| n.to_lowercase().contains(&query)).collect();
        cx.notify();
    }

    fn download_font(&mut self, name: &'static str, cx: &mut Context<Self>) {
        if self.downloading.contains(&name) {
            return;
        }
        self.downloading.push(name);
        self.font_failed = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { fonts::download(name) }).await;
            let _ = this.update(cx, |this, cx| {
                this.downloading.retain(|n| *n != name);
                match result {
                    Ok(_) => this.scan_fonts(cx),
                    Err(e) => this.font_failed = Some((name, e)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_font(&mut self, slot: usize, family: Option<&'static str>, cx: &mut Context<Self>) {
        let key = fonts::SLOTS[slot].0.to_string();
        self.font_open = None;
        self.store.update(cx, |s, cx| {
            s.edit_prefs(cx, |p| match family {
                Some(f) => drop(p.fonts.insert(key, f.to_string())),
                None => drop(p.fonts.remove(&key)),
            })
        });
        fonts::choose(&self.store.read(cx).prefs().fonts);
        cx.refresh_windows();
    }

    fn sync_now(&mut self, cx: &mut Context<Self>) {
        let (host, key) = (self.sync_host.read(cx).text.clone(), self.sync_key.read(cx).text.clone());
        self.store.update(cx, |s, cx| s.set_sync_account(&host, &key, cx));
        crate::sync::run(self.store.clone(), cx);
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.cat_drag.is_some() && !cx.has_active_drag() {
            self.cat_drag = None;
        }

        let clear = small_button("covers-clear", if self.covers_cleared { "Cleared" } else { "Clear" }, false).on_click(cx.listener(|this, _, _, cx| {
            crate::covers::clear_cache();
            this.covers_cleared = true;
            cx.notify();
        }));
        let storage = row("Cover cache", "Covers are kept for a week, so sites aren’t asked (or verified) again. Clear to fetch every cover fresh.", div().child(clear));
        let cap = self.store.read(cx).page_cache_mb();
        let caps = crate::page_cache::CAPS_MB.map(|mb| {
            let label = if mb >= 1024 { format!("{} GB", mb / 1024) } else { format!("{mb} MB") };
            let store = self.store.clone();
            small_button(("page-cap", mb as usize), "", mb == cap)
                .child(label)
                .on_click(move |_, _, cx| store.update(cx, |s, cx| s.set_page_cache_mb(mb, cx)))
        });
        let clear_pages = small_button("pages-clear", if self.pages_cleared { "Cleared" } else { "Clear" }, false).on_click(cx.listener(|this, _, _, cx| {
            crate::page_cache::clear();
            this.pages_cleared = true;
            cx.notify();
        }));
        let pages = row("Page cache", "Read pages stay on disk, up to the limit.", div().children(caps).child(clear_pages));

        let categories = self.store.read(cx).categories();
        let category_ids: Vec<i64> = categories.iter().map(|c| c.id).collect();
        let slots: Vec<(f32, f32)> = self.cat_drag.as_ref().map(|d| d.slots.clone()).unwrap_or_default();
        let held = self.cat_drag.as_ref().map(|d| d.from);
        let moves = self.cat_moves;
        let preview_w = self.cat_w.clone();

        let category_rows = categories.into_iter().enumerate().map(|(i, c)| {
            let id = c.id;
            if let Some(input) = self.renaming.as_ref().filter(|r| r.id == id).map(|r| r.input.clone()) {
                return self.rename_row(id, input, cx).into_any_element();
            }
            let name: SharedString = c.name.clone().into();
            let (a, b) = slots.get(i).copied().unwrap_or((0., 0.));
            let (preview_name, preview_w) = (name.clone(), preview_w.clone());

            let row = div()
                .id(("category-row", id as usize))
                .size_full()
                .flex()
                .items_center()
                .gap(u(12.))
                .border_b_1()
                .border_color(rgb(RULE))
                .text_size(u(14.))
                .cursor(gpui::CursorStyle::OpenHand)
                // The slot the held row came from stays open and faint
                .when(held == Some(i), |d| d.opacity(0.3))
                .child(crate::sidebar::grip(1.))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .child(small_button(("rename-category", id as usize), "Rename", false).on_click(cx.listener(move |this, _, window, cx| this.start_rename(id, &name, window, cx))))
                .child(
                    small_button(("delete-category", id as usize), "Delete", false).on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |s, cx| s.remove_category(id, cx));
                        crate::sync::run(this.store.clone(), cx);
                    })),
                )
                .on_drag(DraggedCategory(id), move |_, _, _, cx| {
                    cx.new(|_| CategoryDragPreview(preview_name.clone(), preview_w.clone()))
                });

            // Slides from where the row was to where it's going. A new id each move restarts it.
            div()
                .relative()
                .w_full()
                .h(u(ROW_H))
                .child(row)
                .with_animation(
                    SharedString::from(format!("cat-slide-{i}-{moves}")),
                    Animation::new(Duration::from_millis(SLIDE_MS)).with_easing(gpui::ease_out_quint()),
                    move |d, t| d.top(u((a + (b - a) * t) * ROW_H)),
                )
                .into_any_element()
        });
        let category_rows: Vec<_> = category_rows.collect();

        let (drag_ids, drop_ids) = (category_ids.clone(), category_ids);
        let list = div()
            .w_full()
            .relative()
            // The pointer's Y picks the slot, and the rows slide to open it
            .on_drag_move(cx.listener(move |this, ev: &DragMoveEvent<DraggedCategory>, _, cx| {
                this.cat_w.set(f32::from(ev.bounds.size.width));
                let n = drag_ids.len();
                let Some(from) = drag_ids.iter().position(|id| *id == ev.drag(cx).0) else { return };
                let over = if ev.bounds.contains(&ev.event.position) {
                    let row = f32::from(ev.event.position.y - ev.bounds.origin.y) / f32::from(u(ROW_H));
                    (row.floor().max(0.) as usize).min(n - 1)
                } else {
                    from // outside the list nothing would drop, so show nothing moving
                };
                this.drag_category_to(from, over, n, cx);
            }))
            .on_drop(cx.listener(move |this, from: &DraggedCategory, _, cx| {
                let over = this.cat_drag.take().map(|d| d.over);
                this.cat_moves += 1;
                if let Some(to) = over.and_then(|i| drop_ids.get(i).copied()).filter(|to| *to != from.0) {
                    // The rows already sit in their new places, so the reorder lands without a jump
                    this.store.update(cx, |s, cx| s.reorder_category(from.0, to, cx));
                    crate::sync::run(this.store.clone(), cx);
                }
                cx.notify();
            }))
            .children(category_rows);

        let categories = div()
            .w_full()
            .pb(u(12.))
            .child(list)
            .child(
                div()
                    .pt(u(12.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().flex_1().max_w(u(420.)).child(self.new_category.clone()))
                    .child(action("add-category", "", "Add", false).on_click(cx.listener(|this, _, _, cx| this.add_category(cx)))),
            );
        let folder = crate::downloads::dir().map(|d| d.display().to_string()).unwrap_or_default();
        let (custom, format) = { let p = self.store.read(cx).prefs(); (!p.download_dir.is_empty(), p.download_format) };
        let format_chip = |id: &'static str, label: &'static str, value: crate::downloads::Format, store: Entity<Store>| {
            small_button(id, label, format == value).on_click(move |_, _, cx| set_downloads(&store, cx, |p| p.download_format = value))
        };
        let location = row(
            "Downloads folder",
            format!("{folder}. Chapters already downloaded stay where they are."),
            div()
                .child(small_button("folder-change", "Change", false).on_click(cx.listener(|this, _, _, cx| this.pick_downloads(cx))))
                .children(custom.then(|| small_button("folder-reset", "Default", false).on_click({ let store = self.store.clone(); move |_, _, cx| set_downloads(&store, cx, |p| p.download_dir.clear()) }))),
        );
        let (shot_custom, shot_folder) = {
            let p = self.store.read(cx).prefs();
            let dir = crate::reader::screenshot_dir(&p.screenshot_dir);
            (!p.screenshot_dir.is_empty(), dir.display().to_string())
        };
        let screenshots = row(
            "Screenshots folder",
            format!("{shot_folder}. Press S in the reader to save the current page."),
            div()
                .child(small_button("shot-folder-change", "Change", false).on_click(cx.listener(|this, _, _, cx| this.pick_screenshots(cx))))
                .children(shot_custom.then(|| {
                    small_button("shot-folder-reset", "Default", false).on_click({
                        let store = self.store.clone();
                        move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.screenshot_dir.clear()))
                    })
                })),
        );
        let kind = row(
            "Download format",
            "Pages is a folder of images, as Mihon keeps them. CBZ is one archive per chapter. Applies to new downloads, and both read the same.",
            div().child(format_chip("format-pages", "Pages", crate::downloads::Format::Pages, self.store.clone())).child(format_chip("format-cbz", "CBZ", crate::downloads::Format::Cbz, self.store.clone())),
        );
        let (at_once, pages_at_once) = { let p = self.store.read(cx).prefs(); (p.download_sources.unwrap_or(crate::downloads::DEFAULT_SOURCES), p.download_pages.unwrap_or(crate::downloads::DEFAULT_PAGES)) };
        let unlimited = at_once == 0;
        let set_sources = { let store = self.store.clone(); move |n: u32, cx: &mut gpui::App| set_downloads(&store, cx, |p| p.download_sources = Some(n)) };
        let set_pages = { let store = self.store.clone(); move |n: u32, cx: &mut gpui::App| set_downloads(&store, cx, |p| p.download_pages = Some(n)) };
        let shown = if unlimited { crate::downloads::DEFAULT_SOURCES } else { at_once };
        let toggle = { let set = set_sources.clone(); move |cx: &mut gpui::App| set(if unlimited { shown } else { 0 }, cx) };
        let sources_limit = row(
            "Sources at once",
            "How many sources download side by side.",
            div()
                .child(small_button("sources-unlimited", "No limit", unlimited).on_click(move |_, _, cx| toggle(cx)))
                .child(stepper("sources", shown, 10, unlimited, set_sources)),
        );
        let pages_limit = row("Pages at once", "How many pages each source downloads together.", div().child(stepper("pages", pages_at_once, 15, false, set_pages)));
        let badge_on = self.store.read(cx).prefs().download_badge;
        let badge_chip = |id: &'static str, label: &'static str, value: bool| {
            let store = self.store.clone();
            small_button(id, label, badge_on == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.download_badge = value)))
        };
        let badge = row(
            "Download badge",
            "Show how many chapters are downloaded on each Library cover.",
            div().child(badge_chip("badge-off", "Off", false)).child(badge_chip("badge-on", "On", true)),
        );
        let nsfw = self.store.read(cx).prefs().nsfw;
        let toggle = |id: &'static str, title: &'static str, note: &'static str, on: bool, locked: bool, nested: bool, flip: fn(&mut crate::store::Nsfw), store: Entity<Store>| {
            let row = checkbox(id, title, note, on, locked, nested);
            if locked { row } else { row.on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| flip(&mut p.nsfw)))) }
        };
        let parts: [(&'static str, &'static str, &'static str, crate::store::Area, fn(&mut crate::store::Nsfw)); 6] = [
            ("nsfw-library", "Library", "", crate::store::Area::Library, |n| n.library = !n.library),
            ("nsfw-updates", "Updates", "", crate::store::Area::Updates, |n| n.updates = !n.updates),
            ("nsfw-history", "History", "and Continue reading", crate::store::Area::History, |n| n.history = !n.history),
            ("nsfw-downloaded", "Downloaded", "", crate::store::Area::Downloaded, |n| n.downloaded = !n.downloaded),
            ("nsfw-sources", "Sources", "sidebar, Browse, search and palette", crate::store::Area::Sources, |n| n.sources = !n.sources),
            ("nsfw-extensions", "Installed extensions", "", crate::store::Area::Extensions, |n| n.extensions = !n.extensions),
        ];
        let nsfw_rows = div()
            .w_full()
            .py(u(10.))
            .flex()
            .flex_col()
            .child(toggle("nsfw-all", "Hide all NSFW", "Everything from sources the extension repos flag as 18+, in every place below.", nsfw.all, false, false, |n| n.all = !n.all, self.store.clone()))
            .child(
                div()
                    .ml(u(9.))
                    .mb(u(6.))
                    .pl(u(20.))
                    .border_l_1()
                    .border_color(rgb(RULE))
                    .flex()
                    .flex_col()
                    .children(parts.map(|(id, title, note, area, flip)| toggle(id, title, note, nsfw.get(area), nsfw.all, true, flip, self.store.clone()))),
            )
            .child(
                div().mt(u(4.)).pt(u(10.)).border_t_1().border_color(rgb(RULE)).child(toggle(
                    "nsfw-mixed",
                    "Include mixed sources",
                    "Extensions that offer 18+ sources next to regular ones, like MangaDex, can't be split, so the whole extension counts.",
                    nsfw.mixed,
                    false,
                    false,
                    |n| n.mixed = !n.mixed,
                    self.store.clone(),
                )),
            );
        let marked = self.store.read(cx).prefs().nsfw_categories.clone();
        let cat_list = self.store.read(cx).categories();
        let category_rows: Vec<_> = cat_list
            .iter()
            .map(|c| {
                let (id, on, store) = (c.id, marked.contains(&c.id), self.store.clone());
                small_button(("nsfw-category", id as usize), c.name.clone(), on).when(on, |d| d.border_color(rgb(crate::ACCENT))).on_click(move |_, _, cx| {
                    store.update(cx, |s, cx| {
                        s.edit_prefs(cx, |p| match p.nsfw_categories.iter().position(|o| *o == id) {
                            Some(i) => _ = p.nsfw_categories.remove(i),
                            None => p.nsfw_categories.push(id),
                        })
                    })
                })
            })
            .collect();
        let nsfw_categories = div()
            .w_full()
            .py(u(10.))
            .flex()
            .flex_col()
            .child(div().text_size(u(15.)).font_weight(FontWeight::SEMIBOLD).child("NSFW categories"))
            .child(div().pt(u(2.)).pb(u(10.)).text_size(u(13.)).text_color(rgb(MUTED)).child("Series in a highlighted category are hidden wherever the options above hide NSFW, and the category's tab leaves the Library."))
            .child(div().flex().flex_wrap().gap(u(8.)).children(category_rows))
            .children(cat_list.is_empty().then(|| div().text_size(u(13.)).text_color(rgb(FAINT)).child("No categories yet.")));
        let data = self.store.read(cx);
        // A category the Library hides opens on All, so show that as chosen
        let start_on = match data.prefs().start_on.as_str() {
            v if v.parse().is_ok_and(|id| data.hides_category(id)) => String::new(),
            v => v.to_string(),
        };
        let fixed = |value: &str, label: &str| (value.to_string(), label.to_string());
        let start_chips: Vec<_> = std::iter::once(fixed("", "Library"))
            .chain(cat_list.iter().filter(|c| !data.hides_category(c.id)).map(|c| (c.id.to_string(), c.name.clone())))
            .chain([fixed("updates", "Updates"), fixed("history", "History")])
            .enumerate()
            .map(|(i, (value, label))| {
                let (on, store) = (start_on == value, self.store.clone());
                small_button(("start-on", i), label, on).when(on, |d| d.border_color(rgb(crate::ACCENT))).on_click(move |_, _, cx| {
                    store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.start_on = value.clone()))
                })
            })
            .collect();
        let startup = div()
            .w_full()
            .py(u(14.))
            .flex()
            .flex_col()
            .child(div().text_size(u(15.)).font_weight(FontWeight::SEMIBOLD).child("Open Nano on"))
            .child(div().pt(u(2.)).pb(u(10.)).text_size(u(13.)).text_color(rgb(MUTED)).child("Where Nano starts the next time you open it."))
            .child(div().flex().flex_wrap().gap(u(8.)).children(start_chips));
        let prefs = self.store.read(cx).prefs();
        let current = (prefs.vertical_reader, prefs.right_to_left && !prefs.vertical_reader);
        let mode_chip = |id: &'static str, label: &'static str, value: (bool, bool), store: Entity<Store>| {
            small_button(id, label, current == value).on_click(move |_, _, cx| {
                store.update(cx, |s, cx| {
                    s.edit_prefs(cx, |p| {
                        p.vertical_reader = value.0;
                        if !value.0 {
                            p.right_to_left = value.1;
                        }
                    })
                })
            })
        };
        let reading = row(
            "Reading mode",
            "How chapters open. Press V in the reader to switch between paged and vertical.",
            div().child(mode_chip("mode-ltr", "Left to right", (false, false), self.store.clone())).child(mode_chip("mode-rtl", "Right to left", (false, true), self.store.clone())).child(mode_chip("mode-vertical", "Vertical", (true, false), self.store.clone())),
        );
        let paged_mode = !prefs.vertical_reader;
        let double = prefs.double_page;
        let layout_chip = |id: &'static str, label: &'static str, value: bool, store: Entity<Store>| {
            small_button(id, label, double == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.double_page = value)))
        };
        let page_layout = row(
            "Page layout",
            "Show one page or two pages side by side in paged mode. Press D in the reader to toggle.",
            div().child(layout_chip("layout-single", "Single", false, self.store.clone())).child(layout_chip("layout-double", "Double", true, self.store.clone())),
        );
        let shifted = prefs.shift_pages;
        let shift_chip = |id: &'static str, label: &'static str, value: bool, store: Entity<Store>| {
            small_button(id, label, shifted == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.shift_pages = value)))
        };
        let page_offset = row(
            "Page offset",
            "Show the first page alone in double mode, which moves every pair after it by one. Press O in the reader to toggle.",
            div().child(shift_chip("offset-off", "Off", false, self.store.clone())).child(shift_chip("offset-on", "On", true, self.store.clone())),
        );
        let gap = prefs.page_gap;
        let gap_chips: Vec<_> = crate::reader::PAGE_GAPS
            .into_iter()
            .map(|(value, label)| {
                let store = self.store.clone();
                small_button(("page-gap", value as usize), label, gap == value)
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.page_gap = value)))
            })
            .collect();
        let page_spacing = row(
            "Page spacing",
            "Space between side-by-side pages in double mode and between pages in vertical mode. Press G in the reader to cycle.",
            div().children(gap_chips),
        );
        let zoom = prefs.reader_zoom.unwrap_or(1.);
        let zoom_chips: Vec<_> = crate::reader::ZOOMS
            .into_iter()
            .map(|percent| {
                let (store, value) = (self.store.clone(), percent as f32 / 100.);
                small_button(("reader-zoom", percent as usize), format!("{percent}%"), zoom == value)
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.reader_zoom = Some(value))))
            })
            .collect();
        let default_zoom = row(
            "Default zoom",
            "How large pages open. Zooming in the reader is remembered for that series, and its zoom button or 0 goes back to this.",
            div().children(zoom_chips),
        );
        let full = self.store.read(cx).prefs().reader_fullscreen;
        let full_chip = |id: &'static str, label: &'static str, value: bool, store: Entity<Store>| {
            small_button(id, label, full == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.reader_fullscreen = value)))
        };
        let fullscreen = row(
            "Fullscreen reader",
            "Go fullscreen when a chapter opens, and back when it closes. Press F in the reader to toggle it.",
            div().child(full_chip("full-off", "Off", false, self.store.clone())).child(full_chip("full-on", "On", true, self.store.clone())),
        );
        let incog = self.store.read(cx).prefs().incognito;
        let incog_chip = |id: &'static str, label: &'static str, value: bool, store: Entity<Store>| {
            small_button(id, label, incog == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.incognito = value)))
        };
        let incognito = row(
            "Incognito mode",
            "Reading isn't saved to history, progress or trackers. Turns off when Nano closes.",
            div().child(incog_chip("incog-off", "Off", false, self.store.clone())).child(incog_chip("incog-on", "On", true, self.store.clone())),
        );
        let (theme, floating) = (crate::theme::find(&self.store.read(cx).prefs().theme).id, self.store.read(cx).prefs().floating);
        let design_chip = |id: &'static str, label: &'static str, value: bool, store: Entity<Store>| {
            small_button(id, label, floating == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.floating = value)))
        };
        let design = row(
            "Sidebar and series panel",
            "Floating makes them rounded cards with space around them.",
            div().child(design_chip("design-normal", "Normal", false, self.store.clone())).child(design_chip("design-floating", "Floating", true, self.store.clone())),
        );
        // The menu, gaps and padding take the rest
        let room = (crate::content_width(window) / crate::zoom() - 200. - 32. - PAD * 2.).min(PAGE) - 32.;
        let across = (room / 146.).clamp(2., 5.) as u16;
        let themes = |light: bool| {
            let store = self.store.clone();
            let tiles = crate::theme::THEMES.iter().filter(move |t| t.light == light).map(move |t| {
                let store = store.clone();
                theme_tile(t, floating, t.id == theme).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.theme = t.id.into())))
            });
            // The ring around a chosen one hangs over the edges
            div().mx(u(-6.)).py(u(10.)).grid().grid_cols(across).gap(u(8.)).children(tiles)
        };
        let no_hero = self.store.read(cx).prefs().hide_cover_hero;
        let hero_chip = |id: &'static str, label: &'static str, value: bool, store: Entity<Store>| {
            small_button(id, label, no_hero == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.hide_cover_hero = value)))
        };
        let series_page = row(
            "Cover backdrop",
            "Show the cover, blurred and faded, behind the top of a series page.",
            div().child(hero_chip("hero-off", "Off", true, self.store.clone())).child(hero_chip("hero-on", "On", false, self.store.clone())),
        );

        // The flag hides it, so On clears the flag
        let cover_row = |id: &'static str, title: &'static str, note: &'static str, hidden: bool, set: fn(&mut crate::store::Prefs, bool)| {
            let chip = |label: &'static str, value: bool| {
                let store = self.store.clone();
                small_button((id, usize::from(value)), label, hidden == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| set(p, value))))
            };
            row(title, note, div().child(chip("Off", true)).child(chip("On", false)))
        };
        let covers = {
            let p = self.store.read(cx).prefs();
            vec![
                cover_row("cover-dim", "Dim caught up covers", "Darken series with nothing left to read.", p.hide_cover_dim, |p, v| p.hide_cover_dim = v),
                cover_row("cover-labels", "Status labels", "Show Reading, Caught up or Finished on a cover.", p.hide_cover_labels, |p, v| p.hide_cover_labels = v),
                cover_row("cover-count", "Chapter count", "Show how many new chapters a series has.", p.hide_cover_count, |p, v| p.hide_cover_count = v),
            ]
        };

        let updates = {
            let s = self.store.read(cx);
            let off = s.prefs().updates_off;
            let (found, note) = (s.update.clone(), s.update_note);
            let have = crate::update::current().map(|v| v.to_string()).unwrap_or_default();
            let chip = |id: &'static str, label: &'static str, value: bool| {
                let store = self.store.clone();
                small_button(id, label, off == value).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.updates_off = value)))
            };
            let ext_off = s.prefs().ext_updates_off;
            let ext_chip = |id: &'static str, label: &'static str, value: bool| {
                let store = self.store.clone();
                small_button(id, label, ext_off == value)
                    .on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.ext_updates_off = value)))
            };
            let status = match &found {
                Some(u) => format!("Nano {} is available", u.version),
                None if note.is_empty() => format!("You have Nano {have}"),
                None => note.to_string(),
            };
            let store = self.store.clone();
            vec![
                row(
                    "Check for updates",
                    "Look for a new Nano release when the app starts, at most once a day. A banner links to the download. Nothing is installed for you.",
                    div().flex().gap_2().child(chip("updates-off", "Off", true)).child(chip("updates-on", "On", false)),
                )
                .into_any_element(),
                row(
                    "Check extension updates daily",
                    "Check your repos once a day in the background.",
                    div().flex().gap_2().child(ext_chip("ext-check-off", "Off", true)).child(ext_chip("ext-check-on", "On", false)),
                )
                .into_any_element(),
                div()
                    .w_full()
                    .py(u(14.))
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(div().flex_1().min_w_0().font_family(fonts::mono()).text_size(u(13.)).child(status))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .gap(u(8.))
                            .children(found.map(|u| action("update-download", "icons/download.svg", "Download", true).on_click(move |_, _, cx| cx.open_url(&u.url))))
                            .child(action("update-check", "icons/refresh.svg", "Check now", false).on_click(move |_, _, cx| crate::update::check(store.clone(), true, cx))),
                    )
                    .into_any_element(),
            ]
        };

        let font_rows = fonts::SLOTS.into_iter().enumerate().map(|(slot, (key, name, default))| {
            let current = self.store.read(cx).prefs().fonts.get(key).cloned();
            let open = self.font_open == Some(slot);
            let list = open.then(|| {
                let lead = usize::from(self.font_search.read(cx).text.trim().is_empty());
                let rows = uniform_list(
                    ("font-list", slot),
                    self.font_matches.len() + lead,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let current = this.store.read(cx).prefs().fonts.get(key).cloned();
                        range
                            .map(|ix| {
                                let row = div().id(("font", ix)).w_full().h(u(34.)).px(u(12.)).rounded(u(6.)).flex().items_center().gap_3();
                                let pick = |row: gpui::Stateful<gpui::Div>, on: bool| {
                                    row.cursor_pointer()
                                        .when(on, |d| d.bg(rgb(HOVER)).font_weight(FontWeight::SEMIBOLD))
                                        .when(!on, |d| d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT))))
                                };
                                if ix < lead {
                                    return pick(row, current.is_none())
                                        .child(format!("{default} (default)"))
                                        .on_click(cx.listener(move |this, _, _, cx| this.choose_font(slot, None, cx)))
                                        .into_any_element();
                                }
                                let name = this.font_matches[ix - lead];
                                let row = row.child(div().flex_1().min_w_0().truncate().child(name));
                                if fonts::installed(&this.font_files, name) {
                                    pick(row, current.as_deref() == Some(name))
                                        .on_click(cx.listener(move |this, _, _, cx| this.choose_font(slot, Some(name), cx)))
                                        .into_any_element()
                                } else if this.downloading.contains(&name) {
                                    row.text_color(rgb(FAINT)).child(div().text_size(u(12.)).child("Downloading…")).into_any_element()
                                } else {
                                    row.text_color(rgb(FAINT))
                                        .child(
                                            div()
                                                .id(("font-download", ix))
                                                .flex_none()
                                                .size(u(26.))
                                                .rounded(u(13.))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(rgb(HOVER)))
                                                .child(gpui::svg().path("icons/download.svg").size(u(16.)).text_color(rgb(MUTED)))
                                                .on_click(cx.listener(move |this, _, _, cx| this.download_font(name, cx))),
                                        )
                                        .into_any_element()
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.font_scroll)
                .size_full();
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.))
                    .child(self.font_search.clone())
                    .child(div().w_full().h(u(280.)).p(u(6.)).rounded(u(10.)).border_1().border_color(rgb(LINE)).child(rows).child(crate::scrollbar(self.font_scroll.clone())))
            });
            let note = open.then(|| self.font_failed.clone()).flatten().map(|(name, why)| {
                let page = format!("https://fonts.google.com/specimen/{}", name.replace(' ', "+"));
                div()
                    .flex()
                    .flex_col()
                    .gap(u(8.))
                    .child(div().text_size(u(13.)).text_color(rgb(crate::theme::BAD)).child(format!(
                        "Couldn’t download {name} ({why}). Download it yourself from Google Fonts and put its .ttf files in {}, then open this list again.",
                        fonts::folder()
                    )))
                    .child(
                        div()
                            .flex()
                            .gap(u(6.))
                            .child(small_button(("font-page", slot), "Open Google Fonts", true).on_click(cx.listener(move |_, _, _, cx| cx.open_url(&page))))
                            .child(small_button(("font-folder", slot), "Open fonts folder", false).on_click(cx.listener(|_, _, _, cx| {
                                let _ = std::fs::create_dir_all(fonts::dir());
                                cx.reveal_path(&fonts::dir());
                            }))),
                    )
            });
            div()
                .w_full()
                .py(u(14.))
                .flex()
                .flex_col()
                .gap(u(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .child(label(format!("{name} font"), ""))
                        .child(small_button(("font-slot", slot), "", open).child(current.clone().unwrap_or_else(|| default.to_string())).on_click(cx.listener(move |this, _, _, cx| {
                            this.font_open = if this.font_open == Some(slot) { None } else { Some(slot) };
                            if this.font_open.is_some() {
                                this.font_scroll = Default::default();
                                this.font_search.update(cx, |i, cx| i.clear(cx));
                                this.scan_fonts(cx);
                            }
                            cx.notify();
                        }))),
                )
                .children(note)
                .children(list)
                .into_any_element()
        });

        let chosen = self.store.read(cx).prefs().host_heap_mb;
        let auto = crate::host::auto_heap_mb();
        let effective = chosen.unwrap_or(auto);
        let restart = crate::host::LAUNCH_HEAP_MB.get().is_some_and(|m| *m != effective);
        let store = self.store.clone();
        let heap_choice = move |id: (&'static str, usize), label: String, value: Option<u32>| {
            let store = store.clone();
            small_button(id, "", chosen == value).child(label).on_click(move |_, _, cx| store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.host_heap_mb = value)))
        };
        let heap_chips: Vec<_> = std::iter::once(heap_choice(("heap", 0), format!("Auto · {auto} MB"), None))
            .chain(crate::host::HEAP_CHOICES_MB.map(|mb| heap_choice(("heap", mb as usize), format!("{mb} MB"), Some(mb))))
            .collect();
        let heap = labelled_row(
            label("Extension memory", "How much memory extensions can use.").when(restart, |d| d.child(div().text_size(u(13.)).text_color(rgb(ACCENT_TEXT)).child("Restart Nano to apply"))),
            div().children(heap_chips),
        );

        let data = self.store.read(cx);
        let (sync_label, sync_dot) = match &data.sync_status {
            SyncStatus::Idle if data.sync_config().key.is_empty() => ("Not set up".to_string(), FAINT),
            SyncStatus::Idle => ("Not synced yet".into(), FAINT),
            SyncStatus::Syncing => ("Syncing…".into(), BUSY),
            SyncStatus::Done(at) => (format!("Synced {}", crate::store::ago(*at, crate::store::now_ms())), OK),
            SyncStatus::Failed(e) => (e.clone(), crate::theme::BAD_DOT),
        };
        let hidden = self.sync_key.read(cx).secret;
        let eye = div()
            .id("sync-key-eye")
            .flex_none()
            .size(u(34.))
            .rounded(u(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(HOVER)))
            .child(gpui::svg().path(if hidden { "icons/eye.svg" } else { "icons/eye-off.svg" }).size(u(16.)).text_color(rgb(MUTED)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.sync_key.update(cx, |i, cx| {
                    i.secret = !i.secret;
                    cx.notify();
                })
            }));
        let named = |name: &'static str| div().flex_1().min_w_0().flex().flex_col().gap(u(6.)).child(div().text_size(u(13.)).font_weight(FontWeight::MEDIUM).child(name));
        let sync = div()
            .w_full()
            .py(u(16.))
            .flex()
            .flex_col()
            .gap(u(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(u(12.))
                    .child(tile("icons/refresh.svg", 18.))
                    .child(label("SyncYomi", "Syncs library and progress. Use the same server and API key as on your phone."))
                    .child(status(sync_label, sync_dot)),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(u(12.))
                    .child(named("Server URL").child(self.sync_host.clone()))
                    .child(named("API key").child(div().flex().items_center().gap(u(6.)).child(div().flex_1().min_w_0().child(self.sync_key.clone())).child(eye)))
                    .child(action("sync-now", "icons/refresh.svg", "Sync now", true).h(u(40.)).on_click(cx.listener(|this, _, _, cx| this.sync_now(cx)))),
            );

        let backup = div()
            .w_full()
            .py(u(14.))
            .flex()
            .items_center()
            .gap(u(12.))
            .child(tile("icons/archive.svg", 18.))
            .child(
                label("Backup", "Library, categories, progress and tracking as a Mihon .tachibk file.")
                    .when(!self.backup_note.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(ACCENT_TEXT)).child(self.backup_note.clone()))),
            )
            .child(action("backup-export", "icons/upload.svg", "Export", false).on_click(cx.listener(|this, _, _, cx| this.export_backup(cx))))
            .child(action("backup-import", "icons/download.svg", "Import", false).on_click(cx.listener(|this, _, _, cx| this.import_backup(cx))));

        let trackers = crate::track::TRACKERS.into_iter().filter(|t| crate::track::configured(*t)).map(|tracker| {
            let user = self.store.read(cx).login(tracker).map(|l| l.user.clone());
            let waiting = self.signing_in == Some(tracker);
            let (note, dot) = match &user {
                Some(name) => (format!("Signed in as {name}"), OK),
                None if waiting && crate::track::uses_password(tracker) => ("Signing in…".into(), BUSY),
                None if waiting => ("Waiting for the browser…".into(), BUSY),
                None => ("Not signed in".to_string(), FAINT),
            };
            let (plain, colour) = crate::track::icons(tracker);
            let logo = match &user {
                Some(_) => img(colour).flex_none().size(u(34.)).rounded(u(8.)).into_any_element(),
                // The plain art is black, so the SVGs are tinted grey here.
                None if plain.ends_with(".svg") => tile(plain, 24.).into_any_element(),
                None => img(plain).flex_none().size(u(34.)).rounded(u(8.)).into_any_element(),
            };
            let button = match user {
                Some(_) => action(("tracker-out", tracker as usize), "", "Sign out", false).on_click(cx.listener(move |this, _, _, cx| {
                    let old = this.store.read(cx).login(tracker).cloned();
                    this.store.update(cx, |s, cx| s.set_login(tracker, None, cx));
                    if let Some(login) = old {
                        std::thread::spawn(move || crate::track::revoke(tracker, &login));
                    }
                })),
                None => action(("tracker-in", tracker as usize), "", "Sign in", false).on_click(cx.listener(move |this, _, window, cx| {
                    if crate::track::uses_password(tracker) {
                        this.login_open = Some(tracker);
                        this.track_note.clear();
                        // Kitsu only signs in by email.
                        let hint = if tracker == crate::track::KITSU { "Email" } else { "Username" };
                        this.login_user.update(cx, |i, cx| {
                            i.placeholder = hint.into();
                            i.focus(window, cx)
                        });
                        cx.notify();
                    } else {
                        this.sign_in(tracker, cx)
                    }
                })),
            };
            let form = (self.login_open == Some(tracker) && user.is_none()).then(|| {
                div()
                    .pb(u(12.))
                    .flex()
                    .items_center()
                    .gap(u(10.))
                    .child(div().flex_1().min_w_0().child(self.login_user.clone()))
                    .child(div().flex_1().min_w_0().child(self.login_pass.clone()))
                    .child(small_button("tracker-submit", "Sign in", true).on_click(cx.listener(|this, _, _, cx| this.password_sign_in(cx))))
                    .child(small_button("tracker-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                        this.login_open = None;
                        cx.notify();
                    })))
            });
            div()
                .w_full()
                .child(
                    div()
                        .py(u(12.))
                        .flex()
                        .items_center()
                        .gap(u(12.))
                        .child(logo)
                        .child(label(crate::track::name(tracker), ""))
                        .child(status(note, dot))
                        .child(button),
                )
                .children(form)
                .into_any_element()
        });

        let tracking = div()
            .flex()
            .flex_col()
            .gap(u(10.))
            .child(card(trackers.collect()))
            .when(!self.track_note.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(ACCENT_TEXT)).child(self.track_note.clone())));

        let solver = div()
            .w_full()
            .py(u(14.))
            .flex()
            .items_center()
            .gap_4()
            .child(label("Cloudflare solver", "Optional FlareSolverr or Byparr address, tried first."))
            .child(div().flex_none().w(u(340.)).child(self.solver.clone()));

        let one = |row: gpui::Div| card(vec![row.into_any_element()]);
        let many = |rows: Vec<gpui::Div>| card(rows.into_iter().map(IntoElement::into_any_element).collect());
        let sections: Vec<gpui::Div> = match self.page {
            0 => {
                let paged = [Some(reading), paged_mode.then_some(page_layout), (paged_mode && double).then_some(page_offset), Some(page_spacing), Some(default_zoom)];
                vec![
                    section("Pages", "", many(paged.into_iter().flatten().collect())),
                    section("Screen", "", one(fullscreen)),
                    section("Privacy", "", one(incognito)),
                ]
            }
            1 => vec![
                section("Design", "", one(design)),
                section("Dark themes", "", one(themes(false))),
                section("Light themes", "The reader stays dark in these.", one(themes(true))),
                section("Series page", "", one(series_page)),
                section("Library covers", "", many(covers)),
                section("Fonts", "Search all of Google Fonts, then click a font’s download icon before using it. It saves to the Nano fonts folder.", card(font_rows.collect())),
            ],
            2 => vec![
                section("Startup", "", one(startup)),
                section("New chapter checks", "Paused sources and categories are left out of every check, including Check for new chapters.", many(self.chapter_checks(cx))),
                section("Categories", "Shelves for your library, shown as tabs above it. Put a series in one from its page. They sync with your phone through SyncYomi.", one(categories)),
                section("NSFW", "Based on the content warning each extension repo gives its extensions. A source the repo doesn't flag isn't hidden.", many(vec![nsfw_rows, nsfw_categories])),
            ],
            3 => vec![
                section("Downloads", "", many(self.auto_downloads(cx).into_iter().chain([location, kind, badge, screenshots]).collect())),
                section("Download speed", "Lower these if a site starts refusing downloads.", many(vec![sources_limit, pages_limit])),
                section("Storage", "", many(vec![storage, pages])),
            ],
            4 => vec![
                section("Tracking services", "Link a series from its page under Tracking. Chapters you read in Nano then count on your list there.", tracking),
                div().w_full().child(one(sync)),
                div().w_full().child(one(backup)),
            ],
            _ => crate::update::current()
                .is_some()
                .then(|| section("Updates", "", card(updates)))
                .into_iter()
                .chain([section("Network", "", one(solver)), section("Extensions", "", one(heap))])
                .collect(),
        };
        let (title, about, _) = PAGES[self.page];
        let menu = div().flex_none().w(u(200.)).flex().flex_col().gap(u(2.)).children(PAGES.iter().enumerate().map(|(i, &(name, _, kanji))| {
            let on = i == self.page;
            item(("settings-page", i), ja(kanji, on, false), name.into(), on, false).on_click(cx.listener(move |this, _, _, cx| {
                this.page = i;
                this.scroll = Default::default(); // each page opens at the top
                cx.notify();
            }))
        }));
        let page = div()
            .w_full()
            .max_w(u(PAGE))
            .flex()
            .flex_col()
            .gap(u(28.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(u(4.))
                    .child(div().text_size(u(24.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_size(u(14.)).text_color(rgb(MUTED)).child(about)),
            )
            .children(sections);

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(u(24.))
            .pl(u(PAD))
            .pt(u(28.))
            .child(heading("Settings", ""))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap(u(32.))
                    .child(menu)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().id("settings-page").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).pr(u(PAD)).pb(u(40.)).child(page))
                            .child(crate::scrollbar(self.scroll.clone())),
                    ),
            )
    }
}

/// A choice with how many series it covers
fn count_chip(id: gpui::ElementId, name: String, count: usize, on: bool, pauses: bool) -> Stateful<gpui::Div> {
    small_button(id, "", on).max_w_full().when(on, |d| d.border_color(rgb(ACCENT))).child(
        div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(u(7.))
            .when(on && pauses, |d| d.child(gpui::svg().path("icons/pause.svg").flex_none().size(u(11.)).text_color(rgb(ACCENT_TEXT))))
            .child(div().min_w_0().truncate().child(name))
            .child(div().flex_none().font_family(fonts::mono()).text_size(u(12.)).font_weight(FontWeight::NORMAL).text_color(rgb(FAINT)).child(count.to_string())),
    )
}

/// A titled block of chips, or `none` without any
fn chip_block(title: &'static str, note: &'static str, chips: Vec<Stateful<gpui::Div>>, none: &'static str) -> gpui::Div {
    div()
        .w_full()
        .py(u(14.))
        .flex()
        .flex_col()
        .child(div().text_size(u(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().pt(u(2.)).pb(u(10.)).text_size(u(13.)).text_color(rgb(MUTED)).child(note))
        .children(chips.is_empty().then(|| div().text_size(u(13.)).text_color(rgb(FAINT)).child(none)))
        .child(div().flex().flex_wrap().gap(u(8.)).children(chips))
}

/// How many series download new chapters, and why
fn downloads_line(total: usize, on: usize, always: usize, never: usize, paused: usize) -> String {
    let are = |n: usize| if n == 1 { "is" } else { "are" };
    let mut line = match on {
        n if n == total => format!("All {total} series download new chapters."),
        n => format!("{n} of {total} series download new chapters."),
    };
    match (always, never) {
        (0, 0) => {}
        (a, 0) => line += &format!(" {a} {} set to Always.", are(a)),
        (0, n) => line += &format!(" {n} {} set to Never.", are(n)),
        (a, n) => line += &format!(" {a} {} set to Always and {n} to Never.", are(a)),
    }
    match paused {
        0 => {}
        1 => line += " 1 is paused, so checks don’t look at it.",
        n => line += &format!(" {n} are paused, so checks don’t look at them."),
    }
    line
}

/// How much of the library a check covers
fn checked_line(total: usize, out: usize, missing: usize) -> String {
    let mut line = match total - out - missing {
        n if n == total => format!("All {total} series are checked"),
        n => format!("{n} of {total} series are checked"),
    };
    if out > 0 {
        line += &format!(", {out} left out");
    }
    line += ".";
    match missing {
        0 => {}
        1 => line += " 1 needs an extension that isn’t installed.",
        n => line += &format!(" {n} need an extension that isn’t installed."),
    }
    line
}

/// A title over a quieter line, taking the room its controls leave.
fn label(title: impl Into<SharedString>, note: impl Into<SharedString>) -> gpui::Div {
    let note: SharedString = note.into();
    div()
        .flex_1()
        .min_w(u(120.))
        .flex()
        .flex_col()
        .gap(u(4.))
        .child(div().text_size(u(14.)).font_weight(FontWeight::SEMIBOLD).child(title.into()))
        .when(!note.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(MUTED)).child(note)))
}

fn row(title: &'static str, note: impl Into<SharedString>, controls: gpui::Div) -> gpui::Div {
    labelled_row(label(title, note), controls)
}

/// Controls drop below the text, then wrap, when space is short.
fn labelled_row(text: gpui::Div, controls: gpui::Div) -> gpui::Div {
    let controls = controls.flex_none().max_w_full().flex().flex_wrap().gap(u(6.));
    div().w_full().py(u(14.)).flex().flex_wrap().items_center().gap_4().child(text.min_w(u(240.))).child(controls)
}

/// A bordered box with a line between its rows.
fn card(rows: Vec<AnyElement>) -> gpui::Div {
    crate::theme::group(div().w_full().rounded(u(10.))).children(
        rows.into_iter().enumerate().map(|(i, row)| div().w_full().px(u(16.)).when(i > 0, |d| d.border_t_1().border_color(rgb(BORDER))).child(row)),
    )
}

/// A card under its own heading.
fn section(title: &'static str, note: &'static str, body: gpui::Div) -> gpui::Div {
    let head = div()
        .flex()
        .flex_col()
        .gap(u(2.))
        .child(div().text_size(u(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
        .when(!note.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(MUTED)).child(note)));
    div().w_full().flex().flex_col().gap(u(10.)).child(head).child(body)
}

fn tile(icon: &'static str, size: f32) -> gpui::Div {
    let icon = gpui::svg().path(icon).size(u(size)).text_color(rgb(MUTED));
    div().flex_none().size(u(34.)).rounded(u(8.)).bg(rgb(crate::theme::INSET)).flex().items_center().justify_center().child(icon)
}

/// A small drawing of the app in this theme
fn theme_tile(t: &'static crate::theme::Theme, floating: bool, on: bool) -> Stateful<gpui::Div> {
    use crate::theme::{ACCENT_TEXT, BAR, BG, FAINT, LINE, NAV, PANEL_BG, RULE, SEL, SURFACE, TEXT};
    let colors = t.colors(floating);
    let c = move |name: u32| gpui::rgb(colors[name as usize]);
    let line = move |w: f32, name: u32| div().w(u(w)).h(u(4.)).rounded(u(2.)).bg(c(name));
    let cover = move |i: usize| {
        let bar = div().absolute().bottom_0().left_0().w(u(14.)).h(u(3.)).bg(c(BAR));
        div().relative().flex_1().h(u(38.)).rounded(u(3.)).border_1().border_color(c(LINE)).bg(c(SURFACE)).when(i == 0, |d| d.child(bar))
    };
    let side = div()
        .flex_none()
        .w(u(38.))
        .p(u(6.))
        .flex()
        .flex_col()
        .gap(u(6.))
        .bg(c(PANEL_BG))
        .map(|d| if floating { d.m(u(5.)).mr_0().rounded(u(5.)) } else { d.rounded_l(u(6.)).border_r_1().border_color(c(RULE)) })
        .child(line(10., ACCENT_TEXT))
        .child(div().h(u(9.)).rounded(u(3.)).bg(c(NAV)))
        .child(line(20., FAINT))
        .child(line(16., FAINT));
    let page = div()
        .flex_1()
        .min_w_0()
        .p(u(9.))
        .flex()
        .flex_col()
        .gap(u(7.))
        .child(div().flex().items_center().justify_between().child(line(34., TEXT)).child(div().w(u(18.)).h(u(8.)).rounded(u(4.)).bg(c(SEL))))
        .child(div().flex().gap(u(6.)).children((0..3).map(cover)));
    div()
        .id(t.id)
        .p(u(4.))
        .rounded(u(12.))
        .border_2()
        .border_color(if on { rgb(crate::ACCENT) } else { gpui::rgba(0) })
        .cursor_pointer()
        .when(!on, |d| d.hover(|s| s.border_color(rgb(LINE))))
        .child(div().w_full().h(u(88.)).rounded(u(7.)).overflow_hidden().border_1().border_color(rgb(LINE)).bg(c(BG)).flex().child(side).child(page))
        .child(
            div()
                .pt(u(6.))
                .pb(u(2.))
                .flex()
                .items_center()
                .justify_center()
                .gap(u(6.))
                .text_size(u(13.))
                .when(on, |d| d.font_weight(FontWeight::SEMIBOLD).child(crate::check(13., crate::ACCENT_TEXT)))
                .child(t.name),
        )
}

/// A dot and a few words saying where things stand.
fn status(text: impl Into<SharedString>, dot: u32) -> gpui::Div {
    div()
        .min_w_0()
        .max_w(u(320.))
        .h(u(24.))
        .px(u(10.))
        .rounded(u(12.))
        .border_1()
        .border_color(rgb(LINE))
        .flex()
        .items_center()
        .gap(u(6.))
        .text_size(u(12.))
        .text_color(rgb(MUTED))
        .child(div().flex_none().size(u(6.)).rounded(u(3.)).bg(rgb(dot)))
        .child(div().min_w_0().truncate().child(text.into()))
}

/// A squared-off button for doing something, unlike the round ones that pick a value.
fn action(id: impl Into<gpui::ElementId>, icon: &'static str, text: &'static str, filled: bool) -> Stateful<gpui::Div> {
    let ink = if filled { crate::theme::ON_ACCENT } else { TEXT };
    div()
        .id(id)
        .flex_none()
        .h(u(34.))
        .px(u(14.))
        .rounded(u(8.))
        .flex()
        .items_center()
        .gap(u(8.))
        .border_1()
        .text_size(u(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(ink))
        .cursor_pointer()
        .map(|d| match filled {
            true => d.bg(rgb(ACCENT)).border_color(rgb(ACCENT)).hover(|s| s.bg(rgb(ACCENT_TEXT))),
            false => d.bg(rgb(crate::theme::INSET)).border_color(rgb(LINE)).hover(|s| s.bg(rgb(HOVER))),
        })
        .when(!icon.is_empty(), |d| d.child(gpui::svg().path(icon).flex_none().size(u(15.)).text_color(rgb(ink))))
        .child(text)
}

/// A number with a minus and a plus. Faded when unused.
fn stepper(id: &'static str, n: u32, max: u32, faded: bool, set: impl Fn(u32, &mut gpui::App) + Clone + 'static) -> gpui::Div {
    let side = |i: usize, icon: &'static str, to: u32| {
        let set = set.clone();
        let ends = !faded && !(1..=max).contains(&to);
        div()
            .id((id, i))
            .w(u(34.))
            .h_full()
            .rounded(u(15.))
            .flex()
            .items_center()
            .justify_center()
            .child(gpui::svg().path(icon).size(u(14.)).text_color(rgb(MUTED)))
            .when(ends, |d| d.opacity(0.35))
            .when(!ends, |d| d.cursor_pointer().hover(|s| s.bg(rgb(HOVER))).on_click(move |_, _, cx| set(if faded { n } else { to }, cx)))
    };
    div()
        .h(u(30.))
        .rounded(u(15.))
        .flex()
        .items_center()
        .map(crate::theme::outline)
        .when(faded, |d| d.opacity(0.45))
        .child(side(0, "icons/minus.svg", n.saturating_sub(1)))
        .child(div().w(u(28.)).flex().justify_center().text_size(u(13.)).font_weight(FontWeight::SEMIBOLD).child(n.to_string()))
        .child(side(1, "icons/plus.svg", n + 1))
}

/// Saves a download setting and applies it to the queue straight away.
fn set_downloads(store: &Entity<Store>, cx: &mut gpui::App, f: impl FnOnce(&mut crate::store::Prefs)) {
    store.update(cx, |s, cx| s.edit_prefs(cx, f));
    let prefs = store.read(cx).prefs();
    crate::downloads::apply(&prefs.download_dir, prefs.download_format);
    crate::downloads::set_limits(prefs.download_sources, prefs.download_pages);
    crate::downloads::get(cx).update(cx, |d, cx| d.next(cx));
}

/// A checkbox row. A nested one is a compact line with its note beside the title. A locked one shows its state greyed out and can't be changed.
fn checkbox(id: impl Into<gpui::ElementId>, title: impl Into<gpui::SharedString>, note: &'static str, on: bool, locked: bool, nested: bool) -> gpui::Stateful<gpui::Div> {
    let line = u(22.);
    let title: gpui::SharedString = title.into();
    div()
        .id(id)
        .py(u(if nested { 5. } else { 6. }))
        .flex()
        .items_start()
        .gap(u(12.))
        .when(locked, |d| d.opacity(0.45))
        .when(!locked, |d| d.cursor_pointer())
        .child(
            div().flex_none().h(line).flex().items_center().child(
                div()
                    .size(u(18.))
                    .rounded(u(5.))
                    .border_1()
                    .border_color(rgb(if on { crate::ACCENT } else { MUTED }))
                    .when(on, |d| d.bg(rgb(crate::ACCENT)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |d| d.child(crate::check(13., crate::theme::ON_ACCENT))),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(u(1.))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(u(10.))
                        .line_height(line)
                        .child(div().text_size(u(if nested { 14. } else { 15. })).font_weight(if nested { FontWeight::MEDIUM } else { FontWeight::SEMIBOLD }).child(title))
                        .when(nested && !note.is_empty(), |d| d.child(div().min_w_0().truncate().text_size(u(12.5)).text_color(rgb(FAINT)).child(note))),
                )
                .when(!nested && !note.is_empty(), |d| d.child(div().text_size(u(13.)).text_color(rgb(MUTED)).child(note))),
        )
}

#[cfg(test)]
#[test]
fn the_downloads_line_counts_every_exception() {
    assert_eq!(downloads_line(9, 9, 0, 0, 0), "All 9 series download new chapters.");
    assert_eq!(downloads_line(9, 5, 2, 1, 0), "5 of 9 series download new chapters. 2 are set to Always and 1 to Never.");
    assert_eq!(downloads_line(9, 1, 1, 0, 1), "1 of 9 series download new chapters. 1 is set to Always. 1 is paused, so checks don’t look at it.");
}
