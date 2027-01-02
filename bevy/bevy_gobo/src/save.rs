//! The `save` host module (G2): preferences and progress that outlive the game, with profiles.
//!
//! ```gobo
//! use save
//! let best = save::get_int("highscore", 0)          // the default when there is none
//! if score > best { save::set_int("highscore", score) }
//! save::set_float("prefs.audio.music", 0.4)         // `prefs.*` is shared by every profile
//! save::use_profile("ana")                          // another player's progress
//! ```
//!
//! **What is saved.** A value is an `int`, `float`, `bool` or `string` under a key. A key that
//! starts with `prefs.` is a preference (the same in every profile); any other key is progress
//! and belongs to the current profile (`"default"` until `save::use_profile`). One file holds it all.
//!
//! **Where.** `GoboSavePlugin::new("volley")` keeps `save.ron` under the platform's data
//! directory: `~/Library/Application Support/volley/` on macOS, `%APPDATA%\volley\` on Windows,
//! `$XDG_DATA_HOME/volley/` (or `~/.local/share/volley/`) elsewhere, the app's own folder on a phone, the browser's `localStorage` on the web. `GOBO_SAVE_PATH=<file>`
//! overrides the place for a run (a test, a check), [`GoboSavePlugin::at`] for a plugin, and
//! [`GoboSavePlugin::in_memory`] saves nothing. A file that does not parse is moved to `save.ron.bad`
//! and the game starts empty.
//!
//! **When.** Writes are coalesced: the file is written at most twice a second after a change, when
//! the app exits, and on `save::flush()`. It is written to a temporary file and renamed, so a crash
//! leaves the old one.
//!
//! **What the module keeps by itself.** The G1 input rebinds (`input::rebind`) are saved as
//! `prefs.input.<action>` and applied when the game starts again; the volumes and mutes of the
//! `audio` buses are `prefs.audio.<bus>` (a float) and `prefs.audio.<bus>.muted`; `prefs.audio.hrtf` and `prefs.audio.mute_unfocused` are the listening settings.
#![allow(non_snake_case)]
use crate::audio::{Bus, GoboAudio};
use crate::{GoboInput, HostCtx};
use bevy::app::AppExit;
use bevy::ecs::world::Mut;
use bevy::prelude::*;
use bevy::window::AppLifecycle;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DEFAULT_PROFILE: &str = "default";

/// A saved value.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum SaveValue {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
struct SaveFile {
    version: u32,
    /// The profile the game was in when it was saved.
    profile: String,
    prefs: BTreeMap<String, SaveValue>,
    profiles: BTreeMap<String, BTreeMap<String, SaveValue>>,
}

/// The saved state, for scripts and for Rust.
#[derive(Resource)]
pub struct GoboSave {
    path: Option<PathBuf>,
    file: SaveFile,
    profile: String,
    dirty: bool,
    /// Real seconds of the last write.
    last_write: f64,
    /// Writes so far (tests count them).
    pub writes: u64,
    input_seen: u64,
    audio_seen: u64,
}

fn is_pref(key: &str) -> bool {
    key.starts_with("prefs.")
}

impl GoboSave {
    fn new(path: Option<PathBuf>) -> GoboSave {
        let mut s = GoboSave {
            path,
            file: SaveFile {
                version: 1,
                ..SaveFile::default()
            },
            profile: DEFAULT_PROFILE.into(),
            dirty: false,
            last_write: f64::NEG_INFINITY,
            writes: 0,
            input_seen: 0,
            audio_seen: 0,
        };
        s.load();
        s
    }

