//! Scripts from a directory (L4d): every `.gobo` file under a script root is a module
//! (`scripts/bullets.gobo` is `bullets`, `scripts/enemies/formation.gobo` is `enemies::formation`),
//! loaded together, hot-reloaded when any of them changes, with the game's host interface written
//! next to them for the editor.
//!
//! ```ignore
//! app.add_plugins(GoboPlugin)
//!     .add_plugins(
//!         GoboScriptsPlugin::new("scripts")
//!             .watch()                              // reload when a file changes (dev builds)
//!             .write_interface("scripts/host.goboi"), // what the language server reads
//!     );
//! ```
//!
//! Scripts load in `PreStartup`, before any `Startup` system of the game.
//!
//! The reload goes through the same machinery as [`GoboRuntime::queue_reload`]: the whole program is
//! checked again, a program that does not compile is rejected with the old one still running,
//! and behaviour state is kept (a type that moves between files keeps its state through
//! `@was("old::Name")`).
use crate::{GoboRuntime, GoboWorld, ScriptSet};
use bevy::platform::time::Instant;
use bevy::prelude::*;
use gobo_core::project::{self, ProjectSource};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Loads a script root, optionally watches it, optionally writes the host interface.
pub struct GoboScriptsPlugin {
    dir: PathBuf,
    watch: Option<Duration>,
    interface: Option<PathBuf>,
    stub_from: Option<PathBuf>,
}

impl GoboScriptsPlugin {
    /// Scripts under `dir` (relative paths are the process's: use an absolute one for a game
    /// that can be started from elsewhere).
    pub fn new(dir: impl Into<PathBuf>) -> GoboScriptsPlugin {
        GoboScriptsPlugin {
            dir: dir.into(),
            watch: None,
            interface: None,
            stub_from: None,
        }
    }

    /// Poll the files twice a second and reload the program when any is added, removed or
    /// changed.
    pub fn watch(self) -> GoboScriptsPlugin {
        self.watch_every(Duration::from_millis(500))
    }

    pub fn watch_every(mut self, every: Duration) -> GoboScriptsPlugin {
        self.watch = Some(every);
        self
    }

    /// A build that has only part of the game's host (a server with no window, sound or screen): the scripts are the game's, and `interface` is the `.goboi` the full build
    /// wrote. What this build has not got is stubbed, a function doing nothing and giving zero (`GoboRuntime::stub_rest`). A missing file is an error in the log and
    /// the scripts will not compile.
    pub fn stub_rest_from(mut self, interface: impl Into<PathBuf>) -> GoboScriptsPlugin {
        self.stub_from = Some(interface.into());
        self
    }

    /// Write the game's `.goboi` (every host type and module scripts can use: `Transform`, the
    /// components registered with `register_gobo_component`, the host modules) to `path` at
    /// startup, only when its text changed. Put it under the script root, or anywhere in the
    /// workspace: the language server reads every `.goboi` it finds.
    pub fn write_interface(mut self, path: impl Into<PathBuf>) -> GoboScriptsPlugin {
        self.interface = Some(path.into());
        self
    }
}

#[derive(Resource)]
struct ScriptsWatch {
    dir: PathBuf,
    every: Duration,
    last: Instant,
    stamps: Vec<(PathBuf, SystemTime)>,
}

#[derive(Resource)]
struct ScriptsConfig {
    dir: PathBuf,
    interface: Option<PathBuf>,
    stub_from: Option<PathBuf>,
}

impl Plugin for GoboScriptsPlugin {
    fn build(&self, app: &mut App) {
        crate::mount_embedded_pack();
        app.insert_resource(ScriptsConfig {
            dir: self.dir.clone(),
            interface: self.interface.clone(),
            stub_from: self.stub_from.clone(),
        });
        // before every `Startup` system, so a system that spawns behaviours finds them loaded
        app.add_systems(PreStartup, load_scripts);
        if let Some(every) = self.watch {
            app.insert_resource(ScriptsWatch {
                dir: self.dir.clone(),
                every,
                last: Instant::now(),
                stamps: stamps_of(&self.dir),
            });
            app.add_systems(Update, watch_scripts.before(ScriptSet::Update));
            app.add_systems(Update, log_reloads.after(ScriptSet::Update));
        }
    }
}

