// KordMods — a Modrinth mod and shaderpack manager for Minecraft.
// Copyright (C) 2026 Andrew Kordula
// GPL-3.0-or-later. See LICENSE.
//
// It owns two folders: mods and shaderpacks. Installed files are
// identified by their SHA-1 hash through Modrinth's version_files
// endpoint, never by guessing from filenames. Updates are
// hash-verified before they land, and the old file is only removed
// after the new one checks out. Folder-form shaderpacks have no file
// to hash, so they show as unknown, like anything else Modrinth
// cannot identify. No account, no API key: Modrinth's API is open.
// Launching Minecraft, Java and loaders stay with your launcher.

use gtk4::gio;
use gtk4::gio::prelude::FileExt;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;

const APP_ID: &str = "com.andrewkordula.kordmods.gtk";
const API: &str = "https://api.modrinth.com/v2";
const UA: &str = concat!(
    "AndrewKordula1/KordMods/",
    env!("CARGO_PKG_VERSION"),
    " (github.com/AndrewKordula1)"
);
const LOADERS: [&str; 4] = ["fabric", "neoforge", "forge", "quilt"];

/// The loader names Modrinth uses in its API, spelled for people.
fn loader_display(loader: &str) -> &str {
    match loader {
        "fabric" => "Fabric",
        "neoforge" => "NeoForge",
        "forge" => "Forge",
        "quilt" => "Quilt",
        other => other,
    }
}

// ---------- settings ----------

#[derive(Clone)]
struct Settings {
    mods_dir: PathBuf,
    target: String,
    loader: String,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}
fn config_path() -> PathBuf {
    home().join(".config/kordmods/settings.txt")
}
fn cache_dir() -> PathBuf {
    home().join(".cache/kordmods/icons")
}

/// The shaderpacks folder sits next to the mods folder, so it
/// follows the mods folder setting to whatever instance is in use.
/// With the default mods folder this is ~/.minecraft/shaderpacks.
fn shaders_dir(cfg: &Settings) -> PathBuf {
    match cfg.mods_dir.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join("shaderpacks"),
        _ => home().join(".minecraft/shaderpacks"),
    }
}

impl Settings {
    fn load() -> Self {
        let mut s = Settings {
            mods_dir: home().join(".minecraft/mods"),
            target: "26.4".into(),
            loader: "fabric".into(),
        };
        if let Ok(text) = std::fs::read_to_string(config_path()) {
            for line in text.lines() {
                if let Some((k, v)) = line.split_once('=') {
                    match k.trim() {
                        "mods_dir" => s.mods_dir = PathBuf::from(v.trim()),
                        "target" => s.target = v.trim().into(),
                        "loader" => s.loader = v.trim().into(),
                        _ => {}
                    }
                }
            }
        }
        s
    }
    fn save(&self) {
        if let Some(p) = config_path().parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::write(
            config_path(),
            format!(
                "mods_dir={}\ntarget={}\nloader={}\n",
                self.mods_dir.display(),
                self.target,
                self.loader
            ),
        );
    }
}

// ---------- data ----------

/// What an installed entry is. Mods and shaderpacks share almost all
/// of the machinery — hash identification, update checks, uninstall —
/// and differ in folder, file shape, and how versions are filtered:
/// mods are tied to a loader, shaderpacks only to the game version.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Mod,
    Shader,
}

#[derive(Clone, Default)]
struct VersionInfo {
    id: String,
    number: String,
    changelog: String,
    file_url: String,
    file_name: String,
    sha1: String,
}

#[derive(Clone, Default)]
struct ModEntry {
    kind: Kind,
    // A shaderpack in folder form (an unzipped directory) has no
    // single file to hash, so it can never be identified on Modrinth.
    // It still lists, disables, and uninstalls like anything else.
    is_folder: bool,
    path: PathBuf,
    filename: String,
    disabled: bool,
    hash: String,
    project_id: Option<String>,
    title: String,
    description: String,
    body: String,
    icon_path: Option<PathBuf>,
    current_id: String,
    current_version: String,
    current_games: Vec<String>,
    // Project IDs this installed version requires, from the same
    // version_files response that identified it. Only used in
    // reverse, to warn before uninstalling something other mods
    // depend on. Empty for unknown jars, which is why an unknown
    // dependent can never be named in that warning.
    required_deps: Vec<String>,
    available: Option<VersionInfo>,
}

impl ModEntry {
    fn status(&self) -> &'static str {
        if self.project_id.is_none() {
            "Unknown"
        } else if let Some(a) = &self.available {
            if a.id == self.current_id {
                "Up to date"
            } else {
                "Update available"
            }
        } else {
            "No build yet"
        }
    }
}

#[derive(Clone, Default)]
struct SearchHit {
    project_id: String,
    title: String,
    description: String,
    author: String,
    downloads: u64,
    icon_path: Option<PathBuf>,
}

// ---------- http / api ----------

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn get_json(url: &str) -> Result<Value, String> {
    let text = ureq::get(url)
        .set("User-Agent", UA)
        .call()
        .map_err(|e| format!("Modrinth request failed: {e}"))?
        .into_string()
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn post_json(url: &str, body: &Value) -> Result<Value, String> {
    let text = ureq::post(url)
        .set("User-Agent", UA)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|e| format!("Modrinth request failed: {e}"))?
        .into_string()
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    ureq::get(url)
        .set("User-Agent", UA)
        .call()
        .map_err(|e| format!("Download failed: {e}"))?
        .into_reader()
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    Ok(data)
}

fn sha1_hex(data: &[u8]) -> String {
    format!("{:x}", Sha1::digest(data))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").into()
}