    fn load(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let text = match place::read(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                warn!("save: cannot read {}: {e}", path.display());
                return;
            }
        };
        match ron::from_str::<SaveFile>(&text) {
            Ok(f) => {
                if !f.profile.is_empty() {
                    self.profile = f.profile.clone();
                }
                self.file = f;
                self.file.version = 1;
            }
            Err(e) => {
                let bad = path.with_extension("ron.bad");
                warn!(
                    "save: {} does not parse ({e}); it is kept as {} and the game starts empty",
                    path.display(),
                    bad.display()
                );
                place::rename(&path, &bad);
            }
        }
    }

    /// The file's place (`None` for an in-memory save).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The profile in use.
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// Every profile that has progress, and the current one even if it has none yet.
    pub fn profiles(&self) -> Vec<String> {
        let mut v: Vec<String> = self.file.profiles.keys().cloned().collect();
        if !v.contains(&self.profile) {
            v.push(self.profile.clone());
            v.sort();
        }
        v
    }

    /// Switch to another profile (a new one starts empty).
    pub fn use_profile(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() || name == self.profile {
            return;
        }
        self.profile = name.to_string();
        self.file.profile = self.profile.clone();
        self.dirty = true;
    }

    /// Forget a profile's progress.
    pub fn delete_profile(&mut self, name: &str) {
        if self.file.profiles.remove(name).is_some() {
            self.dirty = true;
        }
    }

    /// A value of another profile, read without switching to it (`prefs.*` keys are the shared ones).
    pub fn peek(&self, profile: &str, key: &str) -> Option<&SaveValue> {
        if is_pref(key) {
            self.file.prefs.get(key)
        } else {
            self.file.profiles.get(profile)?.get(key)
        }
    }

    /// Does this profile have any progress saved?
    pub fn has_profile(&self, name: &str) -> bool {
        self.file.profiles.contains_key(name)
    }

    fn scope(&self, key: &str) -> Option<&BTreeMap<String, SaveValue>> {
        if is_pref(key) {
            Some(&self.file.prefs)
        } else {
            self.file.profiles.get(&self.profile)
        }
    }

    pub fn get(&self, key: &str) -> Option<&SaveValue> {
        self.scope(key)?.get(key)
    }

    pub fn set(&mut self, key: &str, v: SaveValue) {
        if self.get(key) == Some(&v) {
            return;
        }
        let map = if is_pref(key) {
            &mut self.file.prefs
        } else {
            self.file.profiles.entry(self.profile.clone()).or_default()
        };
        map.insert(key.to_string(), v);
        self.dirty = true;
    }

    pub fn remove(&mut self, key: &str) {
        let map = if is_pref(key) {
            Some(&mut self.file.prefs)
        } else {
            self.file.profiles.get_mut(&self.profile)
        };
        if map.is_some_and(|m| m.remove(key).is_some()) {
            self.dirty = true;
        }
    }

    pub fn get_int(&self, key: &str, default: i64) -> i64 {
        match self.get(key) {
            Some(SaveValue::Int(i)) => *i,
            Some(SaveValue::Float(f)) => *f as i64,
            _ => default,
        }
    }
    pub fn get_float(&self, key: &str, default: f64) -> f64 {
        match self.get(key) {
            Some(SaveValue::Float(f)) => *f,
            Some(SaveValue::Int(i)) => *i as f64,
            _ => default,
        }
    }
    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        match self.get(key) {
            Some(SaveValue::Bool(b)) => *b,
            _ => default,
        }
    }
    pub fn get_string(&self, key: &str, default: &str) -> String {
        match self.get(key) {
            Some(SaveValue::Str(s)) => s.clone(),
            _ => default.to_string(),
        }
    }

    /// Write the file now (a no-op for an in-memory save).
    pub fn flush(&mut self) {
        self.dirty = false;
        let Some(path) = self.path.clone() else {
            return;
        };
        let text = match ron::ser::to_string_pretty(&self.file, ron::ser::PrettyConfig::default()) {
            Ok(t) => t,
            Err(e) => {
                warn!("save: cannot write the save: {e}");
                return;
            }
        };
        if let Err(e) = place::write(&path, &text) {
            warn!("save: cannot write {}: {e}", path.display());
            return;
        }
        self.writes += 1;
    }
}

/// Where the file is kept: on the disk. Never in the pack an exported game embeds: that one is only memory.
#[cfg(not(target_arch = "wasm32"))]
mod place {
    use std::io;
    use std::path::Path;

    pub fn read(path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    pub fn write(path: &Path, text: &str) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("ron.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    pub fn rename(from: &Path, to: &Path) {
        let _ = std::fs::rename(from, to);
    }
}

/// Where the file is kept: in the storage the browser has for the page's address (`localStorage`), under its path.
#[cfg(target_arch = "wasm32")]
mod place {
    use std::io;
    use std::path::Path;