fn load_scripts(world: &mut World) {
    let (dir, interface, stub_from) = {
        let c = world.resource::<ScriptsConfig>();
        (c.dir.clone(), c.interface.clone(), c.stub_from.clone())
    };
    if let Some(path) = stub_from {
        match std::fs::read_to_string(&path) {
            Ok(text) => world.resource_mut::<GoboRuntime>().stub_rest(text),
            Err(e) => error!("cannot read the host interface {}: {e}", path.display()),
        }
    }
    // the interface first: the editor has it even when the scripts do not compile yet
    if let Some(path) = interface {
        match world.gobo_write_interface(&path) {
            Ok(true) => info!("wrote the host interface to {}", path.display()),
            Ok(false) => {}
            Err(e) => warn!("cannot write {}: {e}", path.display()),
        }
    }
    let report = world.gobo_load_dir(&dir);
    match report.rejected {
        Some(why) => error!("the scripts under {} do not compile:\n{why}", dir.display()),
        None => {
            info!("loaded the scripts under {}: {report}", dir.display());
            let stubbed = world.resource::<GoboRuntime>().stubbed();
            if !stubbed.is_empty() {
                let (modules, fns) = (stubbed.len(), stubbed.iter().map(|(_, n)| n).sum::<usize>());
                info!("stubbed host functions (no window, sound or screen here): {fns} in {modules} modules");
            }
        }
    }
}

/// `(path, modified)` of every `.gobo` file under `dir`, sorted.
fn stamps_of(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut out = Vec::new();
    fn walk(dir: &Path, depth: u32, out: &mut Vec<(PathBuf, SystemTime)>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && depth < 12 {
                walk(&p, depth + 1, out);
            } else if p.extension().is_some_and(|x| x == "gobo")
                && let Ok(m) = e.metadata().and_then(|m| m.modified())
            {
                out.push((p, m));
            }
        }
    }
    walk(dir, 0, &mut out);
    out.sort();
    out
}

fn watch_scripts(mut watch: ResMut<ScriptsWatch>, mut rt: ResMut<GoboRuntime>) {
    if watch.last.elapsed() < watch.every {
        return;
    }
    watch.last = Instant::now();
    let now = stamps_of(&watch.dir);
    if now == watch.stamps {
        return;
    }
    // a file may be half written: keep the old stamps (and try again) when the read fails
    let dir = std::fs::canonicalize(&watch.dir).unwrap_or_else(|_| watch.dir.clone());
    match project::discover(&dir) {
        Ok(sources) => {
            info!("scripts changed on disk: queueing a reload");
            watch.stamps = now;
            rt.queue_reload_project(sources);
        }
        Err(e) => warn!("cannot read the scripts yet: {e}"),
    }
}

/// Says what each reload did (or why it was refused) once, when the script stage applied it.
fn log_reloads(rt: Res<GoboRuntime>, mut seen: Local<Option<u64>>) {
    let Some(r) = &rt.last_report else { return };
    if *seen == Some(r.ms.to_bits()) {
        return;
    }
    let first = seen.is_none();
    *seen = Some(r.ms.to_bits());
    if first {
        return; // the load at startup is reported by `load_scripts`
    }
    match &r.rejected {
        Some(why) => error!("reload rejected, the old scripts keep running:\n{why}"),
        None => info!("reloaded: {r}"),
    }
}

/// The `.goboi` text written to disk: a comment saying where it comes from, then the interface.
pub(crate) fn interface_file(rt: &GoboRuntime) -> String {
    format!(
        "// The host interface of this game: every type and module the scripts can use.\n\
         // Written by bevy_gobo (GoboScriptsPlugin::write_interface); do not edit by hand.\n\
         // The language server reads it, so `Transform`, your components and host modules are known.\n{}",
        rt.goboi()
    )
}

impl GoboScriptsPlugin {
    /// Read the files of a script root (a convenience for tests and tools).
    pub fn read(dir: impl AsRef<Path>) -> Result<Vec<ProjectSource>, String> {
        project::discover(dir.as_ref())
    }
}
