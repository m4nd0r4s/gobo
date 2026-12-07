//! Tests that run **inside a headless app** (L4b): `@test coro fn` functions that `wait` in game
//! time, spawn nothing themselves, and assert on what the world looks like afterwards.
//!
//! ```gobo
//! @test coro fn the_door_opens() {
//!     let door = entity::named("door_hall")
//!     door.trigger(Interacted {})
//!     wait(1.0)                                  // 64 frames of 1/64 s: simulated, not slept
//!     if let Some(d) = door.get<Door>() { assert(d.openness > 0.9, "the door should be open") }
//! }
//! ```
//!
//! ```ignore
//! let results = WorldTests::new(SCRIPT)
//!     .populate(|app| { /* spawn entities with Name, add_behaviour, insert components */ })
//!     .run(None)?;
//! ```
//!
//! Every test gets a **fresh app** (the script loaded, the entities populated), runs as a root
//! task (no owner, no instance) at a fixed `dt` of 1/64 s, and ends when it finishes (pass), traps
//! (an `assert` fails: the message and the line) or has not finished after [`MAX_FRAMES`].
use crate::{GoboPlugin, GoboRuntime, GoboWorld};
use bevy::prelude::*;

/// Frames of 1/64 s: ten simulated minutes.
pub const MAX_FRAMES: u64 = 64 * 600;

/// The outcome of one test.
#[derive(Clone, Debug)]
pub struct WorldTest {
    pub name: String,
    pub passed: bool,
    pub message: Option<String>,
    /// 1-based line and column of the failing instruction.
    pub location: Option<(u32, u32)>,
    /// Frames the app ran.
    pub frames: u64,
}

type Hook = Box<dyn Fn(&mut App)>;

/// A script's world tests and how to build the world they run in.
pub struct WorldTests {
    src: String,
    register: Vec<Hook>,
    populate: Vec<Hook>,
}

impl WorldTests {
    pub fn new(src: &str) -> WorldTests {
        WorldTests {
            src: src.to_string(),
            register: Vec::new(),
            populate: Vec::new(),
        }
    }
    /// Run before the script loads (register Rust components and events, add plugins).
    pub fn register(mut self, f: impl Fn(&mut App) + 'static) -> WorldTests {
        self.register.push(Box::new(f));
        self
    }
    /// Run after the script loads, before the test starts (spawn entities, attach behaviours).
    pub fn populate(mut self, f: impl Fn(&mut App) + 'static) -> WorldTests {
        self.populate.push(Box::new(f));
        self
    }

    fn fresh_app(&self) -> Result<App, String> {
        let mut app = App::new();
        app.add_plugins(GoboPlugin);
        app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 64.0);
        for f in &self.register {
            f(&mut app);
        }
        let r = app.world_mut().gobo_load(&self.src);
        if let Some(why) = r.rejected {
            return Err(why);
        }
        for f in &self.populate {
            f(&mut app);
        }
        Ok(app)
    }

    /// The names of the tests that can run in the app (coroutine tests whose name contains
    /// `filter`).
    pub fn list(&self, filter: Option<&str>) -> Result<Vec<(String, String)>, String> {
        let app = self.fresh_app()?;
        let rt = app.world().resource::<GoboRuntime>();
        Ok(rt
            .tests()
            .into_iter()
            .filter(|(_, n, coro)| *coro && filter.is_none_or(|f| n.contains(f)))
            .map(|(f, n, _)| (f, n))
            .collect())
    }

    /// Run the tests, each in a fresh app. `Err` is a script that does not load.
    pub fn run(&self, filter: Option<&str>) -> Result<Vec<WorldTest>, String> {
        let mut out = Vec::new();
        for (function, name) in self.list(filter)? {
            let mut app = self.fresh_app()?;
            let started = app
                .world_mut()
                .resource_mut::<GoboRuntime>()
                .spawn_root_task(&function);
            if let Err(e) = started {
                out.push(WorldTest {
                    name,
                    passed: false,
                    message: Some(e),
                    location: None,
                    frames: 0,
                });
                continue;
            }
            let mut frames = 0;
            let result = loop {
                app.update();
                frames += 1;
                let rt = app.world().resource::<GoboRuntime>();
                if let Some((m, l)) = rt.root_traps.first() {
                    break (false, Some(m.clone()), *l);
                }
                if rt.root_tasks_alive() == 0 {
                    break (true, None, None);
                }
                if frames >= MAX_FRAMES {
                    break (
                        false,
                        Some(format!(
                            "the test did not finish in {} simulated seconds",
                            MAX_FRAMES / 64
                        )),
                        None,
                    );
                }
            };
            out.push(WorldTest {
                name,
                passed: result.0,
                message: result.1,
                location: result.2,
                frames,
            });
        }
        Ok(out)
    }
}
