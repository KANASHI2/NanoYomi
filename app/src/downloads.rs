//! Chapters saved for reading offline, laid out like Mihon's so the folders mean the same in both apps:
//! `<downloads>/<Source (LANG)>/<Series title>/<scanlator>_<chapter>/001.jpg`.
//! Chapters download into `<name>_tmp` and get renamed when done, so a half-finished one never looks complete.

use crate::Source;
use async_lock::Semaphore;
use futures::{StreamExt, future::Either, stream::FuturesUnordered};
use gpui::{App, AppContext, AsyncApp, Context, Entity, Global};
use serde_json::{Value, json};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

static DEFAULT: OnceLock<PathBuf> = OnceLock::new();
static DIR: RwLock<Option<PathBuf>> = RwLock::new(None);
static CBZ: AtomicBool = AtomicBool::new(false);
static DISK_GEN: AtomicU64 = AtomicU64::new(0);
/// Mihon's defaults
pub const DEFAULT_SOURCES: u32 = 5;
pub const DEFAULT_PAGES: u32 = 5;
static SOURCES: AtomicU32 = AtomicU32::new(DEFAULT_SOURCES);
static PAGES: AtomicU32 = AtomicU32::new(DEFAULT_PAGES);
const TMP: &str = "_tmp";
const SIDECAR: &str = "nano.json";

/// How a finished chapter is stored: a folder of page images, or one CBZ archive.
#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Pages,
    Cbz,
}
/// Mihon's limit, less room for its optional hash suffix and ".cbz".
const MAX_NAME_BYTES: usize = 240 - 11;

pub fn set_dir(dir: PathBuf) {
    let _ = DEFAULT.set(dir.clone());
    *DIR.write().unwrap() = Some(dir);
}

pub fn default_dir() -> Option<PathBuf> {
    DEFAULT.get().cloned()
}

/// Applies the saved settings. An empty folder means the default one.
pub fn apply(folder: &str, format: Format) {
    *DIR.write().unwrap() = if folder.is_empty() { default_dir() } else { Some(crate::portable::resolve(folder)) };
    CBZ.store(format == Format::Cbz, Ordering::Relaxed);
    DISK_GEN.fetch_add(1, Ordering::Relaxed);
}

/// 0 sources means no limit.
pub fn set_limits(sources: Option<u32>, pages: Option<u32>) {
    SOURCES.store(sources_limit(sources), Ordering::Relaxed);
    PAGES.store(pages.unwrap_or(DEFAULT_PAGES).max(1), Ordering::Relaxed);
}

fn sources_limit(chosen: Option<u32>) -> u32 {
    match chosen.unwrap_or(DEFAULT_SOURCES) {
        0 => u32::MAX,
        n => n,
    }
}

/// Goes up when the chapters on disk may have changed.
pub fn disk_gen() -> u64 {
    DISK_GEN.load(Ordering::Relaxed)
}

pub fn dir() -> Option<PathBuf> {
    DIR.read().unwrap().clone()
}

/// Mihon's `DiskUtil.buildValidFilename`: no FAT-invalid characters, no leading or trailing dots and spaces.
pub fn valid_name(name: &str, max_bytes: usize) -> String {
    let name = name.trim_matches(|c| c == '.' || c == ' ');
    if name.is_empty() {
        return "(invalid)".into();
    }
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let bad = c <= '\u{1f}' || c == '\u{7f}' || matches!(c, '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|');
        let c = if bad { '_' } else { c };
        if out.len() + c.len_utf8() > max_bytes {
            break;
        }
        out.push(c);
    }
    out
}

/// "Name (LANG)", like Mihon's `HttpSource.toString`. A removed extension's language is unknown, so its folder is found by name.
fn source_dir(source: &Source) -> Option<PathBuf> {
    let root = dir()?;
    if !source.lang.is_empty() {
        return Some(root.join(valid_name(&format!("{} ({})", source.name, source.lang.to_uppercase()), 240)));
    }
    let prefix = format!("{} (", valid_name(&source.name, 240));
    std::fs::read_dir(&root).ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix)))
}