    fn storage() -> io::Result<web_sys::Storage> {
        web_sys::window()
            .and_then(|w| w.local_storage().ok().flatten())
            .ok_or_else(|| io::Error::other("the browser keeps nothing for this page"))
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    pub fn read(path: &Path) -> io::Result<String> {
        storage()?
            .get_item(&key(path))
            .ok()
            .flatten()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    pub fn write(path: &Path, text: &str) -> io::Result<()> {
        storage()?
            .set_item(&key(path), text)
            .map_err(|_| io::Error::other("the browser's storage for this page is full"))
    }

    pub fn rename(from: &Path, to: &Path) {
        if let Ok(text) = read(from) {
            let _ = write(to, &text);
            let _ = storage().map(|s| s.remove_item(&key(from)));
        }
    }
}

/// The platform's data directory for an app (`save.ron` goes inside).
pub fn data_dir(app: &str) -> PathBuf {
    // the folder Android gives the app, which goes when the app is removed
    #[cfg(target_os = "android")]
    if let Some(dir) = bevy::android::ANDROID_APP
        .get()
        .and_then(|a| a.internal_data_path())
    {
        return dir.join(app);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        home.unwrap_or_default()
            .join("Library/Application Support")
            .join(app)
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or(home)
            .unwrap_or_default()
            .join(app)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|h| h.join(".local/share")))
            .unwrap_or_default()
            .join(app)
    }
}

/// What [`crate::GoboPlugin`] adds: the module, and a save that is never written, so that a script can
/// `use save` in any game and it works as a memory until the game adds a [`GoboSavePlugin`].
pub(crate) fn build(app: &mut App) {
    app.insert_resource(GoboSave::new(None));
}

/// Adds the save: `GoboSavePlugin::new("volley")`, after [`crate::GoboPlugin`] and the input map.
pub struct GoboSavePlugin {
    app: String,
    path: Option<PathBuf>,
    memory: bool,
}

impl GoboSavePlugin {
    /// A save under the platform's data directory, in a folder called `app`.
    pub fn new(app: &str) -> GoboSavePlugin {
        GoboSavePlugin {
            app: app.to_string(),
            path: None,
            memory: false,
        }
    }
    /// A save in this file.
    pub fn at(mut self, path: impl Into<PathBuf>) -> GoboSavePlugin {
        self.path = Some(path.into());
        self
    }
    /// A save that is never written (and starts empty).
    pub fn in_memory(mut self) -> GoboSavePlugin {
        self.memory = true;
        self
    }
}

fn pref_name_of(bus: Bus) -> String {
    format!("prefs.audio.{}", bus.name().to_ascii_lowercase())
}

/// Put the saved rebinds and volumes back (the first frame, when every plugin is built).
fn restore_prefs(
    mut save: ResMut<GoboSave>,
    input: Option<ResMut<GoboInput>>,
    audio: Option<ResMut<GoboAudio>>,
) {
    if let Some(mut input) = input {
        let keys: Vec<(String, String)> = save
            .file
            .prefs
            .iter()
            .filter_map(|(k, v)| match (k.strip_prefix("prefs.input."), v) {
                (Some(a), SaveValue::Str(s)) => Some((a.to_string(), s.clone())),
                _ => None,
            })
            .collect();
        for (action, specs) in keys {
            let specs: Vec<String> = specs.split('|').map(str::to_string).collect();
            if let Err(e) = input.restore(&action, &specs) {
                warn!("save: the saved binding of `{action}` is not used: {e}");
            }
        }
        save.input_seen = input.version();
    }
    if let Some(mut audio) = audio {
        for b in Bus::ALL {
            let key = pref_name_of(b);
            if let Some(SaveValue::Float(v)) = save.get(&key) {
                audio.set_volume(b, *v as f32);
            }
            if let Some(SaveValue::Bool(m)) = save.get(&format!("{key}.muted")) {
                audio.set_muted(b, *m);
            }
        }
        if let Some(SaveValue::Bool(on)) = save.get("prefs.audio.hrtf") {
            audio.set_hrtf(*on);
        }
        if let Some(SaveValue::Bool(on)) = save.get("prefs.audio.mute_unfocused") {
            audio.set_mute_unfocused(*on);
        }
        save.audio_seen = audio.version;
    }
}

/// Present when `GoboSavePlugin` keeps the preferences of the player in a file (without it the defaults of a game are just the starting volumes).
#[derive(Resource)]
pub(crate) struct PrefsSaved;

/// The default volumes of a game (`GoboAudio::set_default_volumes`), once the saved preferences are in: a bus the player never moved takes the default, one saved at the
/// old default (1.0) under an older version of the defaults takes the new one, one the player set to something else is left alone. The version is kept as `prefs.audio.defaults`.
fn apply_default_volumes(mut save: ResMut<GoboSave>, mut audio: ResMut<GoboAudio>) {
    let Some((version, volumes)) = audio.defaults.take() else {
        return;
    };
    let seen = match save.get("prefs.audio.defaults") {
        Some(SaveValue::Int(n)) => *n as u32,
        _ => 0,
    };
    for (bus, wanted) in volumes {
        let saved = match save.get(&pref_name_of(bus)) {
            Some(SaveValue::Float(v)) => Some(*v as f32),
            _ => None,
        };
        match saved {
            None => audio.set_volume(bus, wanted),
            Some(v) if seen < version && (v - 1.0).abs() < 0.005 => audio.set_volume(bus, wanted),
            Some(_) => {}
        }
    }
    if seen < version {
        save.set("prefs.audio.defaults", SaveValue::Int(i64::from(version)));
    }
}

/// With no save plugin the defaults are simply the starting volumes.
pub(crate) fn apply_default_volumes_unsaved(mut audio: ResMut<GoboAudio>) {
    let Some((_, volumes)) = audio.defaults.take() else {
        return;
    };
    for (bus, wanted) in volumes {
        audio.set_volume(bus, wanted);
    }
}

/// Keep the rebinds and the bus volumes in the save, and write it when it changed.
fn persist(
    mut save: ResMut<GoboSave>,
    input: Option<Res<GoboInput>>,
    audio: Option<Res<GoboAudio>>,
    time: Res<Time<Real>>,
    mut exits: MessageReader<AppExit>,
    mut life: MessageReader<AppLifecycle>,
) {
    if let Some(input) = input
        && input.version() != save.input_seen
    {
        save.input_seen = input.version();
        let rebound = input.rebound();
        let old: Vec<String> = save
            .file
            .prefs
            .keys()
            .filter(|k| k.starts_with("prefs.input."))
            .cloned()
            .collect();
        for k in old {
            save.remove(&k);
        }
        for (action, specs) in rebound {
            save.set(
                &format!("prefs.input.{action}"),
                SaveValue::Str(specs.join("|")),
            );
        }
    }
    if let Some(audio) = audio
        && audio.version != save.audio_seen
    {
        save.audio_seen = audio.version;
        for b in Bus::ALL {
            let key = pref_name_of(b);
            save.set(&key, SaveValue::Float(f64::from(audio.volume(b))));
            save.set(&format!("{key}.muted"), SaveValue::Bool(audio.is_muted(b)));
        }
        save.set("prefs.audio.hrtf", SaveValue::Bool(audio.listening().hrtf));
        save.set(
            "prefs.audio.mute_unfocused",
            SaveValue::Bool(audio.listening().mute_unfocused),
        );
    }
    let now = time.elapsed_secs_f64();
    // a phone stops an app that is in the background without a word: the last frame before is the last chance
    let leaves = life
        .read()
        .any(|l| matches!(l, AppLifecycle::WillSuspend | AppLifecycle::Suspended));
    let exiting = exits.read().count() > 0 || leaves;
    if save.dirty && (exiting || now - save.last_write >= 0.5) {
        save.last_write = now;
        save.flush();
    }
}

impl Plugin for GoboSavePlugin {
    fn build(&self, app: &mut App) {
        let path = if self.memory {
            None
        } else if let Some(p) = std::env::var_os("GOBO_SAVE_PATH").filter(|p| !p.is_empty()) {
            Some(PathBuf::from(p))
        } else {
            Some(
                self.path
                    .clone()
                    .unwrap_or_else(|| data_dir(&self.app).join("save.ron")),
            )
        };
        if !app.world().contains_resource::<crate::GoboRuntime>() {
            error!("save: add `GoboPlugin` before `GoboSavePlugin`");
            return;
        }
        app.insert_resource(GoboSave::new(path));
        app.insert_resource(PrefsSaved);
        app.add_systems(Startup, restore_prefs);
        app.add_systems(
            Update,
            apply_default_volumes
                .run_if(resource_exists::<GoboAudio>)
                .run_if(|a: Res<GoboAudio>| a.defaults.is_some()),
        );
        app.add_message::<AppLifecycle>();
        app.add_systems(Update, persist.after(crate::ScriptSet::Update));
    }
}

fn save(ctx: &HostCtx) -> Mut<'_, GoboSave> {
    ctx.world().resource_mut::<GoboSave>()
}

