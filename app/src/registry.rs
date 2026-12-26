//! Installed extensions and their sources. Every jar is loaded into the host at startup.

use crate::extensions::{self, Ext, Repo};
use crate::host::Host;
use crate::store::Store;
use crate::{Source, call};
use gpui::{AsyncApp, Context, Entity, SharedString, WeakEntity};
use serde_json::json;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone)]
pub struct SourceInfo {
    pub id: String,
    pub name: String,
    pub lang: String,
    pub pkg: String,
    pub supports_latest: bool,
    pub base_url: String,
}

impl SourceInfo {
    /// The name, with the language when it isn't English
    pub fn label(&self) -> String {
        if self.lang.is_empty() || self.lang == "all" || self.lang == "en" { self.name.clone() } else { format!("{} · {}", self.name, self.lang) }
    }
}

pub struct Registry {
    host: Arc<Host>,
    data_dir: PathBuf,
    pub sources: Vec<SourceInfo>,
    pub installed: HashSet<String>,
    /// Installed version per package, for extensions no added repo lists.
    pub versions: std::collections::HashMap<String, String>,
    pub icons: std::collections::HashMap<String, String>,
    /// True once every installed extension has been tried.
    pub ready: bool,
    pub busy: HashSet<String>,
    pub errors: std::collections::HashMap<String, String>,
    pub index: Option<Arc<Vec<Ext>>>,
    pub status: SharedString,
    pub index_errors: Vec<String>,
    pub update_errors: std::collections::HashMap<String, String>,
    keys: std::collections::HashMap<String, String>,
}

impl Registry {
    pub fn new(host: Arc<Host>, data_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let this = Registry {
            host,
            data_dir,
            sources: vec![],
            installed: HashSet::new(),
            versions: Default::default(),
            icons: Default::default(),
            update_errors: Default::default(),
            keys: Default::default(),
            ready: false,
            busy: HashSet::new(),
            errors: Default::default(),
            index: None,
            status: "Loading extensions…".into(),
            index_errors: vec![],
        };
        cx.spawn(async move |this, cx| {
            let (host, dir) = this.read_with(cx, |r, _| (r.host.clone(), r.data_dir.clone())).ok()?;
            let prepared: Vec<(String, PathBuf, String, String, Option<String>)> = cx
                .background_executor()
                .spawn(async move {
                    extensions::sweep(&dir);
                    extensions::installed(&dir)
                        .into_iter()
                        .map(|(pkg, jar)| {
                            let key = extensions::key_for(&jar);
                            let version = extensions::version_of(&jar);
                            let icon = extensions::icon_for(&jar);
                            (pkg, jar, key, version, icon)
                        })
                        .collect()
                })
                .await;
            let loaded = futures::future::join_all(prepared.into_iter().map(|(pkg, jar, key, version, icon)| {
                let host = host.clone();
                let cx = cx.clone();
                async move {
                    let mut cx = cx;
                    let result = call(&host, &mut cx, "load", json!({ "jar": jar, "signingKey": key })).await;
                    (pkg, version, key, icon, result)
                }
            }))
            .await;
            this.update(cx, |r, cx| {
                for (pkg, version, key, icon, result) in loaded {
                    apply_loaded(r, pkg, version, key, icon, result);
                }
                r.sources.sort_by_cached_key(|s| s.name.to_lowercase());
                r.ready = true;
                if r.status.starts_with("Loading") {
                    r.status = "".into();
                }
                cx.notify();
            })
            .ok()
        })
        .detach();
        this
    }

    pub fn source(&self, id: &str) -> Option<Source> {
        self.sources.iter().find(|s| s.id == id).map(|s| Source { host: self.host.clone(), id: s.id.clone(), name: s.name.clone(), lang: s.lang.clone(), base_url: s.base_url.clone(), installed: true })
    }

    /// Whether the extension behind a saved series is gone
    pub fn orphaned(&self, id: &str) -> bool {
        self.ready && !self.sources.iter().any(|s| s.id == id)
    }

    /// The installed source whose downloads folder is named `dir`, like "MangaDex (EN)".
    pub fn by_folder(&self, dir: &str) -> Option<Source> {
        let s = self.sources.iter().find(|s| crate::downloads::valid_name(&format!("{} ({})", s.name, s.lang.to_uppercase()), 240) == dir)?;
        self.source(&s.id)
    }

    /// Falls back to a stand-in that opens the series from what was saved.
    pub fn source_or_saved(&self, id: &str, name: &str) -> Source {
        self.source(id).unwrap_or_else(|| Source { host: self.host.clone(), id: id.into(), name: name.into(), lang: String::new(), base_url: String::new(), installed: false })
    }

    pub fn languages(&self, pkg: &str) -> Vec<String> {
        let mut langs: Vec<String> = self.sources.iter().filter(|s| s.pkg == pkg).map(|s| s.lang.clone()).collect();
        langs.sort_by_key(|l| (l != "all", l.clone()));
        langs.dedup();
        langs
    }