pub fn series_dir(source: &Source, title: &str) -> Option<PathBuf> {
    Some(source_dir(source)?.join(valid_name(title, 240)))
}

/// Mihon's chapter folder name: "scanlator_name", or just the name.
pub fn chapter_name(chapter: &Value) -> String {
    let name = chapter["name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or("Chapter");
    match chapter["scanlator"].as_str().filter(|s| !s.trim().is_empty()) {
        Some(group) => valid_name(&format!("{group}_{name}"), MAX_NAME_BYTES),
        None => valid_name(name, MAX_NAME_BYTES),
    }
}

/// Finished chapters in a series folder, by name: a folder of pages or a `.cbz` archive.
fn chapter_names(dir: &Path) -> HashSet<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return HashSet::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = e.file_name().into_string().ok()?;
            if path.is_dir() {
                return (!name.ends_with(TMP)).then_some(name);
            }
            is_archive(&path).then(|| path.file_stem()?.to_str().map(str::to_string))?
        })
        .collect()
}

pub fn is_archive(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "cbz" | "zip"))
}

/// The finished chapters of a series, by name.
pub fn downloaded(source: &Source, title: &str) -> HashSet<String> {
    series_dir(source, title).map(|d| chapter_names(&d)).unwrap_or_default()
}

/// A downloaded chapter's page files in reading order, if it's downloaded.
pub fn local_pages(source: &Source, title: &str, chapter: &Value) -> Option<Vec<PathBuf>> {
    let series = series_dir(source, title)?;
    let name = chapter_name(chapter);
    let dir = series.join(&name);
    if !dir.is_dir() {
        let archive = ["cbz", "zip"].iter().map(|e| series.join(format!("{name}.{e}"))).find(|p| p.is_file())?;
        return extract(&archive);
    }
    images_in(&dir)
}

pub fn images_in(dir: &Path) -> Option<Vec<PathBuf>> {
    let mut pages: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| is_image(p)).collect();
    pages.sort_by(|a, b| natural(&a.to_string_lossy(), &b.to_string_lossy()));
    (!pages.is_empty()).then_some(pages)
}

/// Case-blind order that reads digit runs as numbers, so 2 comes before 10
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |s: &str| -> Vec<(u8, usize, Vec<u8>)> {
        let lower = s.to_lowercase();
        let runs = lower.as_bytes().chunk_by(|a, b| a.is_ascii_digit() && b.is_ascii_digit());
        runs.map(|run| {
            if !run[0].is_ascii_digit() {
                return (run[0], 0, vec![]);
            }
            let digits: Vec<u8> = run.iter().copied().skip_while(|&d| d == b'0').collect();
            (b'0', digits.len(), digits)
        })
        .collect()
    };
    key(a).cmp(&key(b)).then_with(|| a.cmp(b))
}

pub fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif" | "jxl" | "heif"))
}

fn extract_root() -> PathBuf {
    // A portable copy leaves no unpacked pages behind on the computer it visits
    crate::portable::data().map_or_else(std::env::temp_dir, |d| d.join("tmp")).join("nano-cbz")
}

/// Unpacks an archive's pages to a scratch folder, since pages are read from files. Cleared at launch.
fn extract(archive: &Path) -> Option<Vec<PathBuf>> {
    use std::hash::{Hash, Hasher};
    let meta = archive.metadata().ok()?;
    let mut hash = std::hash::DefaultHasher::new();
    (archive, meta.len(), meta.modified().ok()).hash(&mut hash);
    let out = extract_root().join(format!("{:016x}", hash.finish()));
    if let Some(pages) = images_in(&out) {
        return Some(pages);
    }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).ok()?).ok()?;
    let mut entries: Vec<(String, usize)> = (0..zip.len())
        .filter_map(|i| {
            let file = zip.by_index(i).ok()?;
            (!file.is_dir() && is_image(Path::new(file.name()))).then(|| (file.name().to_string(), i))
        })
        .collect();
    entries.sort_by(|a, b| natural(&a.0, &b.0));
    let part = out.with_extension("part");
    let _ = std::fs::remove_dir_all(&part);
    std::fs::create_dir_all(&part).ok()?;
    for (n, (name, i)) in entries.iter().enumerate() {
        let ext = Path::new(name).extension()?.to_str()?;
        let mut file = std::fs::File::create(part.join(format!("{n:05}.{ext}"))).ok()?;
        std::io::copy(&mut zip.by_index(*i).ok()?, &mut file).ok()?;
    }
    std::fs::rename(&part, &out).ok()?;
    images_in(&out)
}