pub struct SaveApi;
#[gobo::module(name = "save", ctx = HostCtx)]
impl SaveApi {
    /// Save an `int` under `key`. A key that starts with `prefs.` is a preference shared by every profile; any other key is progress of the current profile.
    pub fn set_int(ctx: &mut HostCtx, key: String, value: i64) {
        save(ctx).set(&key, SaveValue::Int(value));
    }
    /// Save a `float` under `key`.
    pub fn set_float(ctx: &mut HostCtx, key: String, value: f64) {
        save(ctx).set(&key, SaveValue::Float(value));
    }
    /// Save a `bool` under `key`.
    pub fn set_bool(ctx: &mut HostCtx, key: String, value: bool) {
        save(ctx).set(&key, SaveValue::Bool(value));
    }
    /// Save a `string` under `key`.
    pub fn set_string(ctx: &mut HostCtx, key: String, value: String) {
        save(ctx).set(&key, SaveValue::Str(value));
    }
    /// The `int` saved under `key`, or `default` when there is none (or it is not a number).
    pub fn get_int(ctx: &mut HostCtx, key: String, default: i64) -> i64 {
        save(ctx).get_int(&key, default)
    }
    /// The `float` saved under `key`, or `default`.
    pub fn get_float(ctx: &mut HostCtx, key: String, default: f64) -> f64 {
        save(ctx).get_float(&key, default)
    }
    /// The `bool` saved under `key`, or `default`.
    pub fn get_bool(ctx: &mut HostCtx, key: String, default: bool) -> bool {
        save(ctx).get_bool(&key, default)
    }
    /// The `string` saved under `key`, or `default`.
    pub fn get_string(ctx: &mut HostCtx, key: String, default: String) -> String {
        save(ctx).get_string(&key, &default)
    }
    /// Is there a value under `key`?
    pub fn has(ctx: &mut HostCtx, key: String) -> bool {
        save(ctx).get(&key).is_some()
    }
    /// Forget the value under `key`.
    pub fn forget(ctx: &mut HostCtx, key: String) {
        save(ctx).remove(&key);
    }
    /// Switch to another player's progress (a new profile starts empty). Preferences stay.
    pub fn use_profile(ctx: &mut HostCtx, name: String) {
        save(ctx).use_profile(&name);
    }
    /// The profile in use (`"default"` until `use_profile`).
    pub fn profile(ctx: &mut HostCtx) -> String {
        save(ctx).profile().to_string()
    }
    /// Every profile that has progress.
    pub fn profiles(ctx: &mut HostCtx) -> Vec<String> {
        save(ctx).profiles()
    }
    /// Forget a profile's progress.
    pub fn delete_profile(ctx: &mut HostCtx, name: String) {
        save(ctx).delete_profile(&name);
    }
    /// The `string` another profile saved under `key`, without switching to it (a title screen that shows every life).
    pub fn peek_string(ctx: &mut HostCtx, profile: String, key: String, default: String) -> String {
        match save(ctx).peek(&profile, &key) {
            Some(SaveValue::Str(s)) => s.clone(),
            _ => default,
        }
    }
    /// The `float` another profile saved under `key`, or `default`.
    pub fn peek_float(ctx: &mut HostCtx, profile: String, key: String, default: f64) -> f64 {
        match save(ctx).peek(&profile, &key) {
            Some(SaveValue::Float(f)) => *f,
            Some(SaveValue::Int(i)) => *i as f64,
            _ => default,
        }
    }
    /// The `int` another profile saved under `key`, or `default`.
    pub fn peek_int(ctx: &mut HostCtx, profile: String, key: String, default: i64) -> i64 {
        match save(ctx).peek(&profile, &key) {
            Some(SaveValue::Int(i)) => *i,
            Some(SaveValue::Float(f)) => *f as i64,
            _ => default,
        }
    }
    /// The `bool` another profile saved under `key`, or `default`.
    pub fn peek_bool(ctx: &mut HostCtx, profile: String, key: String, default: bool) -> bool {
        match save(ctx).peek(&profile, &key) {
            Some(SaveValue::Bool(b)) => *b,
            _ => default,
        }
    }
    /// Does this profile have progress saved (a profile that was only switched to does not)?
    pub fn has_profile(ctx: &mut HostCtx, name: String) -> bool {
        save(ctx).has_profile(&name)
    }
    /// Write the file now instead of at the next coalesced write.
    pub fn flush(ctx: &mut HostCtx) {
        save(ctx).flush();
    }
}