fn version_info(v: &Value) -> Option<VersionInfo> {
    let files = v.get("files")?.as_array()?;
    let f = files
        .iter()
        .find(|f| f.get("primary").and_then(|p| p.as_bool()).unwrap_or(false))
        .or_else(|| files.first())?;
    Some(VersionInfo {
        id: s(v, "id"),
        number: s(v, "version_number"),
        changelog: s(v, "changelog"),
        file_url: s(f, "url"),
        file_name: s(f, "filename"),
        sha1: f.get("hashes").map(|h| s(h, "sha1")).unwrap_or_default(),
    })
}

/// Latest listed version of a project for the target, if any.
/// Release versions are preferred; beta/alpha only if nothing else.
/// Mods also filter by loader; shaderpacks pass None — their
/// versions tag loaders like iris and optifine, never fabric, so
/// for them the game version is the only meaningful filter.
fn best_version(
    project: &str,
    target: &str,
    loader: Option<&str>,
) -> Result<Option<Value>, String> {
    let mut url = format!(
        "{API}/project/{}/version?game_versions={}",
        enc(project),
        enc(&json!([target]).to_string())
    );
    if let Some(l) = loader {
        url.push_str(&format!("&loaders={}", enc(&json!([l]).to_string())));
    }
    let v = get_json(&url)?;
    let mut list: Vec<Value> = v.as_array().cloned().unwrap_or_default();
    list.sort_by_key(|x| s(x, "date_published"));
    Ok(list
        .iter()
        .rev()
        .find(|x| s(x, "version_type") == "release")
        .or_else(|| list.last())
        .cloned())
}

fn cached_icon(project: &str, url: &str) -> Option<PathBuf> {
    if url.is_empty() || project.is_empty() {
        return None;
    }
    let _ = std::fs::create_dir_all(cache_dir());
    let path = cache_dir().join(project);
    if path.exists() {
        return Some(path);
    }
    let data = download(url).ok()?;
    std::fs::write(&path, data).ok()?;
    Some(path)
}