/// Packs a chapter's pages into an archive. Images are already compressed, so they're stored as they are.
fn pack(pages: &Path, archive: &Path) -> Result<(), String> {
    let files = images_in(pages).ok_or("no pages to pack")?;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(archive).map_err(|e| e.to_string())?);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for path in files {
        zip.start_file(path.file_name().and_then(|n| n.to_str()).unwrap_or("page"), options).map_err(|e| e.to_string())?;
        std::io::copy(&mut std::fs::File::open(&path).map_err(|e| e.to_string())?, &mut zip).map_err(|e| e.to_string())?;
    }
    zip.finish().map(drop).map_err(|e| e.to_string())
}

pub fn delete(source: &Source, title: &str, chapter: &Value) {
    if let Some(dir) = series_dir(source, title) {
        let name = chapter_name(chapter);
        let _ = std::fs::remove_dir_all(dir.join(&name));
        let _ = std::fs::remove_dir_all(dir.join(format!("{name}{TMP}")));
        let _ = std::fs::remove_file(dir.join(format!("{name}.cbz")));
        let _ = std::fs::remove_file(dir.join(format!("{name}.zip")));
    }
    DISK_GEN.fetch_add(1, Ordering::Relaxed);
}

/// A series with chapters on disk, as found by `scan`.
pub struct Found {
    /// The series folder
    pub dir: PathBuf,
    pub source_dir: String,
    pub title: String,
    pub names: HashSet<String>,
    /// The series details and chapters saved beside the files when they were downloaded.
    pub saved: Value,
}