    /// The chosen languages, else English, else everything.
    pub fn enabled_languages(&self, pkg: &str, store: &Store) -> Vec<String> {
        if let Some(chosen) = store.languages(pkg) {
            return chosen.clone();
        }
        let all = self.languages(pkg);
        if all.iter().any(|l| l == "en") { vec!["en".into()] } else { all }
    }

    /// Each extension's sources in its enabled languages, pinned ones first, then in the order the user arranged them.
    pub fn browsable(&self, store: &Store) -> Vec<SourceInfo> {
        let mut out: Vec<SourceInfo> = self
            .sources
            .iter()
            .filter(|s| {
                self.enabled_languages(&s.pkg, store).contains(&s.lang)
                    && store.sites(&s.pkg).is_none_or(|on| on.contains(&extensions::site_of(&s.name)))
                    && !store.hides(crate::store::Area::Sources, &s.id)
            })
            .cloned()
            .collect();
        let prefs = store.prefs();
        out.sort_by_key(|s| (!prefs.pinned.contains(&s.pkg), prefs.source_order.iter().position(|id| *id == s.id).unwrap_or(usize::MAX)));
        out
    }

    /// Reads the lists saved on disk, without the network, unless a list is already loaded. Lets NSFW sources be told apart before the Extensions screen is ever opened.
    pub fn load_cached_index(&mut self, repos: Vec<Repo>, cx: &mut Context<Self>) {
        let dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let cached = cx.background_executor().spawn(async move { extensions::cached_index(&repos, &dir) }).await;
            let _ = this.update(cx, |r, cx| {
                if r.index.is_none() {
                    r.index = Some(Arc::new(cached));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Shows the cached lists right away, then fetches fresh ones. Call again after the repos change.
    pub fn refresh_index(&mut self, repos: Vec<Repo>, cx: &mut Context<Self>) {
        let dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let cached = {
                let (dir, repos) = (dir.clone(), repos.clone());
                cx.background_executor().spawn(async move { extensions::cached_index(&repos, &dir) }).await
            };
            let _ = this.update(cx, |r, cx| {
                r.index = Some(Arc::new(cached));
                cx.notify();
            });
            let (fresh, errors) = cx.background_executor().spawn(async move { extensions::fetch_index(&repos, &dir) }).await;
            let _ = this.update(cx, |r, cx| {
                r.index = Some(Arc::new(fresh));
                r.index_errors = errors;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn refresh_index_daily(&mut self, store: Entity<Store>, cx: &mut Context<Self>) {
        let repos = store.read(cx).repos().to_vec();
        let dir = self.data_dir.clone();
        cx.spawn(async move |this, cx| {
            let (fresh, errors) = cx
                .background_executor()
                .spawn(async move { extensions::fetch_index(&repos, &dir) })
                .await;
            let _ = this.update(cx, |r, cx| {
                r.index = Some(Arc::new(fresh));
                let ok = errors.is_empty();
                r.index_errors = errors;
                if ok {
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    store.update(cx, |s, cx| s.edit_prefs(cx, |p| p.last_ext_update_check = now_ms));
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn install(&mut self, ext: Ext, cx: &mut Context<Self>) {
        let pkg = ext.pkg.clone();
        self.run_install(pkg, move |dir| extensions::install(&ext, dir), |_, _| {}, cx);
    }

    /// A first install that also shows `lang` in Browse, when the extension has it and nothing was chosen before.
    pub fn install_in(&mut self, ext: Ext, lang: Option<String>, store: Entity<Store>, cx: &mut Context<Self>) {
        let pkg = ext.pkg.clone();
        let p = pkg.clone();
        let then = move |r: &mut Registry, cx: &mut Context<Registry>| {
            if store.read(cx).languages(&p).is_some() {
                return;
            }
            if let Some(langs) = preferred(lang.as_deref(), &r.languages(&p)) {
                store.update(cx, |s, cx| s.set_languages(&p, langs, cx));
            }
        };
        self.run_install(pkg, move |dir| extensions::install(&ext, dir), then, cx);
    }

    pub fn inspect(&self, path: PathBuf, cx: &mut Context<Self>) -> gpui::Task<Result<extensions::Local, String>> {
        let host = self.host.clone();
        cx.spawn(async move |_, cx| {
            let info = call(&host, cx, "inspect", json!({ "jar": path })).await?;
            extensions::local_from(path, &info)
        })
    }

    pub fn install_local(&mut self, local: extensions::Local, icon: String, cx: &mut Context<Self>) {
        let pkg = local.pkg.clone();
        self.run_install(pkg, move |dir| extensions::install_local(&local, &icon, dir), |_, _| {}, cx);
    }

    fn run_install(
        &mut self,
        pkg: String,
        job: impl FnOnce(&std::path::Path) -> Result<PathBuf, String> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.busy.insert(pkg.clone()) {
            return;
        }
        cx.notify();
        let (host, dir) = (self.host.clone(), self.data_dir.clone());
        cx.spawn(async move |this, cx| {
            let jar = cx.background_executor().spawn(async move { job(&dir) }).await;
            match jar {
                Ok(jar) => {
                    let was_installed = this
                        .update(cx, |r, _| {
                            r.update_errors.remove(&pkg);
                            r.installed.contains(&pkg)
                        })
                        .unwrap_or(false);
                    load(&this, &host, cx, pkg.clone(), jar).await;
                    if was_installed {
                        let _ = this.update(cx, |r, _| {
                            if let Some(e) = r.errors.get(&pkg).cloned() {
                                r.update_errors.insert(pkg.clone(), e);
                            }
                        });
                    }
                }
                Err(e) => {
                    let _ = this.update(cx, |r, _| {
                        r.status = e.clone().into();
                        if r.installed.contains(&pkg) {
                            r.update_errors.insert(pkg.clone(), e);
                        }
                    });
                }
            }
            let _ = this.update(cx, |r, cx| {
                r.busy.remove(&pkg);
                then(r, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The host keeps the classes loaded until the next start.
    pub fn uninstall(&mut self, pkg: &str, cx: &mut Context<Self>) {
        extensions::uninstall(pkg, &self.data_dir);
        self.installed.remove(pkg);
        self.versions.remove(pkg);
        self.keys.remove(pkg);
        self.icons.remove(pkg);
        self.sources.retain(|s| s.pkg != pkg);
        self.update_errors.remove(pkg);
        cx.notify();
    }

    pub fn same_key(&self, e: &Ext) -> bool {
        self.keys.get(&e.pkg).is_none_or(|k| e.key.eq_ignore_ascii_case(k))
    }

    /// Installed extensions with a newer version in the index, and how many are updating.
    pub fn updates(&self) -> (Vec<Ext>, usize) {
        let Some(index) = self.index.as_deref() else {
            return (vec![], 0);
        };
        let mut best: std::collections::HashMap<&str, &Ext> = std::collections::HashMap::new();
        for e in index {
            if !self.installed.contains(&e.pkg) || !self.same_key(e) {
                continue;
            }
            let have = self.versions.get(&e.pkg).map_or(e.version.as_str(), |v| v.as_str());
            if !e.is_update_over(have) {
                continue;
            }
            let slot = best.entry(e.pkg.as_str()).or_insert(e);
            if e.is_update_over(&slot.version) {
                *slot = e;
            }
        }
        let (mut todo, mut running) = (vec![], 0);
        for (pkg, e) in best {
            if self.busy.contains(pkg) {
                running += 1;
            } else {
                todo.push(e.clone());
            }
        }
        (todo, running)
    }
}

/// The languages to switch on for a new multi-language extension, given the Extensions screen's filter.
fn preferred(filter: Option<&str>, offered: &[String]) -> Option<Vec<String>> {
    let lang = filter.filter(|f| offered.len() > 1 && offered.iter().any(|l| l == f))?;
    Some(vec![lang.to_string()])
}

fn apply_loaded(r: &mut Registry, pkg: String, version: String, key: String, icon: Option<String>, result: Result<serde_json::Value, String>) {
    r.installed.insert(pkg.clone());
    r.versions.insert(pkg.clone(), version);
    r.keys.insert(pkg.clone(), key);
    match icon {
        Some(icon) => r.icons.insert(pkg.clone(), icon),
        None => r.icons.remove(&pkg),
    };
    match result {
        Ok(list) => {
            r.errors.remove(&pkg);
            r.sources.retain(|s| s.pkg != pkg);
            r.sources.extend(list.as_array().into_iter().flatten().filter_map(|s| {
                Some(SourceInfo {
                    id: s["id"].as_str()?.to_string(),
                    name: s["name"].as_str()?.to_string(),
                    lang: s["lang"].as_str().unwrap_or("").to_string(),
                    pkg: pkg.clone(),
                    supports_latest: s["supportsLatest"].as_bool().unwrap_or(true),
                    base_url: s["baseUrl"].as_str().unwrap_or("").to_string(),
                })
            }));
        }
        Err(e) => {
            eprintln!("{pkg}: {e}");
            r.errors.insert(pkg, e);
        }
    }
}

async fn load(this: &WeakEntity<Registry>, host: &Arc<Host>, cx: &mut AsyncApp, pkg: String, jar: PathBuf) {
    let key = extensions::key_for(&jar);
    let version = extensions::version_of(&jar);
    let icon = extensions::icon_for(&jar);
    let result = call(host, cx, "load", json!({ "jar": jar, "signingKey": key })).await;
    let _ = this.update(cx, |r, cx| {
        apply_loaded(r, pkg, version, key, icon, result);
        r.sources.sort_by_cached_key(|s| s.name.to_lowercase());
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_language_is_picked_only_when_a_multi_language_extension_has_it() {
        let offered = ["en".to_string(), "ja".to_string()];
        assert_eq!(preferred(Some("ja"), &offered), Some(vec!["ja".to_string()]));
        assert_eq!(preferred(Some("fr"), &offered), None);
        assert_eq!(preferred(None, &offered), None);
        assert_eq!(preferred(Some("ja"), &offered[1..]), None);
    }
}
