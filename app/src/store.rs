//! What Nano remembers between runs, in one JSON file saved a second after each change.

use gpui::Context;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod db;

mod arc_vec {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer, T: Serialize>(v: &Arc<Vec<T>>, s: S) -> Result<S::Ok, S::Error> {
        v.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Arc<Vec<T>>, D::Error> {
        Vec::<T>::deserialize(d).map(Arc::new)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub unread: usize,
    /// Every chapter not read yet, new or not.
    pub not_read: usize,
    pub caught_up: bool,
    pub read_fraction: Option<f32>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Series {
    pub source: String,
    pub source_name: String,
    pub manga: Value,
    pub in_library: bool,
    pub added_at: i64,
    #[serde(with = "arc_vec")]
    pub chapters: Arc<Vec<Value>>,
    pub progress: Option<Progress>,
    /// Hidden scanlators (or languages, on multi-language sources).
    #[serde(default)]
    pub hidden_scanlators: Vec<String>,
    /// Until the user picks, only the main scanlator shows.
    #[serde(default)]
    pub scanlators_chosen: bool,
    #[serde(default)]
    pub sync: Option<crate::sync::Meta>,
    /// Same as `sync`, for the old whole-library file.
    #[serde(default)]
    pub sync1: Option<crate::sync::Meta>,
    /// Chapters marked read (true) or unread (false) by hand, by url. They win over what the progress implies.
    #[serde(default)]
    pub marks: std::collections::BTreeMap<String, bool>,
    /// Bookmarked chapters, by url.
    #[serde(default)]
    pub bookmarks: std::collections::BTreeSet<String>,
    /// The categories it's in, by their `order`, as Mihon's backup does.
    #[serde(default)]
    pub categories: Vec<i64>,
    /// Tracker entries, as Mihon's backup keeps them.
    #[serde(default)]
    pub tracks: Vec<Track>,
    //
    #[serde(default)]
    pub independent_chapters: bool,
    /// Timestamp of the last explicit history clear, so sync does not resurrect older progress.
    #[serde(default)]
    pub history_cleared_at: i64,
    #[serde(default)]
    pub chapter_progress: std::collections::BTreeMap<String, ChapterProgress>,
    /// Local filename inside `<data_dir>/custom_covers/` chosen by the user to replace the series cover.
    #[serde(default)]
    pub custom_cover: Option<String>,
    /// Set by zooming in the reader, over the default
    #[serde(default)]
    pub reader_zoom: Option<f32>,
    /// Always or never download new chapters
    #[serde(default)]
    pub auto_download: Option<bool>,
}

/// A series on a tracker. Mihon's BackupTracking fields, so sync carries them unchanged.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Track {
    /// Mihon's tracker id: 1 MyAnimeList, 2 AniList, 3 Kitsu, 7 MangaUpdates, 11 MangaBaka.
    pub tracker: i64,
    /// AniList's or Kitsu's list entry id. The others have none.
    pub library_id: i64,
    pub media_id: i64,
    pub url: String,
    pub title: String,
    pub last_read: f32,
    pub total: i64,
    /// 0 to 10 on MyAnimeList and MangaUpdates, 2 to 20 on Kitsu, 0 to 100 on AniList and MangaBaka.
    pub score: f32,
    pub status: i64,
    pub started: i64,
    pub finished: i64,
    pub private: bool,
}

/// A library shelf. All fields except id are Mihon's backup fields.
/// Id is used internally but order is sent for backup and syncing.
/// So phones and Nano agree on them through sync.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Category {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    pub order: i64,
    #[serde(default)]
    pub flags: i64,
    #[serde(default)]
    pub uid: i64,
    #[serde(default)]
    pub version: i64,
    /// Seconds, 0 until first sent. Phones drop a new category without it.
    #[serde(default)]
    pub modified: i64,
}

pub(crate) fn category_id_from_order(categories: &[Category], order: i64) -> Option<i64> {
    categories.iter().find(|c| c.order == order).map(|c| c.id)
}

pub(crate) fn category_order_from_id(categories: &[Category], id: i64) -> Option<i64> {
    categories.iter().find(|c| c.id == id).map(|c| c.order)
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Progress {
    pub chapter_url: String,
    pub chapter_name: String,
    pub page: usize,
    pub pages: usize,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub struct ChapterProgress {
    pub page: usize,
    pub pages: usize,
}

impl ChapterProgress {
    pub fn fraction(&self) -> f32 {
        if self.pages == 0 { 0. } else { ((self.page + 1) as f32 / self.pages as f32).min(1.) }
    }

    pub fn partial(&self) -> bool {
        self.pages > 0 && self.page + 1 < self.pages
    }
}

impl Series {
    pub fn new(source: String, source_name: String, manga: Value) -> Self {
        Series {
            source,
            source_name,
            manga,
            in_library: false,
            added_at: 0,
            chapters: Arc::default(),
            progress: None,
            hidden_scanlators: vec![],
            scanlators_chosen: false,
            sync: None,
            sync1: None,
            marks: Default::default(),
            bookmarks: Default::default(),
            categories: vec![],
            tracks: vec![],
            independent_chapters: true,
            history_cleared_at: 0,
            chapter_progress: Default::default(),
            custom_cover: None,
            reader_zoom: None,
            auto_download: None,
        }
    }

    /// In the library, read, or with an unsynced change.
    pub(crate) fn kept(&self) -> bool {
        self.in_library
            || self.progress.is_some()
            || !self.marks.is_empty()
            || !self.bookmarks.is_empty()
            || crate::sync::unsent(self)
            || crate::sync::unsent_v1(self)
    }

    /// Cover-only records are deliberate, but only while their file is still there.
    fn retained(&self) -> bool {
        self.kept() || self.custom_cover.as_deref().is_some_and(crate::covers::has_custom)
    }

    pub fn url(&self) -> &str {
        self.manga["url"].as_str().unwrap_or_default()
    }

    /// Its new address, if the site changed it.
    pub fn site_url(&self) -> Option<&str> {
        self.manga["siteUrl"].as_str()
    }

    pub fn title(&self) -> &str {
        self.manga["title"].as_str().unwrap_or("Untitled")
    }

    pub fn visible(&self) -> Vec<Value> {
        if self.scanlators_chosen {
            visible_chapters(&self.chapters, &self.hidden_scanlators)
        } else {
            default_visible(&self.chapters, self.progress.as_ref().map(|p| p.chapter_url.as_str()), &self.marks)
        }
    }

    /// One group's release of each number, a read one first.
    pub fn counted(&self) -> Vec<Value> {
        if !self.scanlators_chosen {
            return self.visible();
        }
        let shown = |c: &Value| !self.hidden_scanlators.iter().any(|h| h == scanlator(c));
        let numbers: Vec<Option<i64>> = self.chapters.iter().map(number_key).collect();
        let visible: std::collections::HashSet<i64> = self.chapters.iter().zip(&numbers).filter(|(c, _)| shown(c)).filter_map(|(_, n)| *n).collect();
        let newest = visible.iter().max().copied();
        let flags = self.read_flags(&self.chapters);
        let reading = self.progress.as_ref().map(|p| p.chapter_url.as_str());

        // Each group's rank for a number, where the lowest wins
        let mut ranks: std::collections::HashMap<(i64, &str), (bool, bool, bool, usize)> = Default::default();
        for (i, c) in self.chapters.iter().enumerate() {
            // Older numbers only a hidden group has don't count
            let Some(n) = numbers[i].filter(|n| visible.contains(n) || newest.is_none_or(|top| *n > top)) else { continue };
            let rank = ranks.entry((n, scanlator(c))).or_insert((false, !shown(c), true, i));
            // One group can use a number twice, for parts
            rank.0 |= !flags[i];
            rank.2 &= c["url"].as_str() != reading;
        }
        let mut best: std::collections::HashMap<i64, (&str, (bool, bool, bool, usize))> = Default::default();
        for ((n, group), rank) in ranks {
            let top = best.entry(n).or_insert((group, rank));
            if rank < top.1 {
                *top = (group, rank);
            }
        }
        let counts = |(c, n): &(&Value, &Option<i64>)| match n {
            Some(n) => best.get(n).is_some_and(|(group, _)| *group == scanlator(c)),
            None => shown(c),
        };
        self.chapters.iter().zip(&numbers).filter(counts).map(|(c, _)| c.clone()).collect()
    }

    pub fn reading_index(&self) -> Option<usize> {
        let p = self.progress.as_ref()?;
        self.visible().iter().position(|c| c["url"] == p.chapter_url.as_str())
    }

    /// How far through the series you are, from 0 to 1. The current chapter counts by page. Kept to check `stats_of` against.
    #[cfg(test)]
    pub fn read_fraction(&self) -> Option<f32> {
        let p = self.progress.as_ref()?;
        let list = self.counted();
        let total = list.len();
        if total == 0 {
            return None;
        }
        let flags = self.read_flags(&list);
        let read_count = flags.iter().filter(|r| **r).count() as f32;
        let current_partial = match list.iter().position(|c| c["url"] == p.chapter_url.as_str()) {
            Some(i) if !flags[i] && p.pages > 0 => ((p.page + 1) as f32 / p.pages as f32).min(1.),
            _ => 0.,
        };
        Some(((read_count + current_partial) / total as f32).min(1.))
    }

    /// Whether each chapter in `list` (newest first) is read: older than the one being read, finished, or marked by hand.
    pub fn read_flags(&self, list: &[Value]) -> Vec<bool> {
        list.iter()
            .map(|c| self.marks.get(c["url"].as_str().unwrap_or_default()) == Some(&true))
            .collect()
    }
    /// Whether each chapter counts as new: newer than the one being read, or marked unread.
    /// An unstarted series has nothing new, so its whole list isn't a backlog.
    /// Whether each chapter counts as new: explicitly marked unread, or unread and newer than the latest read chapter.
    /// An unstarted series without manual unread marks has nothing new, so its whole list isn't a backlog.
    pub fn new_flags(&self, list: &[Value]) -> Vec<bool> {
        let flags = self.read_flags(list);
        let latest_read = flags.iter().position(|r| *r);
        list.iter()
            .enumerate()
            .map(|(i, c)| {
                let url = c["url"].as_str().unwrap_or_default();
                self.marks.get(url) == Some(&false)
                    || latest_read.is_some_and(|r| i < r && !flags[i])
            })
            .collect()
    }

    #[cfg(test)]
    pub fn caught_up(&self) -> bool {
        let list = self.counted();
        (self.progress.is_some() || !self.marks.is_empty()) && !list.is_empty() && self.read_flags(&list).iter().all(|r| *r)
    }

    pub fn unread(&self) -> usize {
        self.new_flags(&self.counted()).iter().filter(|n| **n).count()
    }

    /// What the library shows for this series.
    pub fn stats(&self) -> Stats {
        self.stats_of(&self.counted())
    }

    /// Single-pass unread, caught-up, and progress fraction over an already-filtered slice.
    pub fn stats_of(&self, list: &[Value]) -> Stats {
        let mark = |c: &Value| self.marks.get(c["url"].as_str().unwrap_or_default()).copied();
        let latest_read = list.iter().position(|c| mark(c) == Some(true));
        let (mut read_count, mut unread) = (0usize, 0usize);
        for (i, c) in list.iter().enumerate() {
            match mark(c) {
                Some(true) => read_count += 1,
                Some(false) => unread += 1,
                None => unread += latest_read.is_some_and(|r| i < r) as usize,
            }
        }
        let caught_up = (self.progress.is_some() || !self.marks.is_empty()) && !list.is_empty() && read_count == list.len();
        let read_fraction = self.progress.as_ref().filter(|_| !list.is_empty()).map(|p| {
            let partial = match list.iter().position(|c| c["url"] == p.chapter_url.as_str()) {
                Some(i) if mark(&list[i]) != Some(true) && p.pages > 0 => ((p.page + 1) as f32 / p.pages as f32).min(1.),
                _ => 0.,
            };
            ((read_count as f32 + partial) / list.len() as f32).min(1.)
        });
        Stats { unread, not_read: list.len() - read_count, caught_up, read_fraction }
    }

    /// Marks chapters read or unread by hand.
    pub fn mark(&mut self, urls: &[String], read: bool) {
        for url in urls {
            self.marks.insert(url.clone(), read);
            self.chapter_progress.remove(url);
        }
    }

    pub fn set_progress(&mut self, p: Progress) {
        let pages = if p.pages > 0 { p.pages } else { self.chapter_progress.get(&p.chapter_url).map_or(0, |old| old.pages) };
        self.chapter_progress.insert(p.chapter_url.clone(), ChapterProgress { page: p.page, pages });
        self.progress = Some(p);
    }

    pub fn clear_progress(&mut self) {
        self.progress = None;
        self.chapter_progress.clear();
    }

    pub fn resume_page(&self, url: &str) -> usize {
        if self.marks.get(url) == Some(&true) {
            return 0;
        }
        self.chapter_progress.get(url).filter(|p| p.partial()).map_or(0, |p| p.page)
    }

    /// Where Continue reading lands in `list`, which is newest first
    pub fn resume_at(&self, list: &[Value]) -> Option<(usize, usize)> {
        let Some(p) = &self.progress else { return Some((list.len().checked_sub(1)?, 0)) };
        let url = |c: &Value| c["url"].as_str().unwrap_or_default().to_string();
        if let Some(i) = list.iter().position(|c| url(c) == p.chapter_url) {
            return Some((i, p.page));
        }
        // The saved chapter isn't listed, so go on to the next unread one after it and never back
        let at = self.chapters.iter().position(|c| url(c) == p.chapter_url)?;
        self.chapters[..at]
            .iter()
            .rev()
            .filter(|c| self.marks.get(&url(c)) != Some(&true))
            .find_map(|c| list.iter().position(|l| url(l) == url(c)))
            .map(|i| (i, 0))
    }

    pub fn seed_chapter_progress(&mut self) {
        if !self.chapter_progress.is_empty() {
            return;
        }
        if let Some(p) = &self.progress
            && self.marks.get(&p.chapter_url) != Some(&false)
        {
            self.chapter_progress.insert(p.chapter_url.clone(), ChapterProgress { page: p.page, pages: p.pages });
        }
    }

    /// Migrates legacy linear `progress` into explicit per-chapter `marks` once.
    pub fn migrate_read_marks(&mut self) {
        if self.independent_chapters {
            return;
        }
        self.independent_chapters = true;
        let Some(p) = &self.progress else { return };
        let mut list = self.visible();
        if !list.iter().any(|c| c["url"] == p.chapter_url.as_str()) {
            list = self.chapters.to_vec();
        }
        let Some(r) = list.iter().position(|c| c["url"] == p.chapter_url.as_str()) else { return };
        let finished = p.pages > 0 && p.page + 1 >= p.pages;
        for (i, c) in list.iter().enumerate() {
            if (i > r || (i == r && finished))
                && let Some(url) = c["url"].as_str().filter(|u| !u.is_empty()) {
                    self.marks.entry(url.to_string()).or_insert(true);
                }
        }
    }

    /// The highest chapter number read, which is what trackers count. Falls back to how many chapters are read.
    pub fn read_number(&self) -> f32 {
        let mut list = self.visible();
        if self.progress.as_ref().is_some_and(|p| !list.iter().any(|c| c["url"] == p.chapter_url.as_str())) {
            list = (*self.chapters).clone();
        }
        let flags = self.read_flags(&list);
        let read: Vec<&Value> = list.iter().zip(flags).filter(|(_, r)| *r).map(|(c, _)| c).collect();
        let highest = read.iter().filter_map(|c| crate::migrate::chapter_number(c)).fold(0., f64::max) as f32;
        match highest {
            n if n > 0. => n,
            _ if !read.is_empty() => read.len() as f32,
            _ => self.progress.as_ref().and_then(|p| crate::migrate::name_number(&p.chapter_name)).unwrap_or(0.) as f32,
        }
    }

    pub fn toggle_bookmark(&mut self, url: &str) {
        if !self.bookmarks.remove(url) {
            self.bookmarks.insert(url.to_string());
        }
    }

    fn last_active(&self) -> i64 {
        self.progress.as_ref().map_or(self.added_at, |p| p.at.max(self.added_at))
    }
}

/// Finds a series by its saved or its new address.
fn find_series(series: &[Series], source: &str, url: &str) -> Option<usize> {
    let exact = series.iter().position(|s| s.source == source && s.url() == url);
    if exact.is_some_and(|ix| series[ix].in_library || series[ix].progress.is_some()) {
        return exact;
    }
    series.iter().position(|s| s.source == source && s.site_url() == Some(url)).or(exact)
}

fn chapter_url(c: &Value) -> &str {
    c["url"].as_str().unwrap_or_default()
}

/// The part of an address a rename leaves alone.
fn tail(url: &str) -> &str {
    url.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
}

fn release(c: &Value) -> Option<(i64, &str)> {
    crate::migrate::chapter_number(c).map(|n| ((n * 1000.).round() as i64, scanlator(c)))
}

/// Compares chapters by number, group and date.
fn same_chapters(old: &[Value], new: &[Value]) -> bool {
    const MONTH: i64 = 31 * 24 * 3600 * 1000;
    let mut dates: HashMap<(i64, &str), Vec<i64>> = HashMap::new();
    for c in new {
        if let Some(r) = release(c) {
            dates.entry(r).or_default().push(c["dateUpload"].as_i64().unwrap_or(0));
        }
    }
    let known: Vec<_> = old.iter().filter_map(|c| Some((release(c)?, c["dateUpload"].as_i64().unwrap_or(0)))).collect();
    let near = |a: i64, b: i64| a <= 0 || b <= 0 || (a - b).abs() <= MONTH;
    let found = known.iter().filter(|(r, at)| dates.get(r).is_some_and(|d| d.iter().any(|&d| near(d, *at)))).count();
    known.len() >= 3 && found * 10 >= known.len() * 9
}

/// Pairs old chapter addresses with their new ones.
fn moved_chapters(s: &Series, new: &[Value]) -> HashMap<String, String> {
    let listed: std::collections::HashSet<&str> = new.iter().map(chapter_url).collect();
    let (mut tails, mut releases): (HashMap<&str, Vec<&str>>, HashMap<_, &str>) = Default::default();
    for c in new {
        tails.entry(tail(chapter_url(c))).or_default().push(chapter_url(c));
        if let Some(r) = release(c) {
            releases.entry(r).or_insert(chapter_url(c));
        }
    }
    let saved: HashMap<&str, &Value> = s.chapters.iter().map(|c| (chapter_url(c), c)).collect();
    let used = s.marks.keys().chain(&s.bookmarks).chain(s.chapter_progress.keys()).chain(s.progress.as_ref().map(|p| &p.chapter_url));
    let gone = saved.keys().copied().chain(used.map(String::as_str)).filter(|u| !u.is_empty() && !listed.contains(u));
    gone.filter_map(|u| {
        let by_tail = tails.get(tail(u)).filter(|l| l.len() == 1).map(|l| l[0]);
        let to = by_tail.or_else(|| releases.get(&release(saved.get(u)?)?).copied())?;
        Some((u.to_string(), to.to_string()))
    })
    .collect()
}

fn move_chapters(s: &mut Series, new: &[Value]) {
    let moved = moved_chapters(s, new);
    for (from, to) in &moved {
        if let Some(read) = s.marks.remove(from) {
            s.marks.entry(to.clone()).and_modify(|r| *r |= read).or_insert(read);
        }
        if s.bookmarks.remove(from) {
            s.bookmarks.insert(to.clone());
        }
        if let Some(p) = s.chapter_progress.remove(from) {
            s.chapter_progress.entry(to.clone()).or_insert(p);
        }
    }
    if let Some(p) = &mut s.progress
        && let Some(to) = moved.get(&p.chapter_url)
    {
        p.chapter_url = to.clone();
    }
    if s.chapters.iter().any(|c| moved.contains_key(chapter_url(c))) {
        for c in Arc::make_mut(&mut s.chapters) {
            if let Some(to) = moved.get(chapter_url(c)) {
                c["url"] = to.clone().into();
            }
        }
    }
}

/// Merges a second record of the same series.
fn join(s: &mut Series, other: &Series, new: &[Value]) {
    let mut other = other.clone();
    move_chapters(&mut other, new);
    for (url, read) in other.marks {
        s.marks.entry(url).and_modify(|r| *r |= read).or_insert(read);
    }
    s.bookmarks.extend(other.bookmarks);
    for (url, p) in other.chapter_progress {
        s.chapter_progress.entry(url).or_insert(p);
    }
    if let Some(p) = other.progress.filter(|p| s.progress.as_ref().is_none_or(|mine| p.at > mine.at)) {
        s.set_progress(p);
    }
    for t in other.tracks {
        if !s.tracks.iter().any(|mine| mine.tracker == t.tracker) {
            s.tracks.push(t);
        }
    }
    for c in other.categories {
        if !s.categories.contains(&c) {
            s.categories.push(c);
        }
    }
    s.reader_zoom = s.reader_zoom.or(other.reader_zoom);
    s.auto_download = s.auto_download.or(other.auto_download);
    if other.in_library && !s.in_library {
        (s.in_library, s.added_at) = (true, other.added_at);
    }
}

fn follow_rename(series: &mut [Series], source: &str, url: &str, site: Option<&str>, chapters: &[Value]) -> bool {
    let Some(ix) = series.iter().position(|s| s.source == source && s.url() == url) else { return false };
    let Some(site) = site.filter(|site| *site != url && same_chapters(&series[ix].chapters, chapters)) else {
        if let Some(m) = series[ix].manga.as_object_mut() {
            m.remove("siteUrl");
        }
        return false;
    };
    move_chapters(&mut series[ix], chapters);
    series[ix].manga["siteUrl"] = site.into();
    let other = series.iter().position(|s| s.source == source && s.url() == site && (s.in_library || s.progress.is_some()));
    if let Some(other) = other.filter(|&o| same_chapters(&series[o].chapters, chapters)) {
        let gone = &mut series[other];
        let copy = gone.clone();
        // A synced one stays until the removal syncs
        gone.in_library = false;
        gone.clear_progress();
        if gone.sync.is_none() && gone.sync1.is_none() {
            gone.marks.clear();
            gone.bookmarks.clear();
        }
        join(&mut series[ix], &copy, chapters);
    }
    true
}

/// Whether the extension saved its own data here.
pub fn has_memo(memo: &Value) -> bool {
    memo.as_object().is_some_and(|m| !m.is_empty())
}

/// `saved` with the id from `found`, if they differ.
pub fn with_found_id(saved: &Value, found: &Value) -> Option<Value> {
    let memo = Some(&found["memo"]).filter(|m| has_memo(m) && **m != saved["memo"])?;
    let mut manga = saved.clone();
    manga["memo"] = memo.clone();
    Some(manga)
}

pub fn scanlator(c: &Value) -> &str {
    c["scanlator"].as_str().filter(|s| !s.is_empty()).unwrap_or("Unknown")
}

pub fn scanlator_counts(chapters: &[Value]) -> Vec<(String, usize)> {
    let mut groups: Vec<(String, usize)> = vec![];
    for c in chapters {
        let s = scanlator(c);
        match groups.iter_mut().find(|(g, _)| g == s) {
            Some((_, n)) => *n += 1,
            None => groups.push((s.to_string(), 1)),
        }
    }
    groups.sort_by_key(|(g, n)| (std::cmp::Reverse(*n), g.clone()));
    groups
}

/// A chapter's number as a whole one, so it can be compared.
fn number_key(c: &Value) -> Option<i64> {
    crate::migrate::chapter_number(c).map(|n| (n * 1000.).round() as i64)
}

/// The language in names like "[en] Group", from MangaDex.
fn group_language(group: &str) -> Option<&str> {
    let (tag, _) = group.strip_prefix('[')?.split_once(']')?;
    let lang = tag.split('-').next()?;
    ((2..=3).contains(&lang.len()) && lang.bytes().all(|b| b.is_ascii_lowercase())).then_some(tag)
}

/// Until the user picks, one main group with its gaps filled by others.
pub fn default_visible(chapters: &[Value], reading: Option<&str>, marks: &std::collections::BTreeMap<String, bool>) -> Vec<Value> {
    use std::collections::{HashMap, HashSet};
    let is_read = |c: &Value| c["url"].as_str().is_some_and(|u| marks.get(u) == Some(&true));
    let is_reading = |c: &Value| reading.is_some() && c["url"].as_str() == reading;
    let groups = scanlator_counts(chapters);
    let mut history: HashMap<&str, (usize, bool)> = HashMap::new();
    for c in chapters {
        let h = history.entry(scanlator(c)).or_default();
        h.0 += is_read(c) as usize;
        h.1 |= is_reading(c);
    }
    // The most read group, then the one being read, then the biggest
    let Some(main) = groups.iter().rev().map(|(g, _)| g.as_str()).max_by_key(|g| history[g]) else { return vec![] };

    let mut numbers: HashMap<&str, HashSet<i64>> = HashMap::new();
    let mut read_by: HashMap<i64, Vec<&str>> = HashMap::new();
    for c in chapters.iter().filter(|c| group_language(scanlator(c)) == group_language(main)) {
        let Some(n) = number_key(c) else { continue };
        numbers.entry(scanlator(c)).or_default().insert(n);
        if is_read(c) {
            read_by.entry(n).or_default().push(scanlator(c));
        }
    }
    let mut pick: HashMap<i64, &str> = HashMap::new();
    let mut next = Some(main);
    while let Some(group) = next {
        for n in numbers.remove(group).unwrap_or_default() {
            pick.entry(n).or_insert(group);
        }
        // Whichever group fills the most gaps goes next
        next = groups
            .iter()
            .rev()
            .filter_map(|(g, _)| Some((numbers.get(g.as_str())?.iter().filter(|n| !pick.contains_key(n)).count(), g.as_str())))
            .filter(|(gaps, _)| *gaps > 0)
            .max_by_key(|(gaps, _)| *gaps)
            .map(|(_, g)| g);
    }
    // A release that was read stands in for an unread one
    for (n, by) in read_by {
        if !by.contains(&pick[&n]) {
            pick.insert(n, by[0]);
        }
    }
    if let Some(c) = chapters.iter().find(|c| is_reading(c))
        && let Some(n) = number_key(c)
    {
        pick.insert(n, scanlator(c));
    }

    let (mut list, others): (Vec<&Value>, Vec<&Value>) = chapters
        .iter()
        .filter(|c| match number_key(c) {
            Some(n) => pick.get(&n) == Some(&scanlator(c)),
            None => scanlator(c) == main || is_reading(c),
        })
        .partition(|c| scanlator(c) == main);
    // Late uploads still go where their number belongs
    for c in others {
        let n = number_key(c);
        let at = list.iter().rposition(|o| number_key(o).is_some_and(|o| Some(o) >= n)).map_or(0, |i| i + 1);
        list.insert(at, c);
    }
    list.into_iter().cloned().collect()
}

pub fn visible_chapters(chapters: &[Value], hidden: &[String]) -> Vec<Value> {
    chapters.iter().filter(|c| !hidden.iter().any(|h| h == scanlator(c))).cloned().collect()
}

/// Plain settings with no side effects, changed through `edit_prefs`.
#[derive(Serialize, Deserialize, Default, Clone)]
pub struct Prefs {
    /// Unset means sized for this machine.
    #[serde(default)]
    pub host_heap_mb: Option<u32>,
    #[serde(default)]
    pub vertical_reader: bool,
    /// Paged mode turns pages right to left, as most manga reads.
    #[serde(default)]
    pub right_to_left: bool,
    /// Paged mode shows two pages side by side when neither is a wide spread.
    #[serde(default)]
    pub double_page: bool,
    /// Double mode shows the first page alone, for chapters whose spreads pair one page off.
    #[serde(default)]
    pub shift_pages: bool,
    /// Space in px between side-by-side pages (double mode) and stacked pages (vertical mode).
    #[serde(default)]
    pub page_gap: u32,
    /// Default page zoom, for series without their own
    #[serde(default)]
    pub reader_zoom: Option<f32>,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub auto_download: bool,
    /// Only for series in `auto_categories`
    #[serde(default)]
    pub auto_by_category: bool,
    #[serde(default)]
    pub auto_categories: Vec<i64>,
    #[serde(default)]
    pub fonts: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub reader_fullscreen: bool,
    #[serde(default)]
    pub chapters_oldest_first: bool,
    /// No cover behind the series header.
    #[serde(default)]
    pub hide_cover_hero: bool,
    /// Empty for the Library, else "updates", "history" or a category id.
    #[serde(default)]
    pub start_on: String,
    #[serde(default)]
    pub updates_off: bool,
    #[serde(default)]
    pub last_update_check: i64,
    #[serde(default)]
    pub dismissed_update: String,
    #[serde(default)]
    pub source_order: Vec<String>,
    /// Packages of the extensions kept at the top of the sidebar and the installed list
    #[serde(default)]
    pub pinned: Vec<String>,
    /// What a migration leaves behind, and whether it deletes the old downloads
    #[serde(default)]
    pub migrate_skip_chapters: bool,
    #[serde(default)]
    pub migrate_skip_categories: bool,
    #[serde(default)]
    pub migrate_delete_downloads: bool,
    /// Empty means the default folder inside Nano's data.
    #[serde(default)]
    pub download_dir: String,
    /// Empty means the default folder.
    #[serde(default)]
    pub screenshot_dir: String,
    #[serde(default)]
    pub download_format: crate::downloads::Format,
    /// Sources, and pages from each, downloaded at once
    #[serde(default)]
    pub download_sources: Option<u32>,
    #[serde(default)]
    pub download_pages: Option<u32>,
    /// Show downloaded chapter counts on Library covers.
    #[serde(default)]
    pub download_badge: bool,
    /// Library covers without the dimming, label or count
    #[serde(default)]
    pub hide_cover_dim: bool,
    #[serde(default)]
    pub hide_cover_labels: bool,
    #[serde(default)]
    pub hide_cover_count: bool,
    /// When the library was last checked for chapters
    #[serde(default)]
    pub last_chapter_check: i64,
    /// Only check for chapters from the button
    #[serde(default)]
    pub launch_check_off: bool,
    /// Source and category ids left out of every check
    #[serde(default)]
    pub paused_sources: Vec<String>,
    #[serde(default)]
    pub paused_categories: Vec<i64>,
    /// Where NSFW sources are hidden.
    #[serde(default)]
    pub nsfw: Nsfw,
    /// Ids of the sources the repos flag as NSFW, remembered so they stay hidden after their extension is removed.
    #[serde(default)]
    pub nsfw_sources: Vec<String>,
    /// Same, for sources in extensions that mix 18+ content in with the rest.
    #[serde(default)]
    pub mixed_sources: Vec<String>,
    /// Categories marked NSFW, by their `order`.
    #[serde(default)]
    pub nsfw_categories: Vec<i64>,
    /// Empty for Nano's own colours
    #[serde(default)]
    pub theme: String,
    /// The sidebar and series panel float as cards
    #[serde(default)]
    pub floating: bool,
    /// off again on next launch
    #[serde(skip)]
    pub incognito: bool,
}

impl Prefs {
    pub fn toggle_pin(&mut self, pkg: &str) {
        flip(&mut self.pinned, pkg.into());
    }

    /// Whether checks for new chapters leave this series out
    pub fn pauses(&self, s: &Series) -> bool {
        self.paused_sources.contains(&s.source) || s.categories.iter().any(|c| self.paused_categories.contains(c))
    }

    /// Whether a series' new chapters download by themselves
    pub fn downloads(&self, s: &Series) -> bool {
        s.auto_download.unwrap_or_else(|| self.auto_downloads(&s.categories))
    }

    /// The same, before the series' own choice
    pub fn auto_downloads(&self, categories: &[i64]) -> bool {
        let categories = if categories.is_empty() { &[NO_CATEGORY] } else { categories };
        self.auto_download && (!self.auto_by_category || categories.iter().any(|c| self.auto_categories.contains(c)))
    }
}

/// Stands for series without a category, as real ids start at 1
pub const NO_CATEGORY: i64 = 0;

/// Adds it, or takes it out if it's there
pub fn flip<T: PartialEq>(list: &mut Vec<T>, item: T) {
    match list.iter().position(|i| *i == item) {
        Some(i) => _ = list.remove(i),
        None => list.push(item),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Area {
    Library,
    Updates,
    History,
    Downloaded,
    Sources,
    Extensions,
}

/// One switch per place NSFW can show up.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Nsfw {
    /// Hides everywhere, whatever the switches below say.
    pub all: bool,
    /// Counts sources from extensions that mix in 18+ content as NSFW too.
    pub mixed: bool,
    pub library: bool,
    pub updates: bool,
    pub history: bool,
    pub downloaded: bool,
    pub sources: bool,
    pub extensions: bool,
}

impl Default for Nsfw {
    fn default() -> Self {
        Nsfw {
            all: false,
            mixed: true,
            library: false,
            updates: false,
            history: false,
            downloaded: false,
            sources: false,
            extensions: false,
        }
    }
}

impl Nsfw {
    pub fn get(&self, area: Area) -> bool {
        self.all
            || match area {
            Area::Library => self.library,
            Area::Updates => self.updates,
            Area::History => self.history,
            Area::Downloaded => self.downloaded,
            Area::Sources => self.sources,
            Area::Extensions => self.extensions,
        }
    }
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Data {
    #[serde(default)]
    series: Vec<Series>,
    #[serde(default)]
    languages: std::collections::HashMap<String, Vec<String>>,
    #[serde(default)]
    sites: std::collections::HashMap<String, Vec<String>>,
    #[serde(default)]
    zoom: Option<f32>,
    #[serde(default)]
    solver_url: String,
    #[serde(default)]
    page_cache_mb: Option<u32>,
    #[serde(flatten)]
    prefs: Prefs,
    #[serde(default)]
    sync: crate::sync::Config,
    #[serde(default)]
    repos: Vec<crate::extensions::Repo>,
    #[serde(default)]
    categories: Vec<Category>,
    /// Categories were added, renamed or removed here since the last sync.
    #[serde(default)]
    categories_changed: bool,
    /// Deleted categories that have no uid, by name.
    #[serde(default)]
    deleted_categories: Vec<String>,
    /// Deletions still to send, by uid.
    #[serde(default)]
    deleted_category_uids: Vec<i64>,
    /// Categories whose new name the server lacks.
    #[serde(default)]
    renamed_categories: Vec<i64>,
    /// Tracker sign-ins, by Mihon's tracker id.
    #[serde(default)]
    trackers: std::collections::BTreeMap<i64, crate::track::Login>,
}

#[derive(Clone)]
pub enum SyncStatus {
    Idle,
    Syncing,
    Done(i64),
    Failed(String),
}

pub struct Store {
    path: PathBuf,
    db: Arc<Mutex<db::Db>>,
    history_undo_gen: u64,
    /// What was just removed from the library, for Undo, and when
    library_undo: Vec<Series>,
    library_undo_at: Instant,
    group_note: Option<GroupNote>,
    group_note_at: Instant,
    data: Data,
    saving: bool,
    dirty: bool,
    pub sync_status: SyncStatus,
    /// A sync was asked for while one was running
    sync_again: bool,
    /// The last tracker update that failed, shown on the series page.
    pub track_error: Option<String>,
    pub update: Option<crate::update::Update>,
    pub update_note: &'static str,
    history_undo: Vec<HistoryEntry>,
}

/// How long a removal can be undone
const UNDO_FOR: Duration = Duration::from_secs(8);

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl Store {
    /// Builds the database from a JSON copy of the library, and sets that file aside when it was the live one.
    fn rebuild_from(src: &Path, db_path: &Path, db: &mut db::Db, set_aside: bool) -> Option<Data> {
        let mut data = std::fs::read(src).ok().and_then(|b| {
            serde_json::from_slice::<Data>(&b)
                .map_err(|e| eprintln!("{}: {e}", src.display()))
                .ok()
        })?;
        Self::migrate_legacy_category_ids(&mut data);
        for s in &mut data.series {
            s.migrate_read_marks();
            s.seed_chapter_progress();
        }
        // Built beside the real file and moved in once complete, so a crash can't leave half a library.
        let staging = db_path.with_extension("db.new");
        let _ = std::fs::remove_file(&staging);
        let built = {
            let mut tmp = db::Db::new(staging.clone());
            tmp.save(data.clone())
        };
        if let Err(e) = built {
            eprintln!("{}: {e}", staging.display());
            return Some(data);
        }
        if std::fs::rename(&staging, db_path).is_err() {
            return Some(data);
        }
        match db.load() {
            Ok(Some(stored)) => {
                if set_aside {
                    let _ = std::fs::rename(src, src.with_extension("json.pre-sqlite"));
                }
                Some(stored)
            }
            _ => Some(data),
        }
    }

    fn migrate_legacy_category_ids(data: &mut Data) {
        if data.categories.is_empty()
            || !data.categories.iter().all(|category| category.id == 0)
        {
            return;
        }

        let mut category_ids = HashMap::new();

        for category in &mut data.categories {
            category.id = category.order + 1;
            category_ids.insert(category.order, category.id);
        }

        let category_orders: HashMap<i64, i64> = data
            .categories
            .iter()
            .map(|category| (category.id, category.order))
            .collect();

        // Convert the series' category references from orders to IDs.
        for series in &mut data.series {
            series.categories = series
                .categories
                .iter()
                .filter_map(|order| category_ids.get(order).copied())
                .collect();

            // Convert category references in the previous sync snapshots too.
            if let Some(meta) = &mut series.sync {
                for category in &mut meta.sent.categories {
                    *category += 1;
                }

                meta.sent.category_orders = meta.sent.categories
                    .iter()
                    .filter_map(|id| category_orders.get(id).copied())
                    .collect();
            }

            if let Some(meta) = &mut series.sync1 {
                for category in &mut meta.sent.categories {
                    *category += 1;
                }

                meta.sent.category_orders = meta.sent.categories
                    .iter()
                    .filter_map(|id| category_orders.get(id).copied())
                    .collect();
            }
        }

        // Convert NSFW category preferences.
        data.prefs.nsfw_categories = data
            .prefs
            .nsfw_categories
            .iter()
            .filter_map(|order| category_ids.get(order).copied())
            .collect();
    }

    /// Puts the last good database back, copying it over the missing one.
    fn restore_backup(db_path: &Path, db: &mut db::Db) -> Option<Data> {
        let backup = db_path.with_extension("db.bak");
        std::fs::copy(&backup, db_path).ok()?;
        *db = db::Db::new(db_path.to_path_buf());
        match db.load() {
            Ok(Some(data)) => {
                eprintln!("{} restored from {}", db_path.display(), backup.display());
                Some(data)
            }
            _ => {
                *db = db::Db::new(db_path.to_path_buf());
                let _ = std::fs::remove_file(db_path);
                None
            }
        }
    }

    /// With no usable database, takes the library from the first copy that reads: library.json, the last backup, the copy kept at the upgrade.
    fn recover(path: &Path, db_path: &Path, db: &mut db::Db) -> Data {
        Self::rebuild_from(path, db_path, db, true)
            .or_else(|| Self::restore_backup(db_path, db))
            .or_else(|| Self::rebuild_from(&path.with_extension("json.pre-sqlite"), db_path, db, false))
            .unwrap_or_default()
    }

    /// Keeps an unreadable database, and its write-ahead log so that is not applied to the next one.
    fn set_aside(db_path: &Path) {
        for (from, to) in [("db", "db.broken"), ("db-wal", "db.broken-wal"), ("db-shm", "db.broken-shm")] {
            let to = db_path.with_extension(to);
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(db_path.with_extension(from), to);
        }
    }

    /// A fresh copy of the database once per launch, so a bad one costs the last session and not the library.
    fn keep_a_backup(db_path: &Path) {
        let (from, to) = (db_path.to_path_buf(), db_path.with_extension("db.bak"));
        let run = move || {
            if let Err(e) = db::backup(&from, &to) {
                eprintln!("backup {}: {e}", to.display());
            }
        };
        if cfg!(test) {
            run();
        } else {
            std::thread::spawn(run);
        }
    }

    /// Ask before `load`, which would set a newer library aside.
    pub fn too_new(path: &Path) -> bool {
        db::too_new(&path.with_extension("db"))
    }

    pub fn load(path: PathBuf) -> Self {
        let db_path = path.with_extension("db");
        let mut db = db::Db::new(db_path.clone());
        let (mut data, loaded): (Data, bool) = match db.load() {
            Ok(Some(data)) => (data, true),
            Ok(None) => (Self::recover(&path, &db_path, &mut db), false),
            Err(e) => {
                eprintln!("{}: {e}", db_path.display());
                db = db::Db::new(db_path.clone());
                Self::set_aside(&db_path);
                (Self::recover(&path, &db_path, &mut db), false)
            }
        };
        if db_path.exists() {
            Self::keep_a_backup(&db_path);
        }
        for s in &mut data.series {
            s.migrate_read_marks();
        }
        if loaded && crate::covers::custom_dir_ready() {
            data.series.retain(Series::retained);
            let referenced: std::collections::HashSet<String> = data.series.iter().filter_map(|s| s.custom_cover.clone()).collect();
            crate::covers::prune_custom_covers(&referenced);
        }
        Store {
            history_undo_gen: 0,
            library_undo: vec![],
            library_undo_at: Instant::now(),
            group_note: None,
            group_note_at: Instant::now(),
            path,
            db: Arc::new(Mutex::new(db)),
            data,
            saving: false,
            dirty: false,
            sync_again: false,
            sync_status: SyncStatus::Idle,
            track_error: None,
            update: None,
            update_note: "",
            history_undo: vec![],
        }
    }

    pub fn get(&self, source: &str, url: &str) -> Option<&Series> {
        find_series(&self.data.series, source, url).map(|ix| &self.data.series[ix])
    }

    /// None puts the series back on the default zoom.
    pub fn set_reader_zoom(&mut self, source: &str, url: &str, zoom: Option<f32>, cx: &mut Context<Self>) {
        if let Some(ix) = find_series(&self.data.series, source, url) {
            self.data.series[ix].reader_zoom = zoom;
            self.save_soon(cx);
            cx.notify();
        }
    }

    /// None goes back to following Settings.
    pub fn set_auto_download(&mut self, source: &str, url: &str, choice: Option<bool>, cx: &mut Context<Self>) {
        if let Some(ix) = find_series(&self.data.series, source, url) {
            self.data.series[ix].auto_download = choice;
            self.save_soon(cx);
            cx.notify();
        }
    }

    /// False when it isn't the same series.
    pub fn follow_rename(&mut self, source: &str, url: &str, site: Option<&str>, chapters: &[Value], cx: &mut Context<Self>) -> bool {
        if site.is_none() && self.get(source, url).is_none_or(|s| s.site_url().is_none()) {
            return false;
        }
        self.edit_series(cx, |series| follow_rename(series, source, url, site, chapters))
    }

    /// Whether series from this source stay out of `area`.
    pub fn hides(&self, area: Area, source: &str) -> bool {
        let p = &self.data.prefs;
        p.nsfw.get(area)
            && (p.nsfw_sources.iter().any(|s| s == source)
                || (p.nsfw.mixed && p.mixed_sources.iter().any(|s| s == source)))
    }

    /// Whether a series stays out of `area`, because of its source or because it's in a category marked NSFW.
    pub fn hides_series(&self, area: Area, s: &Series) -> bool {
        let p = &self.data.prefs;
        self.hides(area, &s.source)
            || (p.nsfw.get(area) && s.categories.iter().any(|c| p.nsfw_categories.contains(c)))
    }

    /// Whether the category's tab is left off the Library page.
    pub fn hides_category(&self, id: i64) -> bool {
        let p = &self.data.prefs;
        p.nsfw.get(Area::Library) && p.nsfw_categories.contains(&id)
    }

    pub fn library(&self) -> Vec<&Series> {
        let mut list: Vec<_> = self.data.series.iter().filter(|s| s.in_library).collect();
        list.sort_by_key(|s| -s.last_active());
        list
    }

    pub fn history(&self) -> Vec<&Series> {
        let mut list: Vec<_> = self
            .data
            .series
            .iter()
            .filter(|s| s.progress.is_some())
            .collect();
        list.sort_by_key(|s| -s.progress.as_ref().map_or(0, |p| p.at));
        list
    }

    pub fn update<T>(
        &mut self,
        source: &str,
        source_name: &str,
        manga: &Value,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Series) -> T,
    ) -> T {
        let url = manga["url"].as_str().unwrap_or_default();
        let ix = match find_series(&self.data.series, source, url) {
            Some(ix) => ix,
            None => {
                self.data.series.push(Series::new(source.into(), source_name.into(), manga.clone()));
                self.data.series.len() - 1
            }
        };
        let before = self.data.series[ix].read_number();
        let before_progress = self.data.series[ix].progress.clone();
        let out = f(&mut self.data.series[ix]);
        let s = &mut self.data.series[ix];
        if s.progress.as_ref().map(|p| (&p.chapter_url, p.page, p.at)) != before_progress.as_ref().map(|p| (&p.chapter_url, p.page, p.at))
            && let Some(p) = s.progress.clone()
        {
            s.set_progress(p);
        }
        let after_progress = s.progress.clone();
        self.advance_tracks(ix, before, cx);
        if after_progress.is_some() && after_progress != before_progress {
            self.history_undo.clear();
        }
        self.data.series.retain(Series::retained);
        self.save_soon(cx);
        cx.notify();
        out
    }

    /// Tells the trackers when more has been read than `before`.
    fn advance_tracks(&mut self, ix: usize, before: f32, cx: &mut Context<Self>) {
        let s = &mut self.data.series[ix];
        let after = s.read_number();
        if after <= before {
            return;
        }
        let now = now_ms();
        let moved: Vec<Track> = s.tracks.iter_mut().filter_map(|t| crate::track::advance(t, after, now).then(|| t.clone())).collect();
        let key = (s.source.clone(), s.url().to_string());
        for t in moved {
            self.push_track(key.clone(), t, cx);
        }
    }

    pub fn dir(&self) -> std::path::PathBuf {
        self.path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default()
    }

    pub fn all_series(&self) -> &[Series] {
        &self.data.series
    }

    pub fn edit_series<T>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Vec<Series>) -> T,
    ) -> T {
        let out = f(&mut self.data.series);
        self.data.series.retain(Series::retained);
        self.save_soon(cx);
        cx.notify();
        out
    }

    fn referenced_custom_covers(&self) -> std::collections::HashSet<String> {
        self.data
            .series
            .iter()
            .filter_map(|s| s.custom_cover.clone())
            .chain(self.library_undo.iter().filter_map(|s| s.custom_cover.clone()))
            .chain(self.history_undo.iter().filter_map(|e| match e {
                HistoryEntry::Dropped(s) => s.custom_cover.clone(),
                HistoryEntry::Progress { .. } => None,
            }))
            .collect()
    }

    pub fn remove_custom_cover_if_unused(&self, name: &str) {
        let referenced = self.referenced_custom_covers();
        if !referenced.contains(name) {
            crate::covers::remove_custom(name);
        }
    }

    pub fn library_undo(&self) -> &[Series] {
        &self.library_undo
    }

    /// Changes several series at once, by source and url.
    pub fn edit_group(&mut self, keys: &[(String, String)], cx: &mut Context<Self>, mut f: impl FnMut(&mut Series)) {
        self.edit_series(cx, |series| {
            for (source, url) in keys {
                if let Some(ix) = find_series(series, source, url) {
                    f(&mut series[ix]);
                }
            }
        });
    }

    /// What was just done to several series.
    pub fn group_note(&self) -> Option<&GroupNote> {
        self.group_note.as_ref()
    }

    pub fn mark_group(&mut self, keys: &[(String, String)], read: bool, cx: &mut Context<Self>) {
        let mut marked = vec![];
        self.edit_group(keys, cx, |s| marked.extend(mark_all(s, read)));
        let how = if read { "read" } else { "unread" };
        let text = if marked.is_empty() { format!("Nothing to mark as {how}.") } else { format!("Marked {} as {how}.", series_count(marked.len())) };
        self.show_group_note(text, marked, cx);
    }

    pub fn show_group_note(&mut self, text: String, marked: Vec<Marked>, cx: &mut Context<Self>) {
        self.dismiss_group_note(cx);
        self.library_undo.clear();
        self.group_note = Some(GroupNote { text, marked });
        let stamp = Instant::now();
        self.group_note_at = stamp;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = this.update(cx, |s, cx| {
                if s.group_note_at == stamp {
                    s.dismiss_group_note(cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn undo_group(&mut self, cx: &mut Context<Self>) {
        let Some(note) = self.group_note.take() else { return };
        self.edit_series(cx, |series| {
            for m in note.marked {
                if let Some(ix) = find_series(series, &m.source, &m.url) {
                    m.restore(&mut series[ix]);
                }
            }
        });
    }

    /// Trackers never go back, so they wait for Undo to go.
    pub fn dismiss_group_note(&mut self, cx: &mut Context<Self>) {
        let Some(note) = self.group_note.take() else { return };
        for m in note.marked {
            if let Some(ix) = find_series(&self.data.series, &m.source, &m.url) {
                self.advance_tracks(ix, m.read_number, cx);
            }
        }
        cx.notify();
    }

    pub fn remove_from_library(&mut self, keys: &[(String, String)], cx: &mut Context<Self>) {
        let now = now_ms();
        let mut removed = vec![];
        self.edit_group(keys, cx, |s| {
            if s.in_library {
                removed.push(s.clone());
                s.in_library = false;
                s.added_at = now;
            }
        });
        if removed.is_empty() {
            return;
        }
        self.dismiss_group_note(cx);
        self.library_undo.extend(removed);
        let stamp = Instant::now();
        self.library_undo_at = stamp;
        // A cover alone doesn't keep a removed series; Undo still has the file until it expires.
        self.edit_group(keys, cx, |s| {
            if !s.kept() && s.custom_cover.is_some() {
                s.custom_cover = None;
            }
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = this.update(cx, |s, cx| {
                if s.library_undo_at == stamp {
                    s.dismiss_library_undo(cx);
                }
            });
        })
        .detach();
    }

    pub fn undo_library_removal(&mut self, cx: &mut Context<Self>) {
        let removed = std::mem::take(&mut self.library_undo);
        self.edit_series(cx, |series| restore_removed(series, removed));
    }

    pub fn dismiss_library_undo(&mut self, cx: &mut Context<Self>) {
        let old: Vec<String> = self.library_undo.drain(..).filter_map(|s| s.custom_cover).collect();
        for name in old {
            self.remove_custom_cover_if_unused(&name);
        }
        cx.notify();
    }

    pub fn history_undo(&self) -> &[HistoryEntry] {
        &self.history_undo
    }

    pub fn remove_from_history(&mut self, source: &str, url: &str, cx: &mut Context<Self>) {
        let at = now_ms();
        if let Some(entry) =
            self.edit_series(cx, |series| clear_progress_for(series, source, url, at))
        {
            self.history_undo.push(entry);
            self.schedule_undo_dismiss(cx);
            if self.get(source, url).is_some_and(|s| !s.kept() && s.custom_cover.is_some()) {
                self.edit_series(cx, |series| {
                    if let Some(s) = series.iter_mut().find(|s| s.source == source && s.url() == url) {
                        s.custom_cover = None;
                    }
                });
            }
        }
    }

    /// Clears reading progress from all series and appends lightweight snapshots for Undo.
    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        let at = now_ms();
        let cleared = self.edit_series(cx, |series| clear_all_progress(series, at));
        if !cleared.is_empty() {
            let dropped: Vec<(String, String)> = cleared
                .iter()
                .filter_map(|e| match e {
                    HistoryEntry::Dropped(s) => Some((s.source.clone(), s.url().to_string())),
                    HistoryEntry::Progress { .. } => None,
                })
                .collect();
            self.history_undo.extend(cleared);
            self.schedule_undo_dismiss(cx);
            if !dropped.is_empty() {
                self.edit_series(cx, |series| {
                    for s in series.iter_mut() {
                        if !s.kept()
                            && dropped.iter().any(|(source, url)| s.source == *source && s.url() == url)
                        {
                            s.custom_cover = None;
                        }
                    }
                });
            }
        }
    }

    /// Restores series progress from the current Undo snapshot without overwriting newer reading progress.
    pub fn undo_history(&mut self, cx: &mut Context<Self>) {
        if self.history_undo.is_empty() {
            return;
        }
        let saved = std::mem::take(&mut self.history_undo);
        self.edit_series(cx, |series| restore_progress_entries(series, saved));
    }

    pub fn dismiss_history_undo(&mut self, cx: &mut Context<Self>) {
        if !self.history_undo.is_empty() {
            let old: Vec<String> = self
                .history_undo
                .drain(..)
                .filter_map(|e| match e {
                    HistoryEntry::Dropped(s) => s.custom_cover,
                    HistoryEntry::Progress { .. } => None,
                })
                .collect();
            for name in old {
                self.remove_custom_cover_if_unused(&name);
            }
            cx.notify();
        }
    }

    fn schedule_undo_dismiss(&mut self, cx: &mut Context<Self>) {
        self.history_undo_gen = self.history_undo_gen.wrapping_add(1);
        let stamp = self.history_undo_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_FOR).await;
            let _ = this.update(cx, |s, cx| {
                if s.history_undo_gen == stamp {
                    s.dismiss_history_undo(cx);
                }
            });
        })
        .detach();
    }

    pub fn sync_config(&self) -> &crate::sync::Config {
        &self.data.sync
    }

    /// A new server or key starts over.
    pub fn set_sync_account(&mut self, host: &str, key: &str, cx: &mut Context<Self>) {
        let (host, key) = (host.trim().trim_end_matches('/'), key.trim());
        if self.data.sync.host == host && self.data.sync.key == key {
            return;
        }
        self.data.sync.host = host.into();
        self.data.sync.key = key.into();
        self.data.sync.cursor = 0;
        self.data.sync.v1_etag.clear();
        self.edit_series(cx, |series| {
            series
                .iter_mut()
                .for_each(|s| (s.sync, s.sync1) = (None, None))
        });
    }

    pub fn set_v1_etag(&mut self, etag: String, cx: &mut Context<Self>) {
        self.data.sync.v1_etag = etag;
        self.save_soon(cx);
    }

    pub fn set_sync_cursor(&mut self, cursor: i64, cx: &mut Context<Self>) {
        self.data.sync.cursor = cursor;
        self.save_soon(cx);
    }

    pub fn start_sync(&mut self, cx: &mut Context<Self>) -> Option<crate::sync::Config> {
        let c = &mut self.data.sync;
        if c.host.is_empty() || c.key.is_empty() {
            return None;
        }
        if matches!(self.sync_status, SyncStatus::Syncing) {
            self.sync_again = true;
            return None;
        }
        if c.device_id.is_empty() {
            c.device_id = format!("nano-{:x}-{:x}", now_ms(), std::process::id());
        }
        self.sync_status = SyncStatus::Syncing;
        cx.notify();
        Some(self.data.sync.clone())
    }

    /// True when another sync was asked for in the meantime
    pub fn finish_sync(&mut self, result: Result<usize, String>, cx: &mut Context<Self>) -> bool {
        self.sync_status = match result {
            Ok(_) => SyncStatus::Done(now_ms()),
            Err(e) => SyncStatus::Failed(e),
        };
        cx.notify();
        std::mem::take(&mut self.sync_again)
    }

    pub fn zoom(&self) -> f32 {
        self.data.zoom.unwrap_or(1.)
    }

    pub fn set_zoom(&mut self, z: f32, cx: &mut Context<Self>) {
        self.data.zoom = Some(z);
        self.save_soon(cx);
    }

    pub fn repos(&self) -> &[crate::extensions::Repo] {
        &self.data.repos
    }

    pub fn add_repo(&mut self, repo: crate::extensions::Repo, cx: &mut Context<Self>) {
        self.data.repos.retain(|r| r.url != repo.url);
        self.data.repos.push(repo);
        self.save_soon(cx);
    }

    pub fn remove_repo(&mut self, url: &str, cx: &mut Context<Self>) {
        self.data.repos.retain(|r| r.url != url);
        self.save_soon(cx);
    }

    /// In display order.
    pub fn categories(&self) -> Vec<Category> {
        let mut list = self.data.categories.clone();
        list.sort_by_key(|c| c.order);
        list
    }

    fn get_new_category_id(&self) -> i64 {
        self.data.categories.iter().map(|c| c.id).max().unwrap_or(0) + 1
    }

    pub fn add_category(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() || self.data.categories.iter().any(|c| c.name.eq_ignore_ascii_case(name)) {
            return;
        }
        // A deleted name can be reused.
        self.data.deleted_categories.retain(|n| *n != name.to_lowercase());
        let id = self.get_new_category_id();
        let order = self.data.categories.iter().map(|c| c.order).max().map_or(1, |o| o + 1);
        // Mihon gives each category a random uid for sync to match on.
        let uid = (now_ms() ^ (std::process::id() as i64) << 20).abs();
        self.data.categories.push(Category { id, name: name.into(), order, flags: 0, uid, version: 1, modified: 0 });
        self.data.categories_changed = true;
        self.save_soon(cx);
        cx.notify();
    }

    pub fn category_name_taken(&self, id: i64, name: &str) -> bool {
        self.data.categories.iter().any(|c| c.id != id && c.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn rename_category(&mut self, id: i64, name: &str, cx: &mut Context<Self>) {
        if self.set_category_name(id, name) {
            self.save_soon(cx);
            cx.notify();
        }
    }

    fn set_category_name(&mut self, id: i64, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || self.category_name_taken(id, name) {
            return false;
        }
        let Some(c) = self.data.categories.iter_mut().find(|c| c.id == id && c.name != name) else { return false };
        let old = std::mem::replace(&mut c.name, name.into()).to_lowercase();
        self.data.deleted_categories.retain(|n| *n != name.to_lowercase());
        // Without a uid the old name would come back
        if c.uid == 0 && old != name.to_lowercase() {
            self.data.deleted_categories.push(old);
        }
        if !self.data.renamed_categories.contains(&id) {
            self.data.renamed_categories.push(id);
        }
        self.data.categories_changed = true;
        true
    }

    pub fn remove_category(&mut self, id: i64, cx: &mut Context<Self>) {
        self.drop_category(id);
        self.save_soon(cx);
        cx.notify();
    }

    fn drop_category(&mut self, id: i64) {
        if let Some(c) = self.data.categories.iter().find(|c| c.id == id) {
            // The server only takes deletions by uid.
            if c.uid != 0 {
                self.data.deleted_category_uids.push(c.uid);
            } else {
                self.data.deleted_categories.push(c.name.to_lowercase());
            }
        }
        self.forget_category(id, false);
        self.data.categories_changed = true;
    }

    /// `gone` means the server already dropped it.
    fn forget_category(&mut self, id: i64, gone: bool) {
        self.data.categories.retain(|c| c.id != id);
        for s in &mut self.data.series {
            s.categories.retain(|i| *i != id);
            if gone {
                for m in [&mut s.sync, &mut s.sync1].into_iter().flatten() {
                    if let Some(at) = m.sent.categories.iter().position(|i| *i == id) {
                        m.sent.categories.remove(at);
                        if at < m.sent.category_orders.len() {
                            m.sent.category_orders.remove(at);
                        }
                    }
                }
            }
        }
        // A new category can reuse the number, so forget it here too
        self.data.prefs.nsfw_categories.retain(|i| *i != id);
        self.data.prefs.paused_categories.retain(|i| *i != id);
        self.data.prefs.auto_categories.retain(|i| *i != id);
        self.data.renamed_categories.retain(|i| *i != id);
        if self.data.prefs.start_on == id.to_string() {
            self.data.prefs.start_on.clear();
        }
    }

    pub(crate) fn categories_changed(&self) -> bool {
        self.data.categories_changed
    }

    pub(crate) fn deleted_category_uids(&self) -> Vec<i64> {
        self.data.deleted_category_uids.clone()
    }

    /// Clears what a merge carried.
    pub(crate) fn categories_sent(&mut self, sent: &[Category], deleted: &[i64]) {
        self.data.deleted_category_uids.retain(|u| !deleted.contains(u));
        let now = &self.data.categories;
        let named = |list: &[Category], id: i64| list.iter().find(|c| c.id == id).map(|c| c.name.clone());
        self.data.renamed_categories.retain(|id| named(now, *id) != named(sent, *id));
        // Later changes stay marked.
        if now.len() == sent.len() && now.iter().all(|c| sent.iter().any(|s| s.id == c.id && s.order == c.order && s.name == c.name)) {
            self.data.categories_changed = false;
        }
    }

    /// `sent` is what a merge uploaded, or none for a snapshot.
    pub(crate) fn take_categories(&mut self, server: Vec<Category>, sent: Option<&[Category]>) {
        // Forget names the server no longer has.
        self.data.deleted_categories.retain(|n| server.iter().any(|c| c.name.to_lowercase() == *n));
        let absent = self.adopt(server);
        // Only drop what the server has seen.
        let all = sent.is_none() && !self.data.categories_changed;
        for id in absent {
            if all || sent.is_some_and(|s| s.iter().any(|c| c.id == id)) {
                self.forget_category(id, true);
            }
        }
        // Renumbering isn't a change to send.
        let categories = &self.data.categories;
        for s in &mut self.data.series {
            if let Some(m) = &mut s.sync {
                m.sent.category_orders = m.sent.categories.iter().filter_map(|id| category_order_from_id(categories, *id)).collect();
            }
        }
    }

    /// Matches by uid then name, and returns the ids the server lacks.
    fn adopt(&mut self, server: Vec<Category>) -> Vec<i64> {
        let server: Vec<Category> = server
            .into_iter()
            .filter(|c| !(c.uid != 0 && self.data.deleted_category_uids.contains(&c.uid)) && !self.data.deleted_categories.contains(&c.name.to_lowercase()))
            .collect();
        let local = &mut self.data.categories;
        let mut next_id = local.iter().map(|c| c.id).max().unwrap_or(0) + 1;
        let mut left = vec![true; local.len()];
        let mut found: Vec<Option<usize>> = vec![None; server.len()];
        for by_uid in [true, false] {
            for (c, slot) in server.iter().zip(&mut found) {
                if slot.is_none() {
                    *slot = (0..left.len()).find(|&i| left[i] && if by_uid { c.uid != 0 && local[i].uid == c.uid } else { local[i].name.eq_ignore_ascii_case(&c.name) });
                    if let Some(i) = *slot {
                        left[i] = false;
                    }
                }
            }
        }
        for (mut c, slot) in server.into_iter().zip(found) {
            if let Some(i) = slot {
                c.id = local[i].id;
                // A new name not sent yet beats the server's
                if self.data.renamed_categories.contains(&c.id) {
                    c.name = local[i].name.clone();
                }
                local[i] = c;
            } else {
                c.id = next_id;
                next_id += 1;
                local.push(c);
            }
        }
        // On a clash the local one moves.
        let mut free = local.iter().map(|c| c.order).max().unwrap_or(0) + 1;
        let mut seen = std::collections::HashSet::new();
        let mut by_rank: Vec<usize> = (0..local.len()).collect();
        by_rank.sort_by_key(|&i| (left.get(i) == Some(&true), local[i].order));
        for i in by_rank {
            if !seen.insert(local[i].order) {
                local[i].order = free;
                free += 1;
                self.data.categories_changed = true;
            }
        }
        (0..left.len()).filter(|&i| left[i]).map(|i| local[i].id).collect()
    }

    /// Categories from a backup file, sent on the next sync.
    pub(crate) fn restore_categories(&mut self, categories: Vec<Category>) {
        if !categories.is_empty() {
            // An old stamp would have the phone drop them again.
            self.adopt(categories.into_iter().map(|c| Category { modified: 0, ..c }).collect());
            self.data.categories_changed = true;
        }
    }

    pub fn reorder_category(
        &mut self,
        from_id: i64,
        to_id: i64,
        cx: &mut Context<Self>,
    ) {
        self.data.categories.sort_by_key(|c| c.order);

        let Some(from) = self.data.categories.iter().position(|c| c.id == from_id) else {
            return;
        };
        let Some(to) = self.data.categories.iter().position(|c| c.id == to_id) else {
            return;
        };

        if from == to {
            return;
        }

        let category = self.data.categories.remove(from);
        self.data.categories.insert(to, category);

        // The vector is now the desired order. Update the Mihon order values.
        for (i, category) in self.data.categories.iter_mut().enumerate() {
            category.order = i as i64;
        }

        self.data.categories_changed = true;
        self.save_soon(cx);
        cx.notify();
    }

    pub fn login(&self, tracker: i64) -> Option<&crate::track::Login> {
        self.data.trackers.get(&tracker)
    }

    pub fn set_login(
        &mut self,
        tracker: i64,
        login: Option<crate::track::Login>,
        cx: &mut Context<Self>,
    ) {
        match login {
            Some(l) => self.data.trackers.insert(tracker, l),
            None => self.data.trackers.remove(&tracker),
        };
        self.save_soon(cx);
        cx.notify();
    }

    /// Saves a track and sends it, refreshing the sign-in first if needed.
    pub fn push_track(&mut self, key: (String, String), mut t: Track, cx: &mut Context<Self>) {
        let Some(login) = self.login(t.tracker).cloned() else { return };
        self.put_track(&key, t.clone(), cx);
        cx.spawn(async move |this, cx| {
            let tracker = t.tracker;
            let (fresh, result) = cx
                .background_executor()
                .spawn(async move {
                    crate::track::signed_in(tracker, login, move |l| {
                        crate::track::push(l, &mut t)?;
                        Ok(t)
                    })
                })
                .await;
            let _ = this.update(cx, |store, cx| {
                if let Some(l) = fresh {
                    store.set_login(tracker, Some(l), cx);
                }
                match result {
                    Ok(t) => {
                        store.put_track(&key, t, cx);
                        store.track_error = None;
                    }
                    Err(e) => {
                        eprintln!("{}: {e}", crate::track::name(tracker));
                        store.track_error = Some(format!("{}: {e}", crate::track::name(tracker)));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Replaces or adds a series' entry for that tracker, or removes it when `t.media_id` is 0.
    pub fn put_track(&mut self, key: &(String, String), t: Track, cx: &mut Context<Self>) {
        self.edit_series(cx, |series| {
            if let Some(s) = series
                .iter_mut()
                .find(|s| s.source == key.0 && s.url() == key.1)
            {
                s.tracks.retain(|x| x.tracker != t.tracker);
                if t.media_id != 0 {
                    s.tracks.push(t);
                }
            }
        });
    }

    pub fn prefs(&self) -> &Prefs {
        &self.data.prefs
    }

    pub fn edit_prefs(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Prefs)) {
        f(&mut self.data.prefs);
        self.save_soon(cx);
        cx.notify();
    }

    pub fn solver_url(&self) -> &str {
        &self.data.solver_url
    }

    pub fn set_solver_url(&mut self, url: &str, cx: &mut Context<Self>) {
        if self.data.solver_url != url {
            self.data.solver_url = url.to_string();
            crate::solver::set_url(url);
            self.save_soon(cx);
        }
    }

    pub fn page_cache_mb(&self) -> u32 {
        self.data.page_cache_mb.unwrap_or(crate::page_cache::DEFAULT_MB)
    }

    pub fn set_page_cache_mb(&mut self, mb: u32, cx: &mut Context<Self>) {
        self.data.page_cache_mb = Some(mb);
        crate::page_cache::set_cap_mb(mb);
        self.save_soon(cx);
        cx.notify();
    }

        pub fn languages(&self, pkg: &str) -> Option<&Vec<String>> {
        self.data.languages.get(pkg)
    }

    pub fn set_languages(&mut self, pkg: &str, langs: Vec<String>, cx: &mut Context<Self>) {
        self.data.languages.insert(pkg.to_string(), langs);
        self.save_soon(cx);
        cx.notify();
    }

    pub fn sites(&self, pkg: &str) -> Option<&Vec<String>> {
        self.data.sites.get(pkg)
    }

    pub fn set_sites(&mut self, pkg: &str, sites: Vec<String>, cx: &mut Context<Self>) {
        self.data.sites.insert(pkg.to_string(), sites);
        self.save_soon(cx);
        cx.notify();
    }

    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        if self.saving {
            return;
        }
        self.saving = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(Some((db, snapshot))) = this.update(cx, |s, _| {
                    if !s.dirty {
                        s.saving = false;
                        return None;
                    }
                    s.dirty = false;
                    Some((s.db.clone(), s.data.clone()))
                }) else {
                    return;
                };
                cx.background_executor()
                    .spawn(async move {
                        let mut db = db.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = db.save(snapshot) {
                            eprintln!("save: {e}");
                        }
                    })
                    .await;
                let more = this
                    .update(cx, |s, _| {
                        if s.dirty {
                            true
                        } else {
                            s.saving = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }
}

#[derive(Clone)]
pub enum HistoryEntry {
    /// Series stays in `data.series`, so only progress fields are kept for Undo.
    Progress {
        source: String,
        url: String,
        progress: Progress,
        chapter_progress: std::collections::BTreeMap<String, ChapterProgress>,
        cleared_at: i64,
    },
    /// Series will be dropped by `Series::kept`, so keep the full record to re-insert on Undo.
    Dropped(Box<Series>),
}

fn take_history_entry(s: &mut Series, at: i64) -> Option<HistoryEntry> {
    let progress = s.progress.clone()?;
    let chapter_progress = s.chapter_progress.clone();
    let prev_cleared_at = s.history_cleared_at;
    s.clear_progress();
    s.history_cleared_at = prev_cleared_at.max(at).max(progress.at);
    if s.kept() {
        Some(HistoryEntry::Progress {
            source: s.source.clone(),
            url: s.url().to_string(),
            progress,
            chapter_progress,
            cleared_at: prev_cleared_at,
        })
    } else {
        let mut snapshot = s.clone();
        snapshot.progress = Some(progress);
        snapshot.chapter_progress = chapter_progress;
        snapshot.history_cleared_at = prev_cleared_at;
        Some(HistoryEntry::Dropped(Box::new(snapshot)))
    }
}

pub(crate) fn clear_progress_for(
    series: &mut [Series],
    source: &str,
    url: &str,
    at: i64,
) -> Option<HistoryEntry> {
    series
        .iter_mut()
        .find(|s| s.source == source && s.url() == url)
        .and_then(|s| take_history_entry(s, at))
}

pub(crate) fn clear_all_progress(series: &mut [Series], at: i64) -> Vec<HistoryEntry> {
    series
        .iter_mut()
        .filter_map(|s| take_history_entry(s, at))
        .collect()
}

/// A message about several series. Marks can be undone.
pub struct GroupNote {
    pub text: String,
    pub marked: Vec<Marked>,
}

/// How a series was before all its chapters were marked.
pub struct Marked {
    source: String,
    url: String,
    read_number: f32,
    chapters: Vec<String>,
    marks: std::collections::BTreeMap<String, bool>,
    chapter_progress: std::collections::BTreeMap<String, ChapterProgress>,
}

impl Marked {
    fn restore(mut self, s: &mut Series) {
        for url in self.chapters {
            match self.marks.remove(&url) {
                Some(read) => _ = s.marks.insert(url.clone(), read),
                None => _ = s.marks.remove(&url),
            }
            if let Some(p) = self.chapter_progress.remove(&url) {
                s.chapter_progress.entry(url).or_insert(p);
            }
        }
    }
}

fn mark_all(s: &mut Series, read: bool) -> Option<Marked> {
    let chapters: Vec<String> = s.visible().iter().map(chapter_url).filter(|u| !u.is_empty()).map(String::from).collect();
    if chapters.iter().all(|u| s.marks.get(u) == Some(&read) && !s.chapter_progress.contains_key(u)) {
        return None;
    }
    let old = Marked {
        source: s.source.clone(),
        url: s.url().to_string(),
        read_number: s.read_number(),
        marks: s.marks.clone(),
        chapter_progress: s.chapter_progress.clone(),
        chapters,
    };
    s.mark(&old.chapters, read);
    Some(old)
}

pub fn series_count(n: usize) -> String {
    if n == 1 { "1 series".into() } else { format!("{n} series") }
}

pub(crate) fn restore_removed(series: &mut Vec<Series>, removed: Vec<Series>) {
    for mut old in removed {
        match series.iter_mut().find(|s| s.source == old.source && s.url() == old.url()) {
            Some(s) => {
                s.in_library = true;
                s.added_at = old.added_at;
            }
            None => {
                // The removal may already have been synced, so send the series again
                for meta in [&mut old.sync, &mut old.sync1].into_iter().flatten() {
                    meta.sent.in_library = false;
                }
                series.push(old);
            }
        }
    }
}

pub(crate) fn restore_progress_entries(series: &mut Vec<Series>, saved: Vec<HistoryEntry>) {
    for entry in saved {
        let (source, url, progress, chapter_progress, cleared_at, dropped) = match entry {
            HistoryEntry::Progress {
                source,
                url,
                progress,
                chapter_progress,
                cleared_at,
            } => (source, url, progress, chapter_progress, cleared_at, None),
            HistoryEntry::Dropped(mut old) => {
                let Some(progress) = old.progress.take() else {
                    continue;
                };
                let chapter_progress = std::mem::take(&mut old.chapter_progress);
                let cleared_at = old.history_cleared_at;
                (
                    old.source.clone(),
                    old.url().to_string(),
                    progress,
                    chapter_progress,
                    cleared_at,
                    Some(old),
                )
            }
        };
        match series
            .iter_mut()
            .find(|s| s.source == source && s.url() == url)
        {
            Some(s) if s.progress.is_none() => {
                s.progress = Some(progress);
                s.chapter_progress = chapter_progress;
                s.history_cleared_at = cleared_at;
            }
            Some(_) => {} // read again after clearing; keep the newer progress
            None => {
                if let Some(mut old) = dropped {
                    old.progress = Some(progress);
                    old.chapter_progress = chapter_progress;
                    old.history_cleared_at = cleared_at;
                    series.push(*old);
                }
            }
        }
    }
}

pub fn ago(ms: i64, now: i64) -> String {
    let mins = (now - ms).max(0) / 60_000;
    match mins {
        0 => "just now".into(),
        1..60 => format!("{mins} min ago"),
        60..1440 => format!("{} h ago", mins / 60),
        1440..2880 => "Yesterday".into(),
        2880..10080 => format!("{} days ago", mins / 1440),
        _ => crate::manga::ymd(ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Like Comix, with the title in every address.
    fn listed(title: &str, count: i64) -> Vec<Value> {
        (1..=count)
            .rev()
            .flat_map(|n| [n * 10 + 1, n * 10].map(|id| json!({ "url": format!("title/x1-{title}/{id}-chapter-{n}"), "chapterNumber": n as f64, "scanlator": "Asura", "dateUpload": n * 1_000_000 })))
            .collect()
    }

    fn renamed_pair() -> Vec<Series> {
        let make = |title: &str| {
            let mut s = Series::new("1".into(), "Comix".into(), json!({ "url": format!("/x1-{title}"), "title": title }));
            s.chapters = Arc::new(listed(title, 5));
            s
        };
        let (mut old, mut new) = (make("old"), make("new"));
        old.in_library = true;
        old.mark(&["title/x1-old/20-chapter-2".into()], true);
        old.bookmarks.insert("title/x1-old/31-chapter-3".into());
        old.set_progress(Progress { chapter_url: "title/x1-old/40-chapter-4".into(), chapter_name: "".into(), page: 2, pages: 9, at: 10 });
        new.mark(&["title/x1-new/50-chapter-5".into()], true);
        new.set_progress(Progress { chapter_url: "title/x1-new/50-chapter-5".into(), chapter_name: "".into(), page: 8, pages: 9, at: 20 });
        vec![old, new]
    }

    #[test]
    fn a_renamed_series_stays_one_entry() {
        let mut series = renamed_pair();
        series[1].reader_zoom = Some(1.5);
        series[1].auto_download = Some(false);
        assert!(follow_rename(&mut series, "1", "/x1-old", Some("/x1-new"), &listed("new", 6)));
        series.retain(Series::kept);
        assert_eq!(series.len(), 1, "the split entry is joined");
        let s = &series[0];
        assert_eq!((s.url(), s.site_url(), s.in_library), ("/x1-old", Some("/x1-new"), true));
        assert_eq!(s.marks.keys().collect::<Vec<_>>(), ["title/x1-new/20-chapter-2", "title/x1-new/50-chapter-5"]);
        assert!(s.bookmarks.contains("title/x1-new/31-chapter-3"));
        assert_eq!(s.progress.as_ref().map(|p| p.chapter_url.as_str()), Some("title/x1-new/50-chapter-5"));
        assert_eq!(s.chapter_progress["title/x1-new/40-chapter-4"].page, 2);
        assert_eq!(s.reader_zoom, Some(1.5));
        assert_eq!(s.auto_download, Some(false));
        assert!(s.chapters.iter().all(|c| chapter_url(c).starts_with("title/x1-new/")), "known chapters aren't new again");
        assert_eq!(find_series(&series, "1", "/x1-new"), Some(0));
        assert_eq!(find_series(&series, "2", "/x1-new"), None);

        assert!(!follow_rename(&mut series, "1", "/x1-old", None, &listed("old", 6)));
        assert_eq!(find_series(&series, "1", "/x1-new"), None);
    }

    #[test]
    fn marks_left_on_old_addresses_are_found_again() {
        let mut series = renamed_pair();
        series[0].chapters = Arc::new(listed("new", 5));
        assert!(follow_rename(&mut series, "1", "/x1-old", Some("/x1-new"), &listed("new", 5)));
        assert_eq!(series[0].marks.get("title/x1-new/20-chapter-2"), Some(&true));
    }

    #[test]
    fn a_different_series_is_never_joined() {
        let other = |group: &str, later: i64| -> Vec<Value> {
            listed("new", 6).into_iter().map(|mut c| {
                c["scanlator"] = group.into();
                c["dateUpload"] = json!(c["dateUpload"].as_i64().unwrap() + later);
                c
            }).collect()
        };
        for chapters in [other("Flame", 0), other("Asura", 90 * 24 * 3600 * 1000), listed("new", 3), vec![]] {
            let mut series = renamed_pair();
            assert!(!follow_rename(&mut series, "1", "/x1-old", Some("/x1-new"), &chapters));
            assert_eq!(json!(series), json!(renamed_pair()));
        }
    }

    #[test]
    fn a_synced_split_entry_leaves_the_server_too() {
        let mut series = renamed_pair();
        series[1].in_library = true;
        series[1].sync = Some(Default::default());
        assert!(follow_rename(&mut series, "1", "/x1-old", Some("/x1-new"), &listed("new", 5)));
        assert!(!series[1].in_library && series[1].progress.is_none());
        assert_eq!(find_series(&series, "1", "/x1-new"), Some(0));
    }

    #[test]
    fn a_search_results_id_replaces_a_wrong_one() {
        let saved = json!({ "url": "/m", "title": "Saved", "memo": { "id": "wrong" } });
        let found = |memo: Value| json!({ "url": "/m", "title": "Found", "memo": memo });
        let fixed = with_found_id(&saved, &found(json!({ "id": "right" }))).unwrap();
        assert_eq!(fixed, json!({ "url": "/m", "title": "Saved", "memo": { "id": "right" } }));
        assert!(with_found_id(&fixed, &found(json!({ "id": "right" }))).is_none());
        assert!(with_found_id(&saved, &found(json!({}))).is_none());
        assert!(with_found_id(&json!({ "url": "/m" }), &found(json!({ "id": "right" }))).is_some());
    }

    #[test]
    fn relative_times() {
        let now = 1_763_337_600_000;
        assert_eq!(ago(now - 30_000, now), "just now");
        assert_eq!(ago(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3 h ago");
        assert_eq!(ago(now - 30 * 3_600_000, now), "Yesterday");
        assert_eq!(ago(now - 4 * 86_400_000, now), "4 days ago");
        assert_eq!(ago(now - 40 * 86_400_000, now), "2025-10-08");
    }

    #[test]
    fn continue_reading_never_falls_back_to_an_older_chapter() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new((0..4).rev().map(|i| json!({ "url": format!("/c{i}") })).collect());
        let all = s.chapters.to_vec();
        let some = vec![all[0].clone(), all[3].clone()]; // c3 and c0
        assert_eq!(s.resume_at(&all), Some((3, 0)));
        s.progress = Some(Progress { chapter_url: "/c1".into(), chapter_name: "".into(), page: 5, pages: 9, at: 0 });
        assert_eq!(s.resume_at(&all), Some((2, 5)));
        assert_eq!(s.resume_at(&some), Some((0, 0)));
        assert_eq!(s.resume_at(&all[3..]), None);
        s.mark(&["/c3".into()], true);
        assert_eq!(s.resume_at(&some), None);
    }

    #[test]
    fn read_number_survives_unnumbered_and_hidden_chapters() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new((0..5).rev().map(|i| json!({ "url": format!("/c{i}"), "chapterNumber": -1.0 })).collect());
        s.mark(&["/c0".into(), "/c1".into()], true);
        s.progress = Some(Progress { chapter_url: "/c2".into(), chapter_name: "".into(), page: 0, pages: 2, at: 0 });
        assert_eq!(s.read_number(), 2.);
        Arc::make_mut(&mut s.chapters)[3] = json!({ "url": "/c1", "chapterNumber": -1.0, "name": "Chapter 7" });
        assert_eq!(s.read_number(), 7.);
        s.marks.clear();
        s.progress = Some(Progress { chapter_url: "/gone".into(), chapter_name: "Ch. 9".into(), page: 1, pages: 2, at: 0 });
        assert_eq!(s.read_number(), 9.);
    }

    #[test]
    fn unread_counts_chapters_newer_than_the_latest_read() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.in_library = true;
        s.chapters = Arc::new((0..5).rev().map(|i| json!({ "url": format!("/c{i}") })).collect());
        assert_eq!(s.unread(), 0);
        s.mark(&["/c1".into()], true);
        s.progress = Some(Progress { chapter_url: "/c1".into(), chapter_name: "".into(), page: 0, pages: 2, at: 0 });
        assert_eq!(s.unread(), 3); // c4, c3, c2
        assert_eq!(s.read_fraction(), Some(0.2));
        assert!(!s.caught_up());
        s.mark(&["/c0".into(), "/c2".into(), "/c3".into(), "/c4".into()], true);
        s.progress = Some(Progress { chapter_url: "/c4".into(), chapter_name: "".into(), page: 1, pages: 2, at: 0 });
        assert!(s.caught_up());
    }

    #[test]
    fn server_categories_take_over_their_numbers() {
        let mut store = Store::load(std::env::temp_dir().join("nano-no-such-library.json"));

        let cat = |id: i64, name: &str, order: i64, uid: i64| Category {
            id,
            name: name.into(),
            order,
            flags: 0,
            uid,
            version: 1,
            modified: 1,
        };

        store.data.categories = vec![
            cat(1, "Reading", 1, 11),
            cat(2, "Plan", 2, 22),
        ];

        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.categories = vec![2]; // Plan's internal ID
        store.data.series.push(s);

        // The phone has Reading at 2 and a new Done at 3.
        store.take_categories(
            vec![cat(0, "reading", 2, 33), cat(0, "Done", 3, 44)],
            Some(&[]),
        );

        let reading = store.data.categories.iter()
            .find(|c| c.name.eq_ignore_ascii_case("Reading"))
            .unwrap();

        assert_eq!(reading.order, 2);

        let plan = store.data.categories.iter()
            .find(|c| c.name.eq_ignore_ascii_case("Plan"))
            .unwrap();

        assert!(plan.order != 2 && plan.order != 3, "Plan moved out of the way");

        // Its ID stays the same, even though its order changed.
        assert_eq!(store.data.series[0].categories, [plan.id]);

        let done = store.data.categories.iter()
            .find(|c| c.name.eq_ignore_ascii_case("Done"))
            .unwrap();

        assert_eq!(done.order, 3);
        assert!(store.categories_changed(), "the move gets sent");
    }

    #[test]
    fn a_paused_source_or_category_leaves_its_series_out() {
        let mut p = Prefs::default();
        let mut s = Series::new("1".into(), "S".into(), Value::Null);
        s.categories = vec![2, 3];
        assert!(!p.pauses(&s));
        flip(&mut p.paused_sources, "1".into());
        assert!(p.pauses(&s));
        flip(&mut p.paused_sources, "1".into());
        assert!(!p.pauses(&s));
        // One paused category is enough
        flip(&mut p.paused_categories, 3);
        assert!(p.pauses(&s));
    }

    #[test]
    fn new_chapters_download_for_the_chosen_series_only() {
        let mut p = Prefs { auto_download: true, ..Default::default() };
        let mut s = Series::new("1".into(), "S".into(), Value::Null);
        s.categories = vec![2, 3];
        assert!(p.downloads(&s), "all series");
        p.auto_by_category = true;
        assert!(!p.downloads(&s), "none chosen yet");
        p.auto_categories = vec![3];
        assert!(p.downloads(&s), "one chosen category is enough");
        s.auto_download = Some(false);
        assert!(!p.downloads(&s), "never wins");
        s = Series { auto_download: None, categories: vec![], ..s };
        assert!(!p.downloads(&s));
        p.auto_categories.push(NO_CATEGORY);
        assert!(p.downloads(&s));
        p.auto_download = false;
        assert!(!p.downloads(&s));
        s.auto_download = Some(true);
        assert!(p.downloads(&s), "always wins");
    }

    #[test]
    fn deleting_a_category_clears_its_nsfw_mark() {
        let mut store = Store::load(std::env::temp_dir().join("nano-no-such-library.json"));
        let cat = |name: &str, order: i64| Category {
            id: order + 1,
            name: name.into(),
            order,
            flags: 0,
            uid: order,
            version: 1,
            modified: 1,
        };
        store.data.categories = vec![cat("Reading", 1), cat("Spicy", 2)];
        store.data.prefs.nsfw_categories = vec![2];
        store.data.prefs.paused_categories = vec![2];
        store.data.prefs.auto_categories = vec![2];
        store.data.prefs.start_on = "2".into();
        store.drop_category(2);
        assert!(store.data.prefs.nsfw_categories.is_empty());
        assert!(store.data.prefs.paused_categories.is_empty());
        assert!(store.data.prefs.auto_categories.is_empty());
        assert!(store.data.prefs.start_on.is_empty());
        // The next category gets number 2 again and starts unmarked.
        let order = store
            .data
            .categories
            .iter()
            .map(|c| c.order)
            .max()
            .map_or(1, |o| o + 1);
        assert!(!store.data.prefs.nsfw_categories.contains(&order));
    }

    fn cat(id: i64, name: &str, order: i64, uid: i64, version: i64) -> Category {
        Category { id, name: name.into(), order, flags: 0, uid, version, modified: 1 }
    }

    fn two_categories() -> Store {
        let mut store = Store::load(std::env::temp_dir().join("nano-no-such-library.json"));
        store.data.categories = vec![cat(1, "Reading", 1, 11, 1), cat(2, "Done", 2, 22, 1)];
        store
    }

    #[test]
    fn a_deleted_category_waits_for_the_server_by_uid_and_stays_gone() {
        let mut store = two_categories();
        store.drop_category(2);
        assert_eq!(store.deleted_category_uids(), [22]);
        // Not sent yet
        store.take_categories(vec![cat(0, "Reading", 1, 11, 1), cat(0, "Done", 2, 22, 1)], None);
        assert_eq!(store.data.categories.len(), 1, "not brought back");
        let sent = store.categories();
        store.categories_sent(&sent, &[22]);
        assert!(store.deleted_category_uids().is_empty());
        assert!(!store.categories_changed());
    }

    #[test]
    fn a_deletion_sent_while_another_was_made_keeps_the_new_one() {
        let mut store = two_categories();
        store.drop_category(2);
        let (sent, deleted) = (store.categories(), store.deleted_category_uids());
        store.drop_category(1);
        store.categories_sent(&sent, &deleted);
        assert_eq!(store.deleted_category_uids(), [11]);
        assert!(store.categories_changed(), "the second deletion still has to go");
    }

    #[test]
    fn a_category_made_again_takes_nothing_from_the_one_it_replaced() {
        let mut store = two_categories();
        store.drop_category(2);
        store.data.categories.push(cat(3, "Done", 2, 33, 1));
        // The server still has the old Done
        let mut old = cat(0, "Done", 2, 22, 9);
        old.flags = 5;
        store.take_categories(vec![cat(0, "Reading", 1, 11, 1), old], None);
        let done = store.data.categories.iter().find(|c| c.name == "Done").unwrap();
        assert_eq!((done.uid, done.flags, done.version), (33, 0, 1));
    }

    #[test]
    fn a_category_deleted_on_the_phone_goes_from_here_and_from_its_series() {
        let mut store = two_categories();
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.categories = vec![1, 2];
        let mut meta = crate::sync::Meta::default();
        meta.sent.categories = vec![1, 2];
        meta.sent.category_orders = vec![1, 2];
        s.sync = Some(meta);
        store.data.series.push(s);
        store.data.prefs.nsfw_categories = vec![2];
        store.take_categories(vec![cat(0, "Reading", 1, 11, 1)], None);
        assert_eq!(store.data.categories.len(), 1);
        let s = &store.data.series[0];
        assert_eq!(s.categories, [1]);
        let sent = &s.sync.as_ref().unwrap().sent;
        assert_eq!((sent.categories.clone(), sent.category_orders.clone()), (vec![1], vec![1]), "so the series isn't sent again for it");
        assert!(store.data.prefs.nsfw_categories.is_empty());
        assert!(!store.categories_changed());
    }

    #[test]
    fn only_what_a_merge_carried_can_be_dropped_by_its_answer() {
        let mut store = two_categories();
        let sent = store.categories();
        // Made while the merge was on its way
        store.data.categories.push(cat(3, "Plan", 3, 33, 1));
        store.take_categories(vec![cat(0, "Reading", 1, 11, 1)], Some(&sent));
        let names: Vec<_> = store.categories().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["Reading", "Plan"]);
    }

    #[test]
    fn a_snapshot_keeps_categories_that_have_not_been_sent_yet() {
        let mut store = two_categories();
        store.data.categories_changed = true;
        store.take_categories(vec![cat(0, "Reading", 1, 11, 1)], None);
        assert_eq!(store.data.categories.len(), 2);
    }

    #[test]
    fn a_rename_on_the_phone_is_the_same_category() {
        let mut store = two_categories();
        store.take_categories(vec![cat(0, "Now reading", 1, 11, 2), cat(0, "Done", 2, 22, 1)], None);
        let names: Vec<_> = store.data.categories.iter().map(|c| (c.id, c.name.as_str(), c.uid)).collect();
        assert_eq!(names, [(1, "Now reading", 11), (2, "Done", 22)]);
        assert!(!store.categories_changed());
    }

    #[test]
    fn a_rename_here_goes_up_and_the_old_name_does_not_come_back() {
        let mut store = two_categories();
        assert!(store.set_category_name(1, " Now reading "));
        assert!(store.categories_changed());
        // The server's older copy arrives first, with a newer version
        store.take_categories(vec![cat(0, "Reading", 1, 11, 4), cat(0, "Done", 2, 22, 1)], None);
        let sent = store.categories();
        assert_eq!((sent.len(), sent[0].id, sent[0].name.as_str(), sent[0].version), (2, 1, "Now reading", 4));
        assert!(store.categories_changed());
        // Renamed again while that was on its way
        assert!(store.set_category_name(1, "Current"));
        store.categories_sent(&sent, &[]);
        store.take_categories(vec![cat(0, "Now reading", 1, 11, 5), cat(0, "Done", 2, 22, 1)], Some(&sent));
        assert_eq!(store.categories()[0].name, "Current");
        assert!(store.categories_changed(), "the second name still has to go");
        // Once sent, the phone can rename it
        let sent = store.categories();
        store.categories_sent(&sent, &[]);
        assert!(!store.categories_changed());
        store.take_categories(vec![cat(0, "Phone's", 1, 11, 7), cat(0, "Done", 2, 22, 1)], Some(&sent));
        assert_eq!(store.categories()[0].name, "Phone's");
    }

    #[test]
    fn a_rename_needs_a_new_name_nobody_else_has() {
        let mut store = two_categories();
        for name in ["", "  ", "Reading", "done"] {
            assert!(!store.set_category_name(1, name), "{name:?}");
        }
        assert!(!store.categories_changed());
        assert!(store.set_category_name(1, "reading"), "only the capitals");
    }

    #[test]
    fn renaming_a_category_without_a_uid_leaves_one() {
        let mut store = two_categories();
        store.data.categories[0].uid = 0;
        assert!(store.set_category_name(1, "Now"));
        store.take_categories(vec![cat(0, "Reading", 1, 0, 1), cat(0, "Done", 2, 22, 1)], None);
        let mut names: Vec<_> = store.categories().into_iter().map(|c| c.name).collect();
        names.sort();
        assert_eq!(names, ["Done", "Now"]);
    }

    #[test]
    fn two_categories_swapped_on_the_phone_are_taken_without_sending_them_back() {
        let mut store = two_categories();
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.categories = vec![1];
        let mut meta = crate::sync::Meta::default();
        meta.sent.categories = vec![1];
        meta.sent.category_orders = vec![1];
        s.sync = Some(meta);
        store.data.series.push(s);
        store.take_categories(vec![cat(0, "Reading", 2, 11, 2), cat(0, "Done", 1, 22, 2)], None);
        let orders: Vec<_> = store.categories().into_iter().map(|c| (c.name, c.order, c.version)).collect();
        assert_eq!(orders, [("Done".to_string(), 1, 2), ("Reading".to_string(), 2, 2)]);
        assert!(!store.categories_changed(), "nothing here changed");
        assert_eq!(store.data.series[0].sync.as_ref().unwrap().sent.category_orders, [2], "the series is where the server has it");
    }

    #[test]
    fn a_category_only_here_that_clashes_moves_up() {
        let mut store = two_categories();
        store.data.categories.push(cat(3, "Plan", 3, 33, 1));
        // The phone put a new one at Plan's number
        store.take_categories(vec![cat(0, "Reading", 1, 11, 1), cat(0, "Done", 2, 22, 1), cat(0, "Later", 3, 44, 1)], Some(&[]));
        let orders: Vec<_> = store.categories().into_iter().map(|c| (c.name, c.order)).collect();
        assert_eq!(orders, [("Reading".to_string(), 1), ("Done".to_string(), 2), ("Later".to_string(), 3), ("Plan".to_string(), 4)]);
        assert!(store.categories_changed(), "the move gets sent");
    }

    #[test]
    fn marks_determine_read_state_independently_of_progress() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new((0..5).rev().map(|i| json!({ "url": format!("/c{i}") })).collect());
        s.mark(&["/c1".into(), "/c0".into()], true);
        s.progress = Some(Progress { chapter_url: "/c2".into(), chapter_name: "".into(), page: 0, pages: 4, at: 0 });
        assert_eq!(s.read_flags(&s.chapters), [false, false, false, true, true]); // c4 c3 c2 c1 c0
        assert_eq!(s.unread(), 3);
        s.mark(&["/c4".into(), "/c3".into()], true);
        s.mark(&["/c0".into()], false);
        assert_eq!(s.read_flags(&s.chapters), [true, true, false, true, false]);
        assert_eq!(s.new_flags(&s.chapters), [false, false, false, false, true]);
        assert_eq!(s.unread(), 1);
        assert!(!s.caught_up());
        s.mark(&["/c2".into(), "/c0".into()], true);
        assert!(s.caught_up());
        s.toggle_bookmark("/c3");
        assert!(s.bookmarks.contains("/c3"));
        s.toggle_bookmark("/c3");
        assert!(s.bookmarks.is_empty());
    }

    #[test]
    fn chapters_are_marked_independently() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.in_library = true;
        s.chapters = Arc::new((1..=10).rev().map(|i| json!({ "url": format!("/c{i}"), "chapterNumber": i as f64 })).collect());

        // Jumping to chapter 10 and finishing it marks only chapter 10 read.
        s.mark(&["/c10".into()], true);
        s.progress = Some(Progress { chapter_url: "/c10".into(), chapter_name: "Ch. 10".into(), page: 9, pages: 10, at: 100 });
        assert!(s.read_flags(&s.chapters)[0]);
        assert!(s.read_flags(&s.chapters)[1..].iter().all(|r| !*r));
        assert_eq!(s.unread(), 0);
        assert!(!s.caught_up());

        // Going back to chapter 5 and finishing it marks chapter 5 without clearing chapter 10.
        s.mark(&["/c5".into()], true);
        s.progress = Some(Progress { chapter_url: "/c5".into(), chapter_name: "Ch. 5".into(), page: 7, pages: 8, at: 200 });
        assert_eq!(s.marks.get("/c10"), Some(&true));
        assert_eq!(s.marks.get("/c5"), Some(&true));
        assert_eq!(s.marks.get("/c4"), None);
        assert_eq!(s.read_number(), 10.);
        assert_eq!(s.read_fraction(), Some(0.2));
    }

    #[test]
    fn legacy_progress_migrates_once_to_independent_marks() {
        let mut s: Series = serde_json::from_value(json!({
            "source": "1",
            "source_name": "S",
            "manga": { "url": "/m" },
            "in_library": true,
            "added_at": 0,
            "chapters": (0..5).rev().map(|i| json!({ "url": format!("/c{i}") })).collect::<Vec<_>>(),
            "progress": { "chapter_url": "/c2", "chapter_name": "", "page": 1, "pages": 2, "at": 100 },
            "marks": { "/c0": false }
        }))
        .unwrap();
        assert!(!s.independent_chapters);
        s.migrate_read_marks();
        assert!(s.independent_chapters);
        assert_eq!(s.marks.get("/c2"), Some(&true));
        assert_eq!(s.marks.get("/c1"), Some(&true));
        assert_eq!(s.marks.get("/c0"), Some(&false));
        assert_eq!(s.marks.get("/c3"), None);
        assert_eq!(s.marks.get("/c4"), None);

        // Second call does not re-migrate if user later marks c1 unread.
        s.mark(&["/c1".into()], false);
        s.migrate_read_marks();
        assert_eq!(s.marks.get("/c1"), Some(&false));
    }

    #[test]
    fn gaps_in_the_main_group_are_filled_by_others() {
        let ch = |url: &str, g: &str, n: f64| json!({ "url": url, "scanlator": g, "chapterNumber": n });
        let urls = |s: &Series| s.visible().iter().map(|c| c["url"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        assert!(s.visible().is_empty());
        // B starts at 3 and skips 5, and A's 1 was uploaded last
        s.chapters = Arc::new(vec![
            ch("/a1", "A", 1.), ch("/b7", "B", 7.), ch("/b6", "B", 6.), ch("/a5", "A", 5.), ch("/c5", "C", 5.), ch("/b4", "B", 4.), ch("/a4", "A", 4.), ch("/b3", "B", 3.), ch("/a2", "A", 2.), ch("/bx", "B", -1.),
        ]);
        assert_eq!(urls(&s), ["/b7", "/b6", "/a5", "/b4", "/b3", "/a2", "/a1", "/bx"]);

        // Reading a filled gap doesn't switch the main group
        s.mark(&["/a1".into(), "/a2".into(), "/b3".into(), "/b4".into(), "/bx".into()], true);
        s.progress = Some(Progress { chapter_url: "/a5".into(), chapter_name: "5".into(), page: 0, pages: 9, at: 1 });
        assert_eq!(urls(&s), ["/b7", "/b6", "/a5", "/b4", "/b3", "/a2", "/a1", "/bx"]);
        assert_eq!(s.stats().not_read, 3);
        s.mark(&["/a5".into(), "/b6".into(), "/b7".into()], true);
        assert!(s.stats().caught_up);

        // The release that was read is the one shown
        s.mark(&["/b4".into()], false);
        s.mark(&["/a4".into()], true);
        assert!(urls(&s).contains(&"/a4".to_string()) && !urls(&s).contains(&"/b4".to_string()));

        // A picked filter is left alone
        s.scanlators_chosen = true;
        s.hidden_scanlators = vec!["A".into(), "C".into()];
        assert_eq!(urls(&s), ["/b7", "/b6", "/b4", "/b3", "/bx"]);
    }

    #[test]
    fn gaps_are_not_filled_from_another_language() {
        let ch = |url: &str, g: &str, n: f64| json!({ "url": url, "scanlator": g, "chapterNumber": n });
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new(vec![ch("/4", "[es-la] C", 4.), ch("/3", "[en] A", 3.), ch("/2", "[en] A", 2.), ch("/1", "[en] B", 1.)]);
        let urls: Vec<Value> = s.visible().iter().map(|c| c["url"].clone()).collect();
        assert_eq!(urls, ["/3", "/2", "/1"]);
    }

    #[test]
    fn a_number_only_a_hidden_group_has_stays_unread() {
        let ch = |url: &str, g: &str, n: f64| json!({ "url": url, "scanlator": g, "chapterNumber": n });
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new(vec![ch("/b2", "B", 2.), ch("/a2", "A", 2.), ch("/a1", "A", 1.), ch("/b1", "B", 1.)]);
        s.hidden_scanlators = vec!["B".into()];
        s.scanlators_chosen = true;
        s.mark(&["/a1".into(), "/a2".into()], true);

        // Hidden releases of numbers already read add nothing
        assert!(s.stats().caught_up);
        assert_eq!(s.unread(), 0);

        // Chapter 3 is only out from the hidden group, twice over
        let mut list = vec![ch("/b3", "B", 3.), ch("/c3", "C", 3.)];
        list.extend(s.chapters.iter().cloned());
        s.chapters = Arc::new(list);
        s.hidden_scanlators.push("C".into());
        assert_eq!(s.stats(), Stats { unread: 1, not_read: 1, caught_up: false, read_fraction: None });
        assert_eq!(s.unread(), 1);
        assert_eq!(s.visible().len(), 2);

        // Reading either release of it is enough
        s.mark(&["/c3".into()], true);
        assert!(s.stats().caught_up);
        assert_eq!(s.unread(), 0);
    }

    #[test]
    fn older_numbers_only_a_hidden_group_has_are_left_out() {
        let ch = |url: &str, g: &str, n: f64| json!({ "url": url, "scanlator": g, "chapterNumber": n });
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new(vec![ch("/a3", "A", 3.), ch("/b2.5", "B", 2.5), ch("/b2", "B", 2.), ch("/a1", "A", 1.)]);
        s.hidden_scanlators = vec!["B".into()];
        s.scanlators_chosen = true;
        s.mark(&["/a1".into(), "/a3".into()], true);
        assert_eq!(s.stats(), Stats { unread: 0, not_read: 0, caught_up: true, read_fraction: None });

        // A newer one still counts
        let mut list = vec![ch("/b4", "B", 4.)];
        list.extend(s.chapters.iter().cloned());
        s.chapters = Arc::new(list);
        assert_eq!(s.stats(), Stats { unread: 1, not_read: 1, caught_up: false, read_fraction: None });
    }

    #[test]
    fn reading_one_groups_release_covers_the_others() {
        let ch = |url: &str, g: &str, n: f64| json!({ "url": url, "scanlator": g, "chapterNumber": n });
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new(vec![ch("/b16", "B", 16.), ch("/a16", "A", 16.), ch("/b15", "B", 15.), ch("/a15", "A", 15.)]);
        s.scanlators_chosen = true;
        s.mark(&["/a15".into(), "/a16".into()], true);
        let done = Stats { unread: 0, not_read: 0, caught_up: true, read_fraction: None };
        // Both shown, then only the one that wasn't read, then only the one that was
        for hidden in [vec![], vec!["A".to_string()], vec!["B".to_string()]] {
            s.hidden_scanlators = hidden;
            assert_eq!(s.stats(), done);
        }

        // A chapter nobody's release of was read counts once
        let mut list = vec![ch("/b17", "B", 17.), ch("/a17", "A", 17.)];
        list.extend(s.chapters.iter().cloned());
        s.chapters = Arc::new(list);
        s.hidden_scanlators.clear();
        assert_eq!(s.stats(), Stats { unread: 1, not_read: 1, caught_up: false, read_fraction: None });

        // Two parts from one group share a number, and each needs reading
        s.hidden_scanlators.clear();
        s.chapters = Arc::new(vec![ch("/a16-2", "A", 16.), ch("/a16", "A", 16.)]);
        assert_eq!(s.stats().unread, 1);
        assert!(!s.stats().caught_up);
    }

    #[test]
    fn stats_of_matches_individual_methods() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        let assert_parity = |s: &Series| {
            let mut copy = s.clone();
            copy.chapters = Arc::new(s.counted());
            copy.hidden_scanlators.clear();
            copy.scanlators_chosen = true;
            assert_eq!(
                copy.stats_of(&copy.chapters),
                Stats {
                    unread: copy.unread(),
                    not_read: copy.read_flags(&copy.chapters).iter().filter(|r| !**r).count(),
                    caught_up: copy.caught_up(),
                    read_fraction: copy.read_fraction(),
                }
            );
        };
        assert_parity(&s);
        s.chapters = Arc::new((0..5).rev().map(|i| json!({ "url": format!("/c{i}") })).collect());
        s.scanlators_chosen = true;
        assert_parity(&s);
        s.progress = Some(Progress { chapter_url: "/c2".into(), chapter_name: "".into(), page: 0, pages: 4, at: 0 });
        assert_parity(&s);
        s.mark(&["/c4".into(), "/c3".into()], true);
        s.mark(&["/c0".into()], false);
        assert_parity(&s);
        s.mark(&["/c2".into(), "/c0".into()], true);
        assert_parity(&s);
        s.progress = Some(Progress { chapter_url: "/c4".into(), chapter_name: "".into(), page: 1, pages: 2, at: 0 });
        s.marks.clear();
        assert_parity(&s);
    }

    #[test]
    fn arc_vec_json_round_trip() {
        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.chapters = Arc::new(vec![json!({ "url": "/c1", "memo": { "k": "v" } })]);
        let encoded = serde_json::to_string(&s).unwrap();
        assert!(encoded.contains(r#""chapters":[{"#));
        let decoded: Series = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.chapters.as_ref(), s.chapters.as_ref());
    }

    #[test]
    fn clear_and_undo_history() {
        let mut lib = Series::new("1".into(), "S".into(), json!({ "url": "/a" }));
        lib.in_library = true;
        lib.progress = Some(Progress {
            chapter_url: "/c1".into(),
            chapter_name: "Ch.1".into(),
            page: 1,
            pages: 5,
            at: 100,
        });

        let mut transient = Series::new("1".into(), "S".into(), json!({ "url": "/b" }));
        transient.progress = Some(Progress {
            chapter_url: "/c2".into(),
            chapter_name: "Ch.2".into(),
            page: 2,
            pages: 5,
            at: 200,
        });

        let mut series = vec![lib, transient];
        let single = clear_progress_for(&mut series, "1", "/b", 500).unwrap();
        assert!(matches!(single, HistoryEntry::Dropped(_)));
        series.retain(Series::kept);
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].url(), "/a");

        // Undo re-inserts a dropped non-library series.
        restore_progress_entries(&mut series, vec![single]);
        assert_eq!(series.len(), 2);
        assert_eq!(series[1].url(), "/b");
        assert_eq!(series[1].progress.as_ref().map(|p| p.at), Some(200));

        // Clear all produces Progress for library series and Dropped for transient ones.
        let snapshot = clear_all_progress(&mut series, 600);
        assert_eq!(snapshot.len(), 2);
        series.retain(Series::kept);
        assert_eq!(series.len(), 1);
        assert!(series[0].in_library);
        assert!(series[0].progress.is_none());
        assert_eq!(series[0].history_cleared_at, 600);

        // Reading /a again before Undo must not be overwritten by Undo.
        series[0].progress = Some(Progress {
            chapter_url: "/c9".into(),
            chapter_name: "Ch.9".into(),
            page: 0,
            pages: 4,
            at: 700,
        });
        restore_progress_entries(&mut series, snapshot);
        assert_eq!(series.len(), 2, "dropped transient series is restored");
        assert_eq!(
            series[0].progress.as_ref().map(|p| p.chapter_url.as_str()),
            Some("/c9")
        );
        // Sequential individual removals accumulate and restore together.
        let e1 = clear_progress_for(&mut series, "1", "/a", 800).unwrap();
        let e2 = clear_progress_for(&mut series, "1", "/b", 810).unwrap();
        series.retain(Series::kept);
        assert_eq!(series.len(), 1);
        assert!(series[0].progress.is_none());
        restore_progress_entries(&mut series, vec![e1, e2]);
        assert_eq!(series.len(), 2);
        assert_eq!(
            series[0].progress.as_ref().map(|p| p.chapter_url.as_str()),
            Some("/c9")
        );
        assert_eq!(
            series[1].progress.as_ref().map(|p| p.chapter_url.as_str()),
            Some("/c2")
        );
    }

    #[test]
    fn chapter_progress_is_per_chapter() {
        let p = ChapterProgress { page: 11, pages: 30 };
        assert!(p.partial());
        assert!(!ChapterProgress { page: 29, pages: 30 }.partial());

        let mut s = Series::new("1".into(), "S".into(), json!({ "url": "/m" }));
        s.set_progress(Progress { chapter_url: "/c1".into(), chapter_name: "Ch. 1".into(), page: 11, pages: 30, at: 100 });
        assert_eq!(s.resume_page("/c1"), 11);
        s.mark(&["/c1".into()], false);
        assert!(s.chapter_progress.is_empty());
        assert_eq!(s.resume_page("/c1"), 0);

        s.set_progress(Progress { chapter_url: "/c2".into(), chapter_name: "Ch. 2".into(), page: 5, pages: 20, at: 200 });
        let mut list = vec![s];
        clear_all_progress(&mut list, 300);
        assert!(list[0].chapter_progress.is_empty());
    }
}

#[cfg(test)]
#[test]
fn prefs_read_from_old_files() {
    let d: Data =
        serde_json::from_str(r#"{"series":[],"vertical_reader":true,"host_heap_mb":128}"#).unwrap();
    assert!(d.prefs.vertical_reader && !d.prefs.auto_download);
    assert_eq!(d.prefs.host_heap_mb, Some(128));
    assert!(
        serde_json::to_string(&d)
            .unwrap()
            .contains(r#""vertical_reader":true"#)
    );
}

#[cfg(test)]
#[test]
fn the_old_json_library_moves_into_sqlite_once() {
    let dir = std::env::temp_dir().join(format!("nano-move-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let json = dir.join("library.json");
    let mut s = Series::new("1".into(), "S".into(), serde_json::json!({ "url": "/m", "title": "T" }));
    s.in_library = true;
    s.chapters = Arc::new(vec![serde_json::json!({ "url": "/c1" })]);
    let data = Data { series: vec![s], ..Default::default() };
    std::fs::write(&json, serde_json::to_vec(&data).unwrap()).unwrap();

    let store = Store::load(json.clone());
    assert_eq!(store.all_series().len(), 1);
    assert!(dir.join("library.db").exists());
    assert!(!json.exists() && dir.join("library.json.pre-sqlite").exists());

    let again = Store::load(json);
    assert_eq!(again.all_series()[0].chapters.len(), 1);
    assert!(again.all_series()[0].in_library);
}

#[cfg(test)]
#[test]
#[ignore]
fn sqlite_matches_json_on_a_real_library() {
    use std::time::Instant;
    let src: PathBuf = std::env::var_os("NANO_BENCH_FILE").expect("set NANO_BENCH_FILE").into();
    let dir = std::env::temp_dir().join(format!("nano-real-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let json = dir.join("library.json");
    std::fs::copy(&src, &json).unwrap();
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;

    let t = Instant::now();
    let mut expected: Data = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    for s in &mut expected.series {
        s.migrate_read_marks();
    }
    println!("BENCH json_load_ms {:.1}", ms(t));
    let want = serde_json::to_value(&expected.series).unwrap();

    let t = Instant::now();
    let first = Store::load(json.clone());
    println!("BENCH migrate_ms {:.1}", ms(t));
    assert_eq!(serde_json::to_value(first.all_series()).unwrap(), want, "migrated library differs");
    drop(first);

    let t = Instant::now();
    let second = Store::load(json.clone());
    println!("BENCH sqlite_load_ms {:.1}", ms(t));
    assert_eq!(serde_json::to_value(second.all_series()).unwrap(), want, "reloaded library differs");
    drop(second);

    let json_bytes = std::fs::metadata(dir.join("library.json.pre-sqlite")).unwrap().len();
    let db_bytes = std::fs::metadata(dir.join("library.db")).unwrap().len();
    println!("BENCH json_bytes {json_bytes} db_bytes {db_bytes}");

    // Reading on in one series, saved the old way and the new way.
    let mut db = db::Db::new(dir.join("library.db"));
    let mut data = db.load().unwrap().unwrap();
    let p = data.series.iter().position(|s| s.progress.is_some()).unwrap_or(0);
    data.series[p].progress = Some(Progress { chapter_url: "/x".into(), chapter_name: "x".into(), page: 7, pages: 9, at: 1 });
    let t = Instant::now();
    let rows = db.save(data.clone()).unwrap();
    println!("BENCH sqlite_one_change_save_ms {:.2} rows {rows}", ms(t));
    let t = Instant::now();
    let rows = db.save(data.clone()).unwrap();
    println!("BENCH sqlite_no_change_save_ms {:.2} rows {rows}", ms(t));
    let t = Instant::now();
    std::fs::write(dir.join("old.json"), serde_json::to_vec(&data).unwrap()).unwrap();
    println!("BENCH json_save_ms {:.2}", ms(t));
}

#[cfg(test)]
fn migrated(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("nano-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let json = dir.join("library.json");
    let mut s = Series::new("1".into(), "S".into(), serde_json::json!({ "url": "/m", "title": "T" }));
    s.in_library = true;
    s.chapters = Arc::new(vec![serde_json::json!({ "url": "/c1" })]);
    std::fs::write(&json, serde_json::to_vec(&Data { series: vec![s], ..Default::default() }).unwrap()).unwrap();
    drop(Store::load(json.clone()));
    (dir, json)
}

#[cfg(test)]
fn wreck(dir: &Path) {
    std::fs::write(dir.join("library.db"), vec![0xAB; 4096]).unwrap();
    let _ = std::fs::remove_file(dir.join("library.db-wal"));
    let _ = std::fs::remove_file(dir.join("library.db-shm"));
}

#[cfg(test)]
#[test]
fn a_broken_database_comes_back_from_the_last_backup() {
    let (dir, json) = migrated("from-backup");
    assert!(dir.join("library.db.bak").exists(), "the first launch keeps a backup");
    // Something done after the upgrade, then another backup, then the database breaks.
    let mut db = db::Db::new(dir.join("library.db"));
    let mut data = db.load().unwrap().unwrap();
    data.series[0].added_at = 42;
    db.save(data).unwrap();
    drop(db);
    db::backup(&dir.join("library.db"), &dir.join("library.db.bak")).unwrap();
    wreck(&dir);

    let store = Store::load(json);
    assert_eq!(store.all_series().len(), 1);
    assert_eq!(store.all_series()[0].added_at, 42, "newer than the copy kept at the upgrade");
    assert!(dir.join("library.db.broken").exists());
}

#[cfg(test)]
#[test]
fn without_a_backup_it_falls_back_to_the_copy_kept_at_the_upgrade() {
    let (dir, json) = migrated("from-snapshot");
    std::fs::remove_file(dir.join("library.db.bak")).unwrap();
    wreck(&dir);

    let store = Store::load(json.clone());
    assert_eq!(store.all_series().len(), 1);
    assert!(store.all_series()[0].in_library);
    assert!(dir.join("library.db.broken").exists());
    assert!(dir.join("library.json.pre-sqlite").exists(), "the snapshot stays for next time");
    assert!(!json.exists());
    drop(store);
    assert_eq!(Store::load(json).all_series().len(), 1, "the rebuilt database loads");
}

#[cfg(test)]
#[test]
fn with_nothing_left_it_starts_empty_instead_of_failing() {
    let (dir, json) = migrated("nothing-left");
    std::fs::remove_file(dir.join("library.db.bak")).unwrap();
    std::fs::remove_file(dir.join("library.json.pre-sqlite")).unwrap();
    wreck(&dir);
    assert!(Store::load(json).all_series().is_empty());
}

#[cfg(test)]
#[test]
fn a_library_from_a_newer_nano_is_spotted_and_left_alone() {
    let (dir, json) = migrated("too-new");
    assert!(!Store::too_new(&json));
    let db = dir.join("library.db");
    rusqlite::Connection::open(&db).unwrap().pragma_update(None, "user_version", 999).unwrap();
    let before = std::fs::read(&db).unwrap();
    assert!(Store::too_new(&json));
    assert_eq!(std::fs::read(&db).unwrap(), before);
    assert!(!dir.join("library.db.broken").exists());
    wreck(&dir);
    assert!(!Store::too_new(&json), "a broken one still goes to recovery");
    assert!(!Store::too_new(&dir.join("none.json")));
}

#[cfg(test)]
#[test]
fn a_custom_cover_does_not_keep_a_removed_series_by_itself() {
    let mut s = Series::new("1".into(), "A".into(), serde_json::json!({ "url": "/a" }));
    s.custom_cover = Some("cover.png".into());
    assert!(!s.kept());
    assert!(!s.retained(), "a cover-only record needs its file to still exist");
}

#[cfg(test)]
#[test]
fn undoing_a_removal_brings_the_series_back_and_resends_it() {
    let mut old = Series::new("1".into(), "A".into(), serde_json::json!({ "url": "/a" }));
    old.in_library = true;
    old.added_at = 42;
    let mut meta = crate::sync::Meta::default();
    meta.sent.in_library = true;
    old.sync = Some(meta);
    let mut kept = vec![old.clone()];
    kept[0].in_library = false;
    restore_removed(&mut kept, vec![old.clone()]);
    assert!(kept.len() == 1 && kept[0].in_library && kept[0].added_at == 42);
    let mut dropped = vec![];
    restore_removed(&mut dropped, vec![old]);
    assert!(dropped[0].in_library && crate::sync::unsent(&dropped[0]));
}

#[cfg(test)]
#[test]
fn undoing_a_group_mark_brings_back_what_was_read() {
    let chapter = |n: i64| serde_json::json!({ "url": format!("/c{n}"), "name": format!("Chapter {n}"), "chapterNumber": n });
    let mut s = Series::new("1".into(), "S".into(), serde_json::json!({ "url": "/m" }));
    s.chapters = Arc::new(vec![chapter(3), chapter(2), chapter(1)]);
    s.scanlators_chosen = true;
    s.mark(&["/c1".into()], true);
    s.set_progress(Progress { chapter_url: "/c2".into(), chapter_name: "Chapter 2".into(), page: 4, pages: 10, at: 5 });
    let (marks, pages) = (s.marks.clone(), s.chapter_progress.clone());

    let old = mark_all(&mut s, true).unwrap();
    assert!(s.stats().caught_up && old.read_number < s.read_number());
    // Nothing left to mark, so nothing to undo
    assert!(mark_all(&mut s, true).is_none());
    old.restore(&mut s);
    assert_eq!((&s.marks, s.chapter_progress == pages), (&marks, true));

    mark_all(&mut s, false).unwrap().restore(&mut s);
    assert_eq!(s.marks, marks);
}

#[cfg(test)]
#[test]
fn old_json_category_orders_are_migrated_to_ids() {
    use crate::sync::{Meta, Snapshot};

    let mut series = Series::new(
        "1".into(),
        "S".into(),
        serde_json::json!({ "url": "/m" }),
    );

    series.categories = vec![0, 2, 99];

    series.sync = Some(Meta {
        sent: Snapshot {
            categories: vec![0, 2],
            ..Default::default()
        },
    });

    series.sync1 = Some(Meta {
        sent: Snapshot {
            categories: vec![0, 2],
            ..Default::default()
        },
    });

    let data = Data {
        series: vec![series],
        categories: vec![
            Category {
                id: 0,
                name: "Reading".into(),
                order: 0,
                flags: 0,
                uid: 0,
                version: 1,
                modified: 1,
            },
            Category {
                id: 0,
                name: "Plan to Read".into(),
                order: 2,
                flags: 0,
                uid: 2,
                version: 1,
                modified: 1,
            },
        ],
        prefs: Prefs {
            nsfw_categories: vec![2, 99],
            ..Default::default()
        },
        ..Default::default()
    };

    let mut json = serde_json::to_value(&data).unwrap();

    // Simulate an older library.json where Category.id did not exist.
    for category in json["categories"].as_array_mut().unwrap() {
        category.as_object_mut().unwrap().remove("id");
    }

    let mut migrated: Data = serde_json::from_value(json).unwrap();

    Store::migrate_legacy_category_ids(&mut migrated);

    assert_eq!(migrated.categories[0].id, 1);
    assert_eq!(migrated.categories[1].id, 3);

    assert_eq!(migrated.series[0].categories, vec![1, 3]);

    assert_eq!(
        migrated.series[0].sync.as_ref().unwrap().sent.categories,
        vec![1, 3]
    );

    assert_eq!(
        migrated.series[0].sync1.as_ref().unwrap().sent.categories,
        vec![1, 3]
    );

    assert_eq!(migrated.prefs.nsfw_categories, vec![3]);
    assert_eq!(
        migrated.series[0].sync.as_ref().unwrap().sent.category_orders,
        vec![0, 2]
    );

    assert_eq!(
        migrated.series[0].sync1.as_ref().unwrap().sent.category_orders,
        vec![0, 2]
    );
}