/// Every series in the downloads folder that has a finished chapter, by title.
pub fn scan() -> Vec<Found> {
    let Some(root) = dir() else { return vec![] };
    let subdirs = |p: &Path| -> Vec<PathBuf> { std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect() };
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
    let mut found: Vec<Found> = subdirs(&root)
        .into_iter()
        .flat_map(|source| subdirs(&source).into_iter().map(move |series| (source.clone(), series)))
        .filter_map(|(source, series)| {
            let names = chapter_names(&series);
            let saved: Value = std::fs::read(series.join(SIDECAR)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            (!names.is_empty()).then(|| Found { dir: series.clone(), source_dir: name(&source), title: saved["manga"]["title"].as_str().map_or_else(|| name(&series), str::to_string), names, saved })
        })
        .collect();
    found.sort_by_key(|f| f.title.to_lowercase());
    found
}

/// Keeps the series' details and its downloaded chapters next to the files, so they can be browsed without the extension.
fn remember(job: &Job) {
    let Some(dir) = series_dir(&job.source, &job.title) else { return };
    let path = dir.join(SIDECAR);
    let mut saved: Value = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
    saved["manga"] = job.manga.clone();
    let chapters = saved["chapters"].as_array().cloned().unwrap_or_default();
    let mut chapters: Vec<Value> = chapters.into_iter().filter(|c| c["url"] != job.chapter["url"]).collect();
    chapters.push(job.chapter.clone());
    saved["chapters"] = Value::Array(chapters);
    let _ = std::fs::write(path, saved.to_string());
}

/// Clears the unpacked archives left by the last run.
pub fn clear_scratch() {
    let _ = std::fs::remove_dir_all(extract_root());
}

#[derive(Clone)]
pub struct Job {
    pub source: Source,
    pub title: String,
    pub manga: Value,
    pub chapter: Value,
}

impl Job {
    pub fn url(&self) -> String {
        self.chapter["url"].as_str().unwrap_or_default().to_string()
    }
}

#[derive(Clone, PartialEq)]
pub enum State {
    Queued,
    /// Pages done out of the total.
    Running(usize, usize),
    Failed(String),
}

/// A chapter being downloaded.
struct Running {
    url: String,
    source: String,
    folder: Option<PathBuf>,
    /// Some of its pages are still waiting for a slot
    starting: bool,
}

/// Chapters of one source overlap as in Mihon.
fn can_start(running: &[Running], source: &str, limit: usize) -> bool {
    let sources: HashSet<&str> = running.iter().map(|r| r.source.as_str()).collect();
    if sources.contains(source) { !running.iter().any(|r| r.source == source && r.starting) } else { sources.len() < limit }
}

/// The download queue. Each source has its own page slots.
pub struct Downloads {
    /// Held here so the position survives the reader covering this screen
    scroll: gpui::ScrollHandle,
    pub queue: VecDeque<Job>,
    pub states: HashMap<String, State>,
    pub completed_gen: u64,
    pub last_completed: Option<(String, String, String)>,
    /// These sit at the front of the queue
    running: Vec<Running>,
    slots: HashMap<String, (usize, Arc<Semaphore>)>,
    /// Running chapters that were cancelled.
    cancelled: HashSet<String>,
}

struct Shared(Entity<Downloads>);
impl Global for Shared {}

pub fn init(cx: &mut App) {
    clear_scratch();
    let entity = cx.new(|_| Downloads { scroll: Default::default(), queue: VecDeque::new(), states: HashMap::new(), completed_gen: 0, last_completed: None, running: vec![], slots: HashMap::new(), cancelled: HashSet::new() });
    cx.set_global(Shared(entity));
}

pub fn get(cx: &App) -> Entity<Downloads> {
    cx.global::<Shared>().0.clone()
}

impl Downloads {
    pub fn touches_series(&self, source_id: &str, title: &str) -> bool {
        self.queue.iter().any(|j| j.source.id == source_id && j.title == title)
    }
    pub fn enqueue(&mut self, jobs: Vec<Job>, cx: &mut Context<Self>) {
        let mut waiting: HashSet<String> = self.queue.iter().map(Job::url).collect();
        for job in jobs {
            let url = job.url();
            if !waiting.insert(url.clone()) {
                continue;
            }
            self.states.insert(url, State::Queued);
            self.queue.push_back(job);
        }
        cx.notify();
        self.next(cx);
    }

    pub fn cancel(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.queue.iter().position(|j| j.url() == url) {
            if self.running.iter().any(|r| r.url == url) {
                self.cancelled.insert(url.to_string());
            } else {
                self.queue.remove(i);
            }
        }
        self.states.remove(url);
        cx.notify();
    }

    pub fn cancel_all(&mut self, cx: &mut Context<Self>) {
        let urls: Vec<String> = self.queue.iter().map(Job::url).collect();
        for url in urls {
            self.cancel(&url, cx);
        }
    }

    /// Puts failed chapters back in line.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        for job in &self.queue {
            if matches!(self.states.get(&job.url()), Some(State::Failed(_))) {
                self.states.insert(job.url(), State::Queued);
            }
        }
        cx.notify();
        self.next(cx);
    }

    /// The first waiting chapter that may start now.
    fn ready(&self) -> Option<(usize, Running)> {
        let limit = SOURCES.load(Ordering::Relaxed) as usize;
        self.queue.iter().enumerate().skip(self.running.len()).find_map(|(i, job)| {
            let url = job.url();
            if !can_start(&self.running, &job.source.id, limit) || self.states.get(&url) != Some(&State::Queued) {
                return None;
            }
            // Two chapters with one name would mix their pages
            let folder = series_dir(&job.source, &job.title).map(|d| d.join(chapter_name(&job.chapter)));
            (!self.running.iter().any(|r| r.folder == folder)).then(|| (i, Running { url, source: job.source.id.clone(), folder, starting: true }))
        })
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        while let Some((i, running)) = self.ready() {
            self.start(i, running, cx);
        }
    }

    fn start(&mut self, i: usize, running: Running, cx: &mut Context<Self>) {
        let Some(job) = self.queue.remove(i) else { return };
        self.queue.insert(self.running.len(), job.clone());
        self.running.push(running);
        let limit = PAGES.load(Ordering::Relaxed) as usize;
        let slots = self.slots.entry(job.source.id.clone()).or_insert_with(|| (limit, Arc::new(Semaphore::new(limit))));
        // A changed limit applies from the next chapter
        if slots.0 != limit {
            *slots = (limit, Arc::new(Semaphore::new(limit)));
        }
        let slots = slots.1.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let url = job.url();
            let result = download(&job, &slots, &this, cx).await;
            let _ = this.update(cx, |this, cx| {
                this.running.retain(|r| r.url != url);
                let cancelled = this.cancelled.remove(&url);
                match result {
                    Ok(()) => {
                        this.queue.retain(|j| j.url() != url);
                        this.states.remove(&url);
                        this.completed_gen += 1;
                        DISK_GEN.fetch_add(1, Ordering::Relaxed);
                        this.last_completed = Some((job.source.id.clone(), job.title.clone(), chapter_name(&job.chapter)));
                    }
                    Err(_) if cancelled => {
                        this.queue.retain(|j| j.url() != url);
                        delete(&job.source, &job.title, &job.chapter);
                    }
                    Err(e) => {
                        // Failed ones go to the back so the rest keep going.
                        if let Some(i) = this.queue.iter().position(|j| j.url() == url) {
                            let job = this.queue.remove(i).unwrap();
                            this.queue.push_back(job);
                        }
                        this.states.insert(url, State::Failed(e));
                    }
                }
                cx.notify();
                this.next(cx);
            });
        })
        .detach();
    }
}