/// Scan one folder (mods or shaderpacks) and identify what is in it
/// by hash. A missing shaderpacks folder is normal — it only appears
/// once something creates it — so callers pass missing_ok for it.
fn scan_dir(
    cfg: &Settings,
    dir: &PathBuf,
    kind: Kind,
    missing_ok: bool,
) -> Result<Vec<ModEntry>, String> {
    let mut entries = Vec::new();
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if missing_ok && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(entries)
        }
        Err(e) => return Err(format!("Cannot read {}: {e}", dir.display())),
    };
    for e in read.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        match kind {
            Kind::Mod => {
                if is_dir {
                    continue;
                }
                let disabled = name.ends_with(".jar.disabled");
                if !disabled && !name.ends_with(".jar") {
                    continue;
                }
                let data = std::fs::read(&path).unwrap_or_default();
                entries.push(ModEntry {
                    kind,
                    hash: sha1_hex(&data),
                    title: name.trim_end_matches(".disabled").into(),
                    path,
                    filename: name,
                    disabled,
                    ..Default::default()
                });
            }
            Kind::Shader => {
                if is_dir {
                    // Folder-form pack: no file to hash, so it can
                    // never be identified. Listed anyway, as
                    // Unknown, and left out of update checks.
                    let disabled = name.ends_with(".disabled");
                    entries.push(ModEntry {
                        kind,
                        is_folder: true,
                        title: name.trim_end_matches(".disabled").into(),
                        path,
                        filename: name,
                        disabled,
                        ..Default::default()
                    });
                    continue;
                }
                let disabled = name.ends_with(".zip.disabled");
                if !disabled && !name.ends_with(".zip") {
                    continue;
                }
                let data = std::fs::read(&path).unwrap_or_default();
                entries.push(ModEntry {
                    kind,
                    hash: sha1_hex(&data),
                    title: name.trim_end_matches(".disabled").into(),
                    path,
                    filename: name,
                    disabled,
                    ..Default::default()
                });
            }
        }
    }
    if entries.is_empty() {
        return Ok(entries);
    }
    // Identify every hashed file in one request. Folder packs have
    // no hash and are skipped — they stay Unknown.
    let hashes: Vec<&str> = entries
        .iter()
        .map(|e| e.hash.as_str())
        .filter(|h| !h.is_empty())
        .collect();
    if hashes.is_empty() {
        entries.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
        return Ok(entries);
    }
    let found = post_json(
        &format!("{API}/version_files"),
        &json!({"hashes": hashes, "algorithm": "sha1"}),
    )?;
    let mut project_ids = Vec::new();
    for e in &mut entries {
        if let Some(v) = found.get(&e.hash) {
            e.project_id = Some(s(v, "project_id"));
            e.current_id = s(v, "id");
            e.current_version = s(v, "version_number");
            e.current_games = v
                .get("game_versions")
                .and_then(|g| g.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            e.required_deps = v
                .get("dependencies")
                .and_then(|d| d.as_array())
                .map(|a| {
                    a.iter()
                        .filter(|d| s(d, "dependency_type") == "required")
                        .map(|d| s(d, "project_id"))
                        .filter(|id| !id.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            project_ids.push(s(v, "project_id"));
        }
    }
    // Project details in one request.
    let mut projects: HashMap<String, Value> = HashMap::new();
    if !project_ids.is_empty() {
        project_ids.sort();
        project_ids.dedup();
        let url = format!(
            "{API}/projects?ids={}",
            enc(&json!(project_ids).to_string())
        );
        if let Ok(v) = get_json(&url) {
            for p in v.as_array().cloned().unwrap_or_default() {
                projects.insert(s(&p, "id"), p);
            }
        }
    }
    for e in &mut entries {
        if let Some(id) = e.project_id.clone() {
            if let Some(p) = projects.get(&id) {
                e.title = s(p, "title");
                e.description = s(p, "description");
                e.body = s(p, "body");
                e.icon_path = cached_icon(&id, &s(p, "icon_url"));
            }
            e.available = best_version(
                &id,
                &cfg.target,
                match kind {
                    Kind::Mod => Some(cfg.loader.as_str()),
                    Kind::Shader => None,
                },
            )
            .ok()
            .flatten()
            .as_ref()
            .and_then(version_info);
        }
    }
    entries.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    Ok(entries)
}

/// Mods and shaderpacks in one list, each entry tagged with its
/// kind. Everything downstream — updates, Switch When Ready,
/// uninstall warnings — works on the combined list, so shaderpacks
/// get the same treatment as mods.
fn scan(cfg: &Settings) -> Result<Vec<ModEntry>, String> {
    let mut entries = scan_dir(cfg, &cfg.mods_dir, Kind::Mod, false)?;
    entries.extend(scan_dir(cfg, &shaders_dir(cfg), Kind::Shader, true)?);
    Ok(entries)
}

fn search_projects(query: &str, cfg: &Settings, kind: Kind) -> Result<Vec<SearchHit>, String> {
    // Strictly filtered to the target, as with installed items: a
    // project with no build for the target game version never shows.
    // Mods filter by loader too; shaderpacks cannot — their versions
    // tag iris/optifine-style loaders, not fabric — so for them the
    // game version facet is the whole rule.
    let facets = match kind {
        Kind::Mod => json!([
            ["project_type:mod"],
            [format!("versions:{}", cfg.target)],
            [format!("categories:{}", cfg.loader)]
        ]),
        Kind::Shader => json!([
            ["project_type:shader"],
            [format!("versions:{}", cfg.target)]
        ]),
    };
    let url = format!(
        "{API}/search?query={}&facets={}&limit=30&index=relevance",
        enc(query),
        enc(&facets.to_string())
    );
    let v = get_json(&url)?;
    Ok(v.get("hits")
        .and_then(|h| h.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|h| SearchHit {
            project_id: s(h, "project_id"),
            title: s(h, "title"),
            description: s(h, "description"),
            author: s(h, "author"),
            downloads: h.get("downloads").and_then(|d| d.as_u64()).unwrap_or(0),
            icon_path: cached_icon(&s(h, "project_id"), &s(h, "icon_url")),
        })
        .collect())
}

/// Download one version file, verify its hash, and only then put it
/// in the destination folder. A bad download never replaces a
/// working file.
fn fetch_verified(v: &VersionInfo, dir: &PathBuf) -> Result<PathBuf, String> {
    let data = download(&v.file_url)?;
    if !v.sha1.is_empty() && sha1_hex(&data) != v.sha1 {
        return Err(format!("Hash mismatch for {} — not installed", v.file_name));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&v.file_name);
    let tmp = dir.join(format!(".{}.part", v.file_name));
    std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

fn update_entry(e: &ModEntry, cfg: &Settings) -> Result<String, String> {
    let a = e.available.as_ref().ok_or("No build for the target")?;
    let dir = match e.kind {
        Kind::Mod => cfg.mods_dir.clone(),
        Kind::Shader => shaders_dir(cfg),
    };
    let dest = fetch_verified(a, &dir)?;
    if dest != e.path {
        // Files go with remove_file; a folder pack is never updated
        // (it has no hash, so it never has an available version),
        // but guard anyway rather than fail on a directory.
        if e.path.is_dir() {
            let _ = std::fs::remove_dir_all(&e.path);
        } else {
            let _ = std::fs::remove_file(&e.path);
        }
    }
    Ok(format!("{} updated to {}", e.title, a.number))
}

/// What is already installed, split by kind. A dependency is
/// checked against its own kind's set: a mod that a shaderpack
/// requires counts as installed only if it is in the mods folder,
/// not merely because the shaderpack is present.
struct InstalledSets {
    mods: HashSet<String>,
    shaders: HashSet<String>,
}

impl InstalledSets {
    fn contains(&self, kind: Kind, project: &str) -> bool {
        match kind {
            Kind::Mod => self.mods.contains(project),
            Kind::Shader => self.shaders.contains(project),
        }
    }
}

fn install_project(
    project: &str,
    cfg: &Settings,
    kind: Kind,
    installed: &InstalledSets,
    visited: &mut HashSet<String>,
    done: &mut Vec<String>,
    skipped: &mut Vec<String>,
) -> Result<(), String> {
    if installed.contains(kind, project) || !visited.insert(project.to_string()) {
        return Ok(());
    }
    let loader = match kind {
        Kind::Mod => Some(cfg.loader.as_str()),
        Kind::Shader => None,
    };
    let v = best_version(project, &cfg.target, loader)?
        .ok_or_else(|| format!("No {} build for {}", cfg.target, project))?;
    // Required dependencies first, recursively. Each one installs
    // by its OWN type, not the parent's: shaderpacks essentially
    // never depend on other shaderpacks, but a few require a mod
    // (Iris is the known case), and that mod needs the loader
    // filter and the mods folder, not the shaderpack treatment.
    if let Some(deps) = v.get("dependencies").and_then(|d| d.as_array()) {
        for d in deps {
            if s(d, "dependency_type") == "required" {
                let dep = s(d, "project_id");
                if dep.is_empty() || visited.contains(&dep) {
                    continue;
                }
                let p = get_json(&format!("{API}/project/{}", enc(&dep)))?;
                let dep_kind = match s(&p, "project_type").as_str() {
                    "mod" => Some(Kind::Mod),
                    "shader" => Some(Kind::Shader),
                    _ => None,
                };
                match dep_kind {
                    Some(dep_kind) => {
                        install_project(
                            &dep, cfg, dep_kind, installed, visited, done, skipped,
                        )?;
                    }
                    None => {
                        // A type this app does not install
                        // (resourcepack, modpack, plugin, ...).
                        // Skip it rather than misplace it, and
                        // name it in the install result.
                        visited.insert(dep.clone());
                        let name = s(&p, "title");
                        skipped.push(if name.is_empty() { dep } else { name });
                    }
                }
            }
        }
    }
    let info = version_info(&v).ok_or("Version has no file")?;
    let dir = match kind {
        Kind::Mod => cfg.mods_dir.clone(),
        Kind::Shader => shaders_dir(cfg),
    };
    fetch_verified(&info, &dir)?;
    done.push(info.file_name);
    Ok(())
}

// ---------- ui ----------

enum Msg {
    Scanned(Result<Vec<ModEntry>, String>),
    // Carries the settings the search actually ran with, so an empty
    // result names that target even if the controls changed meanwhile.
    // The kind rides along for the same reason: the results are
    // rendered and installed as what was searched, not as whatever
    // the type switch says by the time they arrive.
    Searched(Result<Vec<SearchHit>, String>, Settings, Kind),
    Done(Result<String, String>),
}

struct App {
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    installed: gtk4::ListBox,
    results: gtk4::ListBox,
    summary: gtk4::Label,
    search_target: gtk4::Label,
    search_hint: gtk4::Label,
    kind_mods: gtk4::ToggleButton,
    kind_shaders: gtk4::ToggleButton,
    spinner: gtk4::Spinner,
    target_entry: gtk4::Entry,
    loader_drop: gtk4::DropDown,
    mods: RefCell<Vec<ModEntry>>,
    cfg: RefCell<Settings>,
    tx: mpsc::Sender<Msg>,
}

impl App {
    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }
    fn busy(&self, on: bool) {
        self.spinner.set_visible(on);
        self.spinner.set_spinning(on);
    }
    fn sync_settings(&self) {
        let mut c = self.cfg.borrow_mut();
        let t = self.target_entry.text().trim().to_string();
        if !t.is_empty() {
            c.target = t;
        }
        c.loader = LOADERS[self.loader_drop.selected() as usize].into();
        c.save();
    }
    /// Search stays strictly filtered to the target, so the Search tab
    /// says what that target is: a project that is not there has no
    /// build for it. Follows the Installed tab's controls as they
    /// change. Shaderpacks have no loader in their filter, so the
    /// label drops it while the type switch is on Shaderpacks.
    fn update_search_target(&self) {
        let entered = self.target_entry.text().trim().to_string();
        let target = if entered.is_empty() {
            self.cfg.borrow().target.clone()
        } else {
            entered
        };
        if self.kind_shaders.is_active() {
            self.search_target.set_text(&format!("Target — {target}"));
            self.search_hint
                .set_text("Shaderpacks without a build for this version won't show up.");
        } else {
            let loader = LOADERS[self.loader_drop.selected() as usize];
            self.search_target.set_text(&format!(
                "Target — {target} · {}",
                loader_display(loader)
            ));
            self.search_hint
                .set_text("Mods without a build for this version won't show up.");
        }
    }
    fn refresh(self: &Rc<Self>) {
        self.sync_settings();
        self.busy(true);
        self.summary.set_text("Scanning mods and shaderpacks…");
        let cfg = self.cfg.borrow().clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Scanned(scan(&cfg)));
        });
    }
    fn run_job<F: FnOnce() -> Result<String, String> + Send + 'static>(self: &Rc<Self>, f: F) {
        self.busy(true);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Done(f()));
        });
    }

    fn render_installed(self: &Rc<Self>) {
        while let Some(c) = self.installed.first_child() {
            self.installed.remove(&c);
        }
        let mods = self.mods.borrow().clone();
        let cfg = self.cfg.borrow().clone();
        let ready = mods
            .iter()
            .filter(|m| m.status() == "Update available")
            .count();
        let blocking = mods.iter().filter(|m| m.status() == "No build yet").count();
        let unknown = mods.iter().filter(|m| m.status() == "Unknown").count();
        let mod_count = mods.iter().filter(|m| m.kind == Kind::Mod).count();
        let shader_count = mods.len() - mod_count;
        self.summary.set_text(&format!(
            "{} mods · {} shaderpacks · target {} {} · {} update(s) · {} with no build yet · {} unknown",
            mod_count,
            shader_count,
            cfg.target,
            cfg.loader,
            ready,
            blocking,
            unknown
        ));
        if mod_count == 0 {
            self.installed.append(
                &adw::ActionRow::builder()
                    .title("No mods found")
                    .subtitle(cfg.mods_dir.display().to_string())
                    .build(),
            );
        }
        for m in mods.iter().filter(|m| m.kind == Kind::Mod) {
            let row = self.entry_row(m);
            self.installed.append(&row);
        }
        if shader_count > 0 {
            // One list, two sections: shaderpacks sit under their
            // own heading so the two folders never blur together.
            let heading = gtk4::ListBoxRow::new();
            heading.set_activatable(false);
            heading.set_selectable(false);
            let label = gtk4::Label::builder().label("Shaderpacks").xalign(0.0).build();
            label.add_css_class("heading");
            label.set_margin_start(12);
            label.set_margin_end(12);
            label.set_margin_top(10);
            label.set_margin_bottom(6);
            heading.set_child(Some(&label));
            self.installed.append(&heading);
            for m in mods.iter().filter(|m| m.kind == Kind::Shader) {
                let row = self.entry_row(m);
                self.installed.append(&row);
            }
        }
    }

    /// One installed row: icon, status, update button, enable
    /// switch, uninstall. Identical for mods and shaderpacks — the
    /// switch's rename works the same on a jar, a zip, and a folder:
    /// name.zip.disabled is a pack Iris no longer lists, and a
    /// folder renamed with the same suffix is just as invisible.
    fn entry_row(self: &Rc<Self>, m: &ModEntry) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(&m.title)
            .subtitle(match &m.available {
                Some(a) if m.status() == "Update available" => {
                    format!("{} → {}  ·  {}", m.current_version, a.number, m.status())
                }
                _ if m.project_id.is_some() => format!(
                    "{}  ·  {}  ·  {}",
                    m.current_version,
                    m.current_games.join(", "),
                    m.status()
                ),
                _ => match m.kind {
                    Kind::Mod => {
                        format!("{}  ·  not on Modrinth, or a modified jar", m.filename)
                    }
                    Kind::Shader if m.is_folder => format!(
                        "{}  ·  folder pack — not identified on Modrinth",
                        m.filename
                    ),
                    Kind::Shader => {
                        format!("{}  ·  not on Modrinth, or a modified pack", m.filename)
                    }
                },
            })
            .activatable(true)
            .build();
        let img = match &m.icon_path {
            Some(p) => gtk4::Image::from_file(p),
            None => gtk4::Image::from_icon_name("application-x-addon-symbolic"),
        };
        img.set_pixel_size(40);
        row.add_prefix(&img);

        if m.status() == "Update available" {
            let b = gtk4::Button::with_label("Update");
            b.add_css_class("suggested-action");
            b.set_valign(gtk4::Align::Center);
            let app = self.clone();
            let entry = m.clone();
            b.connect_clicked(move |_| {
                let cfg = app.cfg.borrow().clone();
                let e = entry.clone();
                app.run_job(move || update_entry(&e, &cfg));
            });
            row.add_suffix(&b);
        }
        let sw = gtk4::Switch::new();
        sw.set_active(!m.disabled);
        sw.set_valign(gtk4::Align::Center);
        sw.set_tooltip_text(Some("Enabled"));
        let app = self.clone();
        let path = m.path.clone();
        sw.connect_active_notify(move |sw| {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let new_name = if sw.is_active() {
                name.trim_end_matches(".disabled").to_string()
            } else if name.ends_with(".disabled") {
                name.clone()
            } else {
                format!("{name}.disabled")
            };
            if new_name != name {
                match std::fs::rename(&path, path.with_file_name(&new_name)) {
                    Ok(()) => app.refresh(),
                    Err(e) => app.toast(&format!("Could not rename: {e}")),
                }
            }
        });
        row.add_suffix(&sw);

        // On the row, not buried in the detail dialog: a way to
        // uninstall you cannot see is a way you do not have.
        // Unknown and disabled entries included — they are arguably
        // the ones you most want to remove.
        let trash = gtk4::Button::from_icon_name("user-trash-symbolic");
        trash.add_css_class("flat");
        trash.set_valign(gtk4::Align::Center);
        trash.set_tooltip_text(Some("Uninstall"));
        let app = self.clone();
        let entry = m.clone();
        trash.connect_clicked(move |_| app.confirm_uninstall(&entry));
        row.add_suffix(&trash);

        let app = self.clone();
        let entry = m.clone();
        row.connect_activated(move |_| app.show_detail(&entry));
        row
    }

    /// Uninstall is trash, never delete. A Modrinth jar is
    /// re-downloadable; an unknown one may not be — a CurseForge jar,
    /// a local build, something modified. The system trash can put
    /// any of them back, and permanent delete buys nothing here.
    fn confirm_uninstall(self: &Rc<Self>, m: &ModEntry) {
        // Reverse dependencies, from data the scan already fetched.
        // Warn, do not block: it is the user's folder. A second jar
        // of the same project means nothing actually loses its
        // dependency, so no warning then. Unknown dependents cannot
        // be named, because nothing is known about what they require.
        let dependents: Vec<String> = match &m.project_id {
            Some(id) => {
                let mods = self.mods.borrow();
                if mods
                    .iter()
                    .any(|o| o.path != m.path && o.project_id.as_deref() == Some(id))
                {
                    Vec::new()
                } else {
                    mods.iter()
                        .filter(|o| o.path != m.path && o.required_deps.contains(id))
                        .map(|o| o.title.clone())
                        .collect()
                }
            }
            None => Vec::new(),
        };

        let mut body = format!(
            "{} will be moved to the trash, where it can be restored. \
             Its config files are left alone, and libraries it brought \
             in are not removed — they may be shared.",
            m.filename
        );
        if m.project_id.is_none() {
            body.push_str(&format!(
                "\n\nThis {} was not identified on Modrinth, so it may \
                 not be re-downloadable.",
                match m.kind {
                    Kind::Mod => "jar",
                    Kind::Shader => "pack",
                }
            ));
        }
        if !dependents.is_empty() {
            body.push_str(&format!(
                "\n\n{} require{} {}. {} will stop working.",
                dependents.join(", "),
                if dependents.len() == 1 { "s" } else { "" },
                m.title,
                if dependents.len() == 1 { "It" } else { "They" },
            ));
        }

        let dialog = adw::AlertDialog::new(Some(&format!("Uninstall {}?", m.title)), Some(&body));
        dialog.add_responses(&[("cancel", "Cancel"), ("uninstall", "Move to Trash")]);
        dialog.set_response_appearance("uninstall", adw::ResponseAppearance::Destructive);
        // Cancel is the default: the button sits next to the enable
        // switch, and a misclick followed by Enter should do nothing.
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let app = self.clone();
        let entry = m.clone();
        dialog.choose(&self.window, gio::Cancellable::NONE, move |response| {
            if response != "uninstall" {
                return;
            }
            match gio::File::for_path(&entry.path).trash(gio::Cancellable::NONE) {
                Ok(()) => {
                    // Local removal and re-render, not a rescan: a
                    // rescan re-hashes every jar and hits the Modrinth
                    // API, which is slow payment for removing one file.
                    app.mods.borrow_mut().retain(|o| o.path != entry.path);
                    app.render_installed();
                    app.toast(&format!("{} moved to the trash", entry.title));
                }
                Err(e) => app.toast(&format!("Could not move {} to the trash: {e}", entry.title)),
            }
        });
    }

    fn show_detail(self: &Rc<Self>, m: &ModEntry) {
        let mut text = String::new();
        if !m.description.is_empty() {
            text.push_str(&format!("{}\n\n", m.description));
        }
        if let Some(a) = &m.available {
            if !a.changelog.is_empty() {
                text.push_str(&format!("Changelog for {}:\n{}\n\n", a.number, a.changelog));
            }
        }
        if !m.body.is_empty() {
            // Modrinth bodies are Markdown; shown as readable plain text.
            text.push_str(&m.body);
        }
        if text.is_empty() {
            text = match m.kind {
                Kind::Mod => "This jar was not identified on Modrinth. It may be from CurseForge, a local build, or modified after download — the hash has to match exactly.".into(),
                Kind::Shader if m.is_folder => "This is a folder pack. A folder has no single file to hash, so it cannot be identified on Modrinth or checked for updates. It may be from CurseForge or a local pack.".into(),
                Kind::Shader => "This pack was not identified on Modrinth. It may be from CurseForge, a local build, or modified after download — the hash has to match exactly.".into(),
            };
        }
        let label = gtk4::Label::builder()
            .label(&text)
            .wrap(true)
            .xalign(0.0)
            .yalign(0.0)
            .selectable(true)
            .build();
        let scroll = gtk4::ScrolledWindow::builder()
            .child(&label)
            .vexpand(true)
            .build();
        scroll.set_margin_start(18);
        scroll.set_margin_end(18);
        scroll.set_margin_bottom(18);
        let dialog = adw::Dialog::builder()
            .title(&m.title)
            .content_width(640)
            .content_height(560)
            .child(&adw::ToolbarView::builder().content(&scroll).build())
            .build();
        if let Some(tv) = dialog.child().and_downcast::<adw::ToolbarView>() {
            tv.add_top_bar(&adw::HeaderBar::new());
        }
        dialog.present(Some(&self.window));
    }

    fn render_results(
        self: &Rc<Self>,
        hits: Vec<SearchHit>,
        searched: &Settings,
        kind: Kind,
    ) {
        while let Some(c) = self.results.first_child() {
            self.results.remove(&c);
        }
        if hits.is_empty() {
            self.results.append(
                &adw::ActionRow::builder()
                    .title(match kind {
                        Kind::Mod => format!(
                            "No results for {} / {}",
                            searched.target,
                            loader_display(&searched.loader)
                        ),
                        Kind::Shader => format!("No results for {}", searched.target),
                    })
                    .subtitle(match kind {
                        Kind::Mod => "Mods without a build for this version don't show up.",
                        Kind::Shader => {
                            "Shaderpacks without a build for this version don't show up."
                        }
                    })
                    .build(),
            );
        }
        for h in hits {
            let row = adw::ActionRow::builder()
                .title(&h.title)
                .subtitle(format!(
                    "{} · {} downloads\n{}",
                    h.author, h.downloads, h.description
                ))
                .build();
            let img = match &h.icon_path {
                Some(p) => gtk4::Image::from_file(p),
                None => gtk4::Image::from_icon_name("application-x-addon-symbolic"),
            };
            img.set_pixel_size(40);
            row.add_prefix(&img);
            // Installed means installed as the same kind: a project
            // in the mods folder does not make its shaderpack (or
            // the reverse) count as installed.
            let already = self
                .mods
                .borrow()
                .iter()
                .any(|m| m.kind == kind && m.project_id.as_deref() == Some(&h.project_id));
            let b = gtk4::Button::with_label(if already { "Installed" } else { "Install" });
            b.set_sensitive(!already);
            if !already {
                b.add_css_class("suggested-action");
            }
            b.set_valign(gtk4::Align::Center);
            let app = self.clone();
            let id = h.project_id.clone();
            let title = h.title.clone();
            b.connect_clicked(move |_| {
                app.sync_settings();
                let cfg = app.cfg.borrow().clone();
                // Both kinds' installed sets: the project itself is
                // checked against the kind that was searched, and
                // each dependency against its own kind.
                let mods_now = app.mods.borrow();
                let installed = InstalledSets {
                    mods: mods_now
                        .iter()
                        .filter(|m| m.kind == Kind::Mod)
                        .filter_map(|m| m.project_id.clone())
                        .collect(),
                    shaders: mods_now
                        .iter()
                        .filter(|m| m.kind == Kind::Shader)
                        .filter_map(|m| m.project_id.clone())
                        .collect(),
                };
                drop(mods_now);
                let (id, title) = (id.clone(), title.clone());
                app.run_job(move || {
                    let mut done = Vec::new();
                    let mut skipped = Vec::new();
                    install_project(
                        &id,
                        &cfg,
                        kind,
                        &installed,
                        &mut HashSet::new(),
                        &mut done,
                        &mut skipped,
                    )?;
                    let mut msg = format!(
                        "Installed {title} ({} file(s), dependencies included)",
                        done.len()
                    );
                    if !skipped.is_empty() {
                        msg.push_str(&format!(
                            "; skipped {} (a type KordMods cannot install)",
                            skipped.join(", ")
                        ));
                    }
                    Ok(msg)
                });
            });
            row.add_suffix(&b);
            self.results.append(&row);
        }
    }

    fn settings_dialog(self: &Rc<Self>) {
        let cfg = self.cfg.borrow().clone();
        let dir = adw::EntryRow::builder()
            .title("Mods folder")
            .text(cfg.mods_dir.display().to_string())
            .build();
        // Not a setting of its own: the shaderpacks folder always
        // sits next to the mods folder. Shown so it is no mystery
        // where shaderpacks live.
        let shaders_row = adw::ActionRow::builder()
            .title("Shaderpacks folder")
            .subtitle(shaders_dir(&cfg).display().to_string())
            .build();
        let group = adw::PreferencesGroup::builder()
            .title("Minecraft")
            .description("Target version and loader are in the main window. No account or API key is needed.")
            .build();
        group.add(&dir);
        group.add(&shaders_row);
        let page = adw::PreferencesPage::new();
        page.add(&group);
        let dialog = adw::PreferencesDialog::builder().title("Settings").build();
        dialog.add(&page);
        let app = self.clone();
        dialog.connect_closed(move |_| {
            let p = PathBuf::from(dir.text().trim());
            if !p.as_os_str().is_empty() {
                app.cfg.borrow_mut().mods_dir = p;
                app.cfg.borrow().save();
                app.refresh();
            }
        });
        dialog.present(Some(&self.window));
    }
}