/// Runs each page once it gets a slot, until one fails.
async fn in_slots<F: Future<Output = Result<(), String>>>(slots: &Arc<Semaphore>, pages: impl Iterator<Item = F>, stop: impl Fn() -> bool, started: impl FnOnce()) -> Result<(), String> {
    let mut active = FuturesUnordered::new();
    let mut result = Ok(());
    'pages: for page in pages {
        let mut slot = std::pin::pin!(slots.acquire_arc());
        let slot = loop {
            if active.is_empty() {
                break slot.await;
            }
            match futures::future::select(slot.as_mut(), active.next()).await {
                Either::Left((slot, _)) => break slot,
                Either::Right((Some(Err(e)), _)) => {
                    result = Err(e);
                    break 'pages;
                }
                Either::Right(_) => {}
            }
        };
        if stop() {
            break;
        }
        active.push(async move {
            let _slot = slot;
            page.await
        });
    }
    started();
    loop {
        // The other pages would each open the check again
        if result.as_ref().is_err_and(|e| e == crate::CHECK_CLOSED) {
            return result;
        }
        match active.next().await {
            Some(page) => result = result.and(page),
            None => return result,
        }
    }
}

async fn save_page(job: &Job, page: &Value, tmp: &Path, stem: &str, cx: &mut AsyncApp) -> Result<(), String> {
    let bytes = match crate::page_cache::get(&page.to_string()) {
        Some(bytes) => bytes,
        None => {
            let path = job.source.call(cx, "download", json!({ "page": page })).await?;
            let path = PathBuf::from(path.as_str().ok_or("no file from host")?);
            cx.background_executor()
                .spawn(async move {
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string());
                    let _ = std::fs::remove_file(&path);
                    bytes
                })
                .await?
        }
    };
    let ext = image::guess_format(&bytes).ok().and_then(|f| f.extensions_str().first().copied()).ok_or("A page isn't an image")?;
    let file = tmp.join(format!("{stem}.{ext}"));
    cx.background_executor().spawn(async move { std::fs::write(file, bytes) }).await.map_err(|e| e.to_string())
}

async fn download(job: &Job, slots: &Arc<Semaphore>, this: &gpui::WeakEntity<Downloads>, cx: &mut AsyncApp) -> Result<(), String> {
    let dir = series_dir(&job.source, &job.title).ok_or("No downloads folder")?;
    let name = chapter_name(&job.chapter);
    let done = dir.join(&name);
    if done.is_dir() || chapter_names(&dir).contains(&name) {
        return Ok(());
    }
    let tmp = dir.join(format!("{name}{TMP}"));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let pages = job.source.call(cx, "pages", json!({ "chapter": job.chapter })).await?;
    let pages = pages.as_array().cloned().unwrap_or_default();
    if pages.is_empty() {
        return Err("This chapter has no pages".into());
    }
    let digits = pages.len().to_string().len().max(3);
    let url = job.url();
    // A retry keeps the pages it already has.
    let have: HashSet<String> = std::fs::read_dir(&tmp).ok().into_iter().flatten().flatten().filter_map(|e| Some(e.path().file_stem()?.to_str()?.to_string())).collect();
    let total = pages.len();
    let missing: Vec<(String, Value)> = pages.into_iter().enumerate().map(|(i, page)| (format!("{:0digits$}", i + 1), page)).filter(|(stem, _)| !have.contains(stem)).collect();
    let done_pages = std::cell::Cell::new(total - missing.len());
    let app = cx.clone();
    let cancelled = || this.read_with(&app, |d, _| d.cancelled.contains(&url)).unwrap_or(true);
    let jobs = missing.into_iter().map(|(stem, page)| {
        let (mut cx, tmp, url, done_pages, cancelled) = (app.clone(), &tmp, &url, &done_pages, &cancelled);
        async move {
            save_page(job, &page, tmp, &stem, &mut cx).await?;
            done_pages.set(done_pages.get() + 1);
            if !cancelled() {
                let _ = this.update(&mut cx, |d, cx| {
                    d.states.insert(url.clone(), State::Running(done_pages.get(), total));
                    cx.notify();
                });
            }
            Ok(())
        }
    });
    let started = || {
        let _ = this.update(&mut app.clone(), |d, cx| {
            if let Some(r) = d.running.iter_mut().find(|r| r.url == url) {
                r.starting = false;
            }
            d.next(cx);
        });
    };
    in_slots(slots, jobs, cancelled, started).await?;
    if cancelled() {
        return Err("Cancelled".into());
    }
    if CBZ.load(Ordering::Relaxed) {
        let (part, archive) = (dir.join(format!("{name}.cbz.part")), dir.join(format!("{name}.cbz")));
        let tmp = tmp.clone();
        cx.background_executor()
            .spawn(async move {
                pack(&tmp, &part)?;
                std::fs::rename(&part, &archive).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_dir_all(&tmp);
                Ok::<_, String>(())
            })
            .await?;
    } else {
        std::fs::rename(&tmp, &done).map_err(|e| e.to_string())?;
    }
    remember(job);
    Ok(())
}