fn build_ui(application: &adw::Application) {
    let cfg = Settings::load();
    let (tx, rx) = mpsc::channel::<Msg>();

    let installed = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .build();
    installed.add_css_class("boxed-list");
    let results = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .build();
    results.add_css_class("boxed-list");
    let summary = gtk4::Label::builder().xalign(0.0).wrap(true).build();
    summary.add_css_class("dim-label");
    let spinner = gtk4::Spinner::new();
    spinner.set_visible(false);
    let target_entry = gtk4::Entry::builder()
        .text(&cfg.target)
        .width_chars(8)
        .tooltip_text("Target Minecraft version")
        .build();
    let loader_drop = gtk4::DropDown::from_strings(&LOADERS);
    loader_drop.set_selected(LOADERS.iter().position(|l| *l == cfg.loader).unwrap_or(0) as u32);

    let refresh_b = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_b.set_tooltip_text(Some("Rescan"));
    let update_all = gtk4::Button::with_label("Update All");
    let switch_b = gtk4::Button::with_label("Switch When Ready");
    switch_b.add_css_class("suggested-action");
    switch_b.set_tooltip_text(Some(
        "Update everything, but only if every known mod and shaderpack has a build for the target",
    ));

    let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    controls.append(&gtk4::Label::new(Some("Target")));
    controls.append(&target_entry);
    controls.append(&loader_drop);
    controls.append(&refresh_b);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    controls.append(&spacer);
    controls.append(&update_all);
    controls.append(&switch_b);

    let installed_page = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    installed_page.set_margin_start(14);
    installed_page.set_margin_end(14);
    installed_page.set_margin_top(12);
    installed_page.set_margin_bottom(14);
    installed_page.append(&controls);
    installed_page.append(&summary);
    installed_page.append(
        &gtk4::ScrolledWindow::builder()
            .child(&installed)
            .vexpand(true)
            .build(),
    );

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text("Search Modrinth")
        .hexpand(true)
        .build();
    let search_b = gtk4::Button::with_label("Search");
    search_b.add_css_class("suggested-action");
    // What kind of project to search for. A group of two toggles:
    // pressing one releases the other, and Mods starts active.
    let kind_mods = gtk4::ToggleButton::with_label("Mods");
    let kind_shaders = gtk4::ToggleButton::with_label("Shaderpacks");
    kind_shaders.set_group(Some(&kind_mods));
    kind_mods.set_active(true);
    let kind_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    kind_row.add_css_class("linked");
    kind_row.append(&kind_mods);
    kind_row.append(&kind_shaders);
    let search_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    search_row.append(&search_entry);
    search_row.append(&search_b);
    // The filter is strict on purpose, so name it here too: if a mod
    // does not show up, there is no build of it for this version.
    let search_target = gtk4::Label::builder()
        .label(format!(
            "Target — {} · {}",
            cfg.target,
            loader_display(&cfg.loader)
        ))
        .xalign(0.0)
        .build();
    search_target.add_css_class("heading");
    let search_hint = gtk4::Label::builder()
        .label("Mods without a build for this version won't show up.")
        .xalign(0.0)
        .wrap(true)
        .build();
    search_hint.add_css_class("caption");
    search_hint.add_css_class("dim-label");
    let search_heading = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    search_heading.append(&search_target);
    search_heading.append(&search_hint);
    let search_page = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    search_page.set_margin_start(14);
    search_page.set_margin_end(14);
    search_page.set_margin_top(12);
    search_page.set_margin_bottom(14);
    search_page.append(&search_heading);
    search_page.append(&kind_row);
    search_page.append(&search_row);
    search_page.append(
        &gtk4::ScrolledWindow::builder()
            .child(&results)
            .vexpand(true)
            .build(),
    );

    let stack = gtk4::Stack::new();
    stack.add_titled(&installed_page, Some("installed"), "Installed");
    stack.add_titled(&search_page, Some("search"), "Search");
    let switcher = gtk4::StackSwitcher::new();
    switcher.set_stack(Some(&stack));

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&switcher));
    header.pack_end(&spinner);
    let menu_b = gtk4::MenuButton::new();
    menu_b.set_icon_name("open-menu-symbolic");
    let menu = gtk4::gio::Menu::new();
    menu.append(Some("Settings"), Some("win.settings"));
    menu.append(Some("About KordMods"), Some("win.about"));
    menu_b.set_menu_model(Some(&menu));
    header.pack_end(&menu_b);

    let toasts = adw::ToastOverlay::new();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&stack));
    toasts.set_child(Some(&toolbar));

    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title("KordMods")
        .default_width(980)
        .default_height(720)
        .content(&toasts)
        .build();

    let app = Rc::new(App {
        window: window.clone(),
        toasts,
        installed,
        results,
        summary,
        search_target,
        search_hint,
        kind_mods,
        kind_shaders,
        spinner,
        target_entry,
        loader_drop,
        mods: RefCell::new(Vec::new()),
        cfg: RefCell::new(cfg),
        tx,
    });

    app.update_search_target();
    let a = app.clone();
    app.target_entry
        .connect_changed(move |_| a.update_search_target());
    let a = app.clone();
    app.loader_drop
        .connect_selected_notify(move |_| a.update_search_target());
    let a = app.clone();
    app.kind_mods
        .connect_toggled(move |_| a.update_search_target());
    let a = app.clone();
    app.kind_shaders
        .connect_toggled(move |_| a.update_search_target());

    let a = app.clone();
    refresh_b.connect_clicked(move |_| a.refresh());
    let a = app.clone();
    update_all.connect_clicked(move |_| {
        let cfg = a.cfg.borrow().clone();
        let list: Vec<_> = a
            .mods
            .borrow()
            .iter()
            .filter(|m| m.status() == "Update available")
            .cloned()
            .collect();
        if list.is_empty() {
            a.toast("Nothing to update");
            return;
        }
        a.run_job(move || {
            let mut n = 0;
            let mut errs = Vec::new();
            for e in &list {
                match update_entry(e, &cfg) {
                    Ok(_) => n += 1,
                    Err(x) => errs.push(x),
                }
            }
            if errs.is_empty() {
                Ok(format!("Updated {n} item(s)"))
            } else {
                Err(format!("Updated {n}; failed: {}", errs.join("; ")))
            }
        });
    });
    let a = app.clone();
    switch_b.connect_clicked(move |_| {
        let blocking: Vec<String> = a
            .mods
            .borrow()
            .iter()
            .filter(|m| m.status() == "No build yet")
            .map(|m| m.title.clone())
            .collect();
        if !blocking.is_empty() {
            a.toast(&format!(
                "Not ready — no {} build yet for: {}",
                a.cfg.borrow().target,
                blocking.join(", ")
            ));
            return;
        }
        let cfg = a.cfg.borrow().clone();
        let list: Vec<_> = a
            .mods
            .borrow()
            .iter()
            .filter(|m| m.status() == "Update available")
            .cloned()
            .collect();
        let unknown = a
            .mods
            .borrow()
            .iter()
            .filter(|m| m.status() == "Unknown")
            .count();
        a.run_job(move || {
            let mut n = 0;
            for e in &list {
                update_entry(e, &cfg)?;
                n += 1;
            }
            Ok(format!(
                "Switched: {n} item(s) updated{}",
                if unknown > 0 {
                    format!("; {unknown} unknown item(s) left alone")
                } else {
                    String::new()
                }
            ))
        });
    });
    let do_search = {
        let a = app.clone();
        let entry = search_entry.clone();
        move || {
            a.sync_settings();
            a.busy(true);
            let cfg = a.cfg.borrow().clone();
            let q = entry.text().to_string();
            // Read the type switch now, with the query: the results
            // belong to the kind that was searched, whenever they
            // come back.
            let kind = if a.kind_shaders.is_active() {
                Kind::Shader
            } else {
                Kind::Mod
            };
            let tx = a.tx.clone();
            std::thread::spawn(move || {
                let result = search_projects(&q, &cfg, kind);
                let _ = tx.send(Msg::Searched(result, cfg, kind));
            });
        }
    };
    let s2 = do_search.clone();
    search_b.connect_clicked(move |_| s2());
    search_entry.connect_activate(move |_| do_search());

    let settings_action = gtk4::gio::SimpleAction::new("settings", None);
    let a = app.clone();
    settings_action.connect_activate(move |_, _| a.settings_dialog());
    window.add_action(&settings_action);
    let about_action = gtk4::gio::SimpleAction::new("about", None);
    let a = app.clone();
    about_action.connect_activate(move |_, _| {
        adw::AboutDialog::builder()
            .application_name("KordMods")
            .application_icon("kordmods")
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("Andrew Kordula")
            .license_type(gtk4::License::Gpl30)
            .comments("A Modrinth mod and shaderpack manager for Minecraft. Mods and shaderpacks are identified by hash, updates are hash-verified, and no account is needed.")
            .build()
            .present(Some(&a.window));
    });
    window.add_action(&about_action);

    // Poll worker threads on the main loop.
    let a = app.clone();
    gtk4::glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
        while let Ok(msg) = rx.try_recv() {
            a.busy(false);
            match msg {
                Msg::Scanned(Ok(mods)) => {
                    *a.mods.borrow_mut() = mods;
                    a.render_installed();
                }
                Msg::Scanned(Err(e)) => {
                    a.summary.set_text(&e);
                    a.toast(&e);
                }
                Msg::Searched(Ok(hits), searched, kind) => {
                    a.render_results(hits, &searched, kind)
                }
                Msg::Searched(Err(e), _, _) => a.toast(&e),
                Msg::Done(Ok(text)) => {
                    a.toast(&text);
                    a.refresh();
                }
                Msg::Done(Err(e)) => {
                    a.toast(&e);
                    a.refresh();
                }
            }
        }
        gtk4::glib::ControlFlow::Continue
    });

    window.present();
    app.refresh();
}

fn main() {
    let application = adw::Application::builder().application_id(APP_ID).build();
    application.connect_activate(build_ui);
    application.run();
}