impl gpui::Render for Downloads {
    fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        use crate::theme::rgb;
        use crate::{FAINT, LINE, MUTED, RULE, heading, u};
        use gpui::{InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, relative};
        let failed = self.states.values().filter(|s| matches!(s, State::Failed(_))).count();
        let note = match (self.queue.len(), failed) {
            (0, _) => "nothing queued".to_string(),
            (n, 0) => format!("{n} in queue"),
            (n, f) => format!("{n} in queue · {f} failed"),
        };
        let button = |id: &'static str, label: &'static str| {
            div().id(id).h(u(32.)).px(u(14.)).rounded(u(16.)).border_1().border_color(rgb(LINE)).flex().items_center().text_size(u(13.)).text_color(rgb(MUTED)).cursor_pointer().hover(|s| s.bg(rgb(crate::HOVER)).text_color(rgb(crate::TEXT))).child(label)
        };
        let rows = self.queue.iter().enumerate().map(|(i, job)| {
            let url = job.url();
            let (text, fraction, color) = match self.states.get(&url) {
                // Cancelled, with its last pages still coming in
                None => ("Stopping".to_string(), 0., FAINT),
                Some(State::Queued) => ("Waiting".to_string(), 0., FAINT),
                Some(State::Running(d, n)) => (format!("{d} of {n} pages"), *d as f32 / (*n).max(1) as f32, MUTED),
                Some(State::Failed(e)) => (e.clone(), 0., crate::theme::BAD),
            };
            div()
                .py(u(12.))
                .flex()
                .items_center()
                .gap_4()
                .border_b_1()
                .border_color(rgb(RULE))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(u(6.))
                        .child(div().flex().items_baseline().gap_3().child(div().flex_none().font_weight(gpui::FontWeight::SEMIBOLD).child(job.title.clone())).child(div().min_w_0().truncate().text_color(rgb(MUTED)).child(job.chapter["name"].as_str().unwrap_or("Chapter").to_string())))
                        .child(div().h(u(3.)).rounded(u(2.)).bg(rgb(crate::theme::TRACK)).child(div().h_full().rounded(u(2.)).w(relative(fraction)).bg(rgb(crate::theme::BAR))))
                        .child(div().truncate().font_family(crate::fonts::mono()).text_size(u(11.)).text_color(rgb(color)).child(text)),
                )
                .child(button("cancel", "Cancel").id(("cancel", i)).on_click(cx.listener(move |this, _, _, cx| this.cancel(&url, cx))))
        });
        let empty = self.queue.is_empty();
        let page = div()
            .id("downloads")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(u(40.))
            .pt(u(32.))
            .pb(u(40.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_3()
                    .child(div().flex_1().child(heading("Downloads", note)))
                    .when(failed > 0, |d| d.child(button("retry", "Retry failed").on_click(cx.listener(|this, _, _, cx| this.retry(cx)))))
                    .when(!empty, |d| d.child(button("cancel-all", "Cancel all").on_click(cx.listener(|this, _, _, cx| this.cancel_all(cx)))))
                    .child(button("open-folder", "Open folder").on_click(|_, _, cx| {
                        if let Some(dir) = dir() {
                            let _ = std::fs::create_dir_all(&dir);
                            cx.open_with_system(&dir);
                        }
                    })),
            )
            .child(div().pt(u(20.)).children(rows))
            .when(empty, |d| {
                d.child(div().pt(u(8.)).text_color(rgb(MUTED)).child("Download chapters from a series' page: right-click a chapter, or use Download unread. They're kept in Mihon's folder layout."))
            });
        div().size_full().child(page).child(crate::scrollbar(self.scroll.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_mihons() {
        assert_eq!(valid_name(" ..Re:Zero? / Part 2.. ", 240), "Re_Zero_ _ Part 2");
        assert_eq!(valid_name("...", 240), "(invalid)");
        assert_eq!(valid_name("ééé", 4), "éé");
        assert_eq!(chapter_name(&json!({ "name": "Ch. 1", "scanlator": "Team" })), "Team_Ch. 1");
        assert_eq!(chapter_name(&json!({ "name": "Ch. 1", "scanlator": "" })), "Ch. 1");
        assert_eq!(chapter_name(&json!({ "name": " " })), "Chapter");
    }

    #[test]
    fn a_source_overlaps_chapters_once_their_pages_started() {
        let run = |source: &str, starting| Running { url: String::new(), source: source.into(), folder: None, starting };
        assert!(can_start(&[], "a", 1));
        assert!(!can_start(&[run("a", true)], "a", 5));
        assert!(can_start(&[run("a", false)], "a", 1));
        assert!(!can_start(&[run("a", false), run("a", true)], "a", 5));
        assert!(can_start(&[run("a", true)], "b", 2));
        assert!(!can_start(&[run("a", false)], "b", 1));
        let many: Vec<Running> = (0..50).map(|i| run(&i.to_string(), true)).collect();
        assert!(can_start(&many, "a", sources_limit(Some(0)) as usize));
        assert!(!can_start(&many, "a", sources_limit(None) as usize));
        // Two chapters of one source count as one
        assert!(can_start(&[run("a", false), run("a", true)], "b", 2));
    }

    /// Lets the other pages run.
    async fn turn() {
        let mut waited = false;
        futures::future::poll_fn(|cx| {
            if std::mem::replace(&mut waited, true) {
                return std::task::Poll::Ready(());
            }
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        })
        .await
    }

    /// Gives the result, pages finished and most at once.
    fn run_pages(slots: usize, pages: Vec<Result<(), String>>, stop_after: usize) -> (Result<(), String>, usize, usize) {
        use std::cell::Cell;
        let (now, most, done, started) = (Cell::new(0), Cell::new(0), Cell::new(0), Cell::new(false));
        let jobs = pages.into_iter().map(|result| {
            let (now, most, done) = (&now, &most, &done);
            async move {
                now.set(now.get() + 1);
                most.set(most.get().max(now.get()));
                if result.is_ok() {
                    for _ in 0..3 {
                        turn().await;
                    }
                }
                now.set(now.get() - 1);
                done.set(done.get() + result.is_ok() as usize);
                result
            }
        });
        let slots = Arc::new(Semaphore::new(slots));
        let result = futures::executor::block_on(in_slots(&slots, jobs, || done.get() >= stop_after, || started.set(true)));
        assert!(started.get());
        (result, done.get(), most.get())
    }

    #[test]
    fn pages_share_the_slots() {
        assert_eq!(run_pages(5, vec![Ok(()); 12], 99), (Ok(()), 12, 5));
        assert_eq!(run_pages(1, vec![Ok(()); 4], 99), (Ok(()), 4, 1));
        assert_eq!(run_pages(5, vec![], 99), (Ok(()), 0, 0));
    }

    #[test]
    fn a_failure_or_cancel_stops_new_pages() {
        let mut pages = vec![Ok(()); 20];
        pages[1] = Err("HTTP error 404".to_string());
        // Pages already coming in still finish
        let (result, done, _) = run_pages(3, pages.clone(), 99);
        assert_eq!(result, Err("HTTP error 404".to_string()));
        assert!((1..=3).contains(&done), "{done}");
        // A closed check drops them, so it doesn't open again
        pages[1] = Err(crate::CHECK_CLOSED.to_string());
        assert_eq!(run_pages(3, pages, 99), (Err(crate::CHECK_CLOSED.to_string()), 0, 2));
        let (result, done, _) = run_pages(3, vec![Ok(()); 20], 4);
        assert!(result.is_ok() && (4..=7).contains(&done), "{done}");
    }

    #[test]
    fn archive_round_trips() {
        let root = std::env::temp_dir().join(format!("nano-test-{}", std::process::id()));
        let pages = root.join("pages");
        std::fs::create_dir_all(&pages).unwrap();
        std::fs::write(pages.join("10.jpg"), b"ten").unwrap();
        std::fs::write(pages.join("2.png"), b"two").unwrap();
        let read = |files: Vec<PathBuf>| files.iter().map(|p| std::fs::read(p).unwrap()).collect::<Vec<_>>();
        assert_eq!(read(images_in(&pages).unwrap()), [b"two", b"ten"]);
        let cbz = root.join("Ch. 1.cbz");
        pack(&pages, &cbz).unwrap();
        assert_eq!(chapter_names(&root), HashSet::from(["Ch. 1".to_string(), "pages".to_string()]));
        let out = extract(&cbz).unwrap();
        assert_eq!(read(out), [b"two", b"ten"]);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(extract_root());
    }
}
