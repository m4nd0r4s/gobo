//! `bevy_gobo`: Gobo behaviours, systems and hot reload in Bevy.
//!
//! * [`GoboPlugin`] adds the [`GoboRuntime`] resource and the **script stage**: an exclusive
//!   system that runs, in this order, the pending reloads, `on start`, the script systems,
//!   `on change`, `on update` in bulk, and the events and messages scripts sent (`on destroy`
//!   follows after the stage's despawns). `fixed_update` runs in `FixedUpdate`, `late_update` in
//!   `PostUpdate` after transform propagation.
//! * A `behaviour` is a real Bevy component (one dynamic component per behaviour type, a
//!   generational handle) whose state lives in a dense arena the VM runs in bulk.
//! * Rust components become visible to scripts with `app.register_gobo_component::<T>()`
//!   (`#[derive(GoboData)]`, the fast path), `register_gobo_reflected::<T>()` (no derive, through
//!   reflection) or the built-in `Transform`; [`goboi_from_registry`] writes the `.goboi`
//!   interface of everything the type registry holds.
//! * [`GoboWorld`] is the world API: load and reload scripts, attach behaviours with a scene's
//!   RON blob, read and write exports, enable and disable, resume a faulted behaviour.
#![allow(unsafe_code)]
mod audio;
mod camera;
mod codec;
mod columns;
mod debug;
mod facts;
mod host;
mod input;
mod log;
mod relay;
mod runtime;
mod save;
mod scripts;
mod state;
pub mod text;

/// Mount the pack a web or Android build embeds (`GOBO_PACK` at build time; see `build.rs` and
/// `gobo_core::vfs`), once. Empty on a desktop build: the files come from the disk.
pub fn mount_embedded_pack() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        static PACK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/gobo.pack"));
        match gobo_core::vfs::mount_pack(PACK) {
            Ok(0) => {}
            Ok(n) => info!("mounted the embedded pack: {n} files"),
            Err(e) => error!("the embedded pack: {e}"),
        }
    });
}
pub mod testing;

pub use audio::{
    AudioBackend, AudioSample, AudioStats, BLOCK, Bus, Channel, DuckSpec, EchoSettings, GoboAudio,
    GoboListener, GoboVoice, Group, ListenerRig, Listening, LoopSound, MAX_VOICES, Meters,
    MixState, MusicTrack, OFFLINE_RATE, OPEN_HZ, Occluder, Occlusion, OfflineAudio, Place, Played,
    SILENT_DB, STEM_EXTENSION, SfxSound, Sound, Spatial, StreamedOgg, Vantage, VoiceInfo,
    VoiceLimit, default_states, level_db, write_wav,
};
pub use camera::{CameraRig, main_camera, screen_to_world, world_to_screen};
pub use codec::*;
pub use debug::{GoboDebugPlugin, GoboDebugServer};
pub use facts::Fact;
pub use host::HostCtx;
pub use input::{
    ActionDef, ActionKind, ActionState, Binding, GoboInput, GoboInputPlugin, InputActionSet,
    InputFromText, InputLive, LiveAction,
};
pub use log::LogRouter;
pub use relay::{Away, EventRelay, Outgoing, Proxy, Shared};
pub use runtime::*;
// Explicit so it wins over the `State` of bevy_state (a glob of the prelude below).
pub use runtime::State;
pub use save::{GoboSave, GoboSavePlugin, SaveValue, data_dir};
pub use scripts::GoboScriptsPlugin;
pub use state::{
    GoboComputed, GoboState, GoboStates, GoboSub, MAX_COMPUTED, MAX_ROOTS, MAX_STATES, MAX_SUBS,
    StateVal,
};

use bevy::ecs::component::Mutable;
use bevy::prelude::*;
use bevy::reflect::GetTypeRegistration;
use gobo::GoboData;
use gobo_core::schema::{TypeRef, Value};
use std::any::TypeId;
use std::collections::HashMap;
use std::sync::Arc;

/// Where the script stages sit, for ordering Rust systems around them
/// (`my_system.before(ScriptSet::Update)`).
#[derive(SystemSet, Clone, Debug, Hash, PartialEq, Eq)]
pub enum ScriptSet {
    Update,
    FixedUpdate,
    PostUpdate,
}

/// Only the audio engine of [`GoboPlugin`]: the `GoboAudio` resource, the graph, the voices and the backend (`GOBO_AUDIO`
/// names it), with no scripts. For a tool that plays sounds (the Studio's sound editor); a game adds [`GoboPlugin`].
pub struct GoboAudioPlugin;

impl Plugin for GoboAudioPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Time<Real>>();
        audio::build(app);
    }
}

pub struct GoboPlugin;

impl Plugin for GoboPlugin {
    fn build(&self, app: &mut App) {
        mount_embedded_pack();
        let mut rt = GoboRuntime::new();
        rt.register_codec(Arc::new(TransformCodec::new(app.world_mut())));
        app.insert_resource(rt);
        state::build(app);
        app.init_resource::<Time<Real>>();
        audio::build(app);
        camera::build(app);
        save::build(app);
        app.add_systems(Update, script_stage.in_set(ScriptSet::Update));
        app.add_systems(
            FixedUpdate,
            script_fixed_stage.in_set(ScriptSet::FixedUpdate),
        );
        app.add_systems(
            PostUpdate,
            script_late_stage
                .in_set(ScriptSet::PostUpdate)
                .after(bevy::transform::TransformSystems::Propagate),
        );
        app.add_systems(Last, log_faults);
    }
}

/// `add_behaviour`, with the words of a spawn literal laid over the instance (see `OP_ATTACH`).
fn add_behaviour_init(
    world: &mut World,
    e: Entity,
    name: &str,
    scene_ron: Option<&str>,
    init: &[u64],
) -> Result<(), String> {
    let (mut words, cid) = {
        let rt = world.resource::<GoboRuntime>();
        (
            rt.instance_words(name, scene_ron)?,
            rt.behaviour_component(name)?,
        )
    };
    if !init.is_empty() {
        world
            .resource::<GoboRuntime>()
            .overlay_init(name, &mut words, init);
    }
    let rc_values = world
        .resource::<GoboRuntime>()
        .instance_rc(name, scene_ron)?;
    let mut rt = world.resource_mut::<GoboRuntime>();
    rt.stash_blob(e, name, words);
    rt.stash_rc(e, name, rc_values);
    let mut em = world
        .get_entity_mut(e)
        .map_err(|_| format!("{e} does not exist"))?;
    codec::insert_words(&mut em, cid, &[0]);
    Ok(())
}

/// Run `f` with the runtime taken out of the world (scripts get `&mut World`), then despawn what
/// scripts asked to despawn **with the runtime back in the world**, so that the behaviour
/// components' own hooks see it.
fn stage(world: &mut World, f: impl FnOnce(&mut GoboRuntime, &mut World)) {
    let (attaches, despawns) = world.resource_scope(|world, mut rt: Mut<GoboRuntime>| {
        let rt = rt.bypass_change_detection();
        f(rt, world);
        (rt.take_attaches(), rt.take_despawns())
    });
    // behaviours a script spawned or inserted attach now, with the runtime back in the world
    for (e, name, init) in attaches {
        if world.get_entity(e).is_ok()
            && let Err(why) = add_behaviour_init(world, e, &name, None, &init)
        {
            warn!("could not attach {name} to {e}: {why}");
        }
    }
    for e in despawns {
        if let Ok(em) = world.get_entity_mut(e) {
            em.despawn();
        }
    }
    world.resource_scope(|world, mut rt: Mut<GoboRuntime>| {
        rt.bypass_change_detection().run_destroy(world);
    });
}

fn script_stage(world: &mut World) {
    stage(world, |rt, w| rt.run_main(w));
}
fn script_fixed_stage(world: &mut World) {
    stage(world, |rt, w| rt.run_fixed(w));
}
fn script_late_stage(world: &mut World) {
    stage(world, |rt, w| rt.run_late(w));
}

/// Registering Rust types for scripts.
pub trait GoboAppExt {
    /// A component with `#[derive(GoboData)]`: scripts read and write it through direct field
    /// loads (no reflection).
    fn register_gobo_component<T>(&mut self) -> &mut Self
    where
        T: Component<Mutability = Mutable> + GoboData + Default;
    /// A reflected component of plain numbers and math types (`#[reflect(Component, Default)]`):
    /// no derive and no Rust change, read through `bevy_reflect` with the field indices resolved
    /// once.
    fn register_gobo_reflected<T>(&mut self) -> &mut Self
    where
        T: Component + Reflect + GetTypeRegistration + Default;
    /// An entity event with `#[derive(GoboData)]`: `on event(e: T)` handlers receive it.
    fn register_gobo_event<T>(&mut self) -> &mut Self
    where
        T: EntityEvent + GoboData + Clone + 'static;
    /// A Bevy `Message` with `#[derive(GoboData)]`, in both directions: a script's `send(M { .. })`
    /// writes it into Bevy's `Messages<M>` (a `MessageReader<M>` reads it, and so do the script's own
    /// `on message(m: M)` handlers), and a message Rust writes with a `MessageWriter<M>` reaches the
    /// scripts' `on message` handlers at the next script stage. It appears in the `.goboi` as a
    /// `@message`.
    fn register_gobo_message<T>(&mut self) -> &mut Self
    where
        T: Message + GoboData + Default + Clone + 'static;
}

impl GoboAppExt for App {
    fn register_gobo_component<T>(&mut self) -> &mut Self
    where
        T: Component<Mutability = Mutable> + GoboData + Default,
    {
        let codec = TypedCodec::<T>::new(self.world_mut());
        self.world_mut()
            .resource_mut::<GoboRuntime>()
            .register_codec(Arc::new(codec));
        self
    }

    fn register_gobo_reflected<T>(&mut self) -> &mut Self
    where
        T: Component + Reflect + GetTypeRegistration + Default,
    {
        self.register_type::<T>();
        self.world_mut().register_component::<T>();
        let registry = self.world().resource::<AppTypeRegistry>().clone();
        let built = {
            let world = self.world_mut();
            // the registry lock is released before the world is touched again
            let guard = registry.read();
            ReflectCodec::from_registry(world, &guard, TypeId::of::<T>())
        };
        match built {
            Ok(c) => self
                .world_mut()
                .resource_mut::<GoboRuntime>()
                .register_codec(Arc::new(c)),
            Err(e) => panic!("register_gobo_reflected: {e}"),
        }
        self
    }

    fn register_gobo_event<T>(&mut self) -> &mut Self
    where
        T: EntityEvent + GoboData + Clone + 'static,
    {
        self.world_mut()
            .resource_mut::<GoboRuntime>()
            .add_interface(&format!("@event {}", T::goboi()));
        self.add_observer(|ev: On<T>, mut rt: ResMut<GoboRuntime>| {
            let mut words = vec![0u64; T::SLOTS];
            ev.event().to_words(&mut words);
            rt.push_event(T::NAME, ev.event_target(), None, words, false);
        });
        self
    }

    fn register_gobo_message<T>(&mut self) -> &mut Self
    where
        T: Message + GoboData + Default + Clone + 'static,
    {
        self.add_message::<T>();
        {
            let mut rt = self.world_mut().resource_mut::<GoboRuntime>();
            rt.add_interface(&format!("@message {}", T::goboi()));
            rt.msg_writers.insert(
                T::NAME.to_string(),
                Arc::new(|w: &mut World, words: &[u64]| {
                    let mut m = T::default();
                    m.apply_words(words);
                    w.resource_mut::<Messages<T>>().write(m).id
                }),
            );
        }
        self.add_systems(
            Update,
            (|mut reader: MessageReader<T>, mut rt: ResMut<GoboRuntime>| {
                for (m, id) in reader.read_with_id() {
                    // what a script sent is not handed back to scripts
                    if rt.own_msgs.remove(&(T::NAME.to_string(), id.id)) {
                        continue;
                    }
                    let mut words = vec![0u64; T::SLOTS];
                    m.to_words(&mut words);
                    rt.ext_messages.push((T::NAME.to_string(), words));
                }
            })
            .before(ScriptSet::Update),
        );
        self
    }
}

/// The `.goboi` interface of the reflected components of a type registry, and why the others
/// were left out.
#[derive(Debug, Default)]
pub struct GoboiReport {
    pub text: String,
    /// `(type path, reason)` for each reflected component that cannot cross into Gobo.
    pub skipped: Vec<(String, String)>,
}

/// Generate the `.goboi` of every reflected component in the world's type registry: the
/// declarations the LSP and the type checker read, so a Rust component has typed fields in
/// scripts the moment it is registered.
pub fn goboi_from_registry(world: &World) -> GoboiReport {
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut report = GoboiReport::default();
    let mut entries: Vec<(String, TypeId)> = registry
        .iter()
        .filter(|r| r.data::<bevy::ecs::reflect::ReflectComponent>().is_some())
        .map(|r| (r.type_info().type_path().to_string(), r.type_id()))
        .collect();
    entries.sort();
    for (path, id) in entries {
        match ReflectCodec::goboi_of(&registry, id) {
            Ok(t) => report.text.push_str(&t),
            Err(e) => report.skipped.push((path, e)),
        }
    }
    report
}

// ---- the world API -------------------------------------------------------------------------------

/// Loading scripts and working with behaviours on a [`World`].
pub trait GoboWorld {
    /// Compile and swap in a script version, keeping state (the first call is the first load).
    fn gobo_load(&mut self, src: &str) -> ReloadReport;
    /// As [`GoboWorld::gobo_load`] for the files of a script root: each `.gobo` file under `dir` is
    /// a module (`bullets.gobo` is `bullets`, `enemies/formation.gobo` is `enemies::formation`).
    /// A directory that cannot be read is a rejected report.
    fn gobo_load_dir(&mut self, dir: &std::path::Path) -> ReloadReport;
    /// As [`GoboWorld::gobo_load_dir`] for sources already in memory (tests, an editor's buffers).
    fn gobo_load_project(&mut self, sources: &[gobo_core::project::ProjectSource]) -> ReloadReport;
    /// Write the `.goboi` of everything scripts can use (host components, events, modules) to
    /// `path`, if its text changed; returns whether it wrote.
    fn gobo_write_interface(&self, path: &std::path::Path) -> std::io::Result<bool>;
    /// Attach the behaviour `name` to `e`, with the sparse RON blob of a scene's exports
    /// (`(open_angle: 110.0)`); fields not in the blob keep their defaults. `Ref("path")`
    /// entity references resolve through [`GoboRuntime::set_scene_ids`].
    fn add_behaviour(
        &mut self,
        e: Entity,
        name: &str,
        scene_ron: Option<&str>,
    ) -> Result<(), String>;
    fn remove_behaviour(&mut self, e: Entity, name: &str) -> bool;
    /// The instance as a value (every field, `var`s included).
    fn behaviour_value(&self, e: Entity, name: &str) -> Option<Value>;
    /// The scene blob of the instance: only its exports, only those that differ from the
    /// defaults, entity references written as `Ref("path")`.
    fn behaviour_ron(&self, e: Entity, name: &str) -> Option<String>;
    /// Set one field (the Details panel's edit path; the arena is authoritative).
    fn set_behaviour_field(
        &mut self,
        e: Entity,
        name: &str,
        field: &str,
        v: Value,
    ) -> Result<(), String>;
    fn set_behaviour_enabled(&mut self, e: Entity, name: &str, on: bool) -> bool;
    /// Clear a fault: the behaviour runs again (*Resume* in the editor).
    fn resume_behaviour(&mut self, e: Entity, name: &str) -> bool;
    /// Insert the script `component` `name` from its RON.
    fn insert_script_component(&mut self, e: Entity, name: &str, ron: &str) -> Result<(), String>;
    fn script_component_value(&self, e: Entity, name: &str) -> Option<Value>;
    fn gobo_problems(&self) -> Vec<Problem>;
    /// Call a plain method of a behaviour instance now (`fn pause(var self)`): what a UI button's
    /// `on_click` does. See [`GoboRuntime::call_method`].
    fn call_behaviour_method(&mut self, e: Entity, name: &str, method: &str) -> Result<(), String>;
}

/// The in-memory form of a scene value: `Ref("path")` becomes the entity it names.
pub(crate) fn from_scene(
    ty: &TypeRef,
    v: Value,
    ids: &HashMap<String, Entity>,
) -> Result<Value, String> {
    Ok(match (ty, v) {
        (TypeRef::Entity, Value::Str(p) | Value::Ref(p)) if p.is_empty() => {
            Value::Int(Entity::PLACEHOLDER.to_bits() as i64)
        }
        (TypeRef::Entity, Value::Str(p) | Value::Ref(p)) => {
            let e = ids
                .get(p.as_str())
                .ok_or_else(|| format!("the entity reference `{p}` is not in the scene"))?;
            Value::Int(e.to_bits() as i64)
        }
        (TypeRef::Option(t), Value::Some(x)) => Value::Some(Box::new(from_scene(t, *x, ids)?)),
        (TypeRef::List(t), Value::List(xs)) => Value::List(
            xs.into_iter()
                .map(|x| from_scene(t, x, ids))
                .collect::<Result<_, _>>()?,
        ),
        (_, v) => v,
    })
}

/// The scene form of a value: entities by their id path.
fn to_scene(ty: &TypeRef, v: Value, rev: &HashMap<Entity, String>) -> Value {
    match (ty, v) {
        (TypeRef::Entity, Value::Int(bits)) => {
            let e = Entity::from_bits(bits as u64);
            Value::Str(rev.get(&e).cloned().unwrap_or_else(|| format!("#{bits}")))
        }
        (TypeRef::Option(t), Value::Some(x)) => Value::Some(Box::new(to_scene(t, *x, rev))),
        (TypeRef::List(t), Value::List(xs)) => {
            Value::List(xs.into_iter().map(|x| to_scene(t, x, rev)).collect())
        }
        (_, v) => v,
    }
}

impl GoboWorld for World {
    fn gobo_load(&mut self, src: &str) -> ReloadReport {
        self.resource_scope(|world, mut rt: Mut<GoboRuntime>| {
            rt.bypass_change_detection().load(world, src)
        })
    }

    fn gobo_load_dir(&mut self, dir: &std::path::Path) -> ReloadReport {
        // absolute paths: a debugger shows a file by its path
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        match gobo_core::project::discover(&dir) {
            Ok(sources) => self.gobo_load_project(&sources),
            Err(e) => ReloadReport {
                rejected: Some(e),
                ..ReloadReport::default()
            },
        }
    }

    fn gobo_load_project(&mut self, sources: &[gobo_core::project::ProjectSource]) -> ReloadReport {
        self.resource_scope(|world, mut rt: Mut<GoboRuntime>| {
            rt.bypass_change_detection().load_project(world, sources)
        })
    }

    fn gobo_write_interface(&self, path: &std::path::Path) -> std::io::Result<bool> {
        let text = scripts::interface_file(self.resource::<GoboRuntime>());
        if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
            return Ok(false);
        }
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, text)?;
        Ok(true)
    }

    fn add_behaviour(
        &mut self,
        e: Entity,
        name: &str,
        scene_ron: Option<&str>,
    ) -> Result<(), String> {
        add_behaviour_init(self, e, name, scene_ron, &[])
    }

    fn remove_behaviour(&mut self, e: Entity, name: &str) -> bool {
        let Ok(cid) = self.resource::<GoboRuntime>().behaviour_component(name) else {
            return false;
        };
        match self.get_entity_mut(e) {
            Ok(mut em) => {
                let had = em.contains_id(cid);
                em.remove_by_id(cid);
                had
            }
            Err(_) => false,
        }
    }

    fn behaviour_value(&self, e: Entity, name: &str) -> Option<Value> {
        self.resource::<GoboRuntime>().instance_value(e, name)
    }

    fn behaviour_ron(&self, e: Entity, name: &str) -> Option<String> {
        self.resource::<GoboRuntime>().instance_ron(e, name)
    }

    fn set_behaviour_field(
        &mut self,
        e: Entity,
        name: &str,
        field: &str,
        v: Value,
    ) -> Result<(), String> {
        self.resource_mut::<GoboRuntime>()
            .set_field(e, name, field, v)
    }

    fn set_behaviour_enabled(&mut self, e: Entity, name: &str, on: bool) -> bool {
        self.resource_mut::<GoboRuntime>().toggle(e, name, on)
    }

    fn resume_behaviour(&mut self, e: Entity, name: &str) -> bool {
        self.resource_mut::<GoboRuntime>().resume(e, name)
    }

    fn insert_script_component(&mut self, e: Entity, name: &str, ron: &str) -> Result<(), String> {
        let (words, codec) = self.resource::<GoboRuntime>().component_words(name, ron)?;
        let mut em = self
            .get_entity_mut(e)
            .map_err(|_| format!("{e} does not exist"))?;
        codec.insert(&mut em, &words);
        Ok(())
    }

    fn script_component_value(&self, e: Entity, name: &str) -> Option<Value> {
        self.resource::<GoboRuntime>()
            .component_value(self, e, name)
    }

    fn gobo_problems(&self) -> Vec<Problem> {
        self.resource::<GoboRuntime>().problems.clone()
    }

    fn call_behaviour_method(&mut self, e: Entity, name: &str, method: &str) -> Result<(), String> {
        self.resource_scope(|world, mut rt: Mut<GoboRuntime>| {
            rt.bypass_change_detection()
                .call_method(world, e, name, method)
        })
    }
}

impl GoboRuntime {
    pub(crate) fn behaviour_component(
        &self,
        name: &str,
    ) -> Result<bevy::ecs::component::ComponentId, String> {
        self.behaviour_cid(name)
            .ok_or_else(|| format!("no behaviour named `{name}` is loaded"))
    }
}

/// A behaviour or a system that trapped stops running. The Studio lists it; a game on its own
/// has only the log, so every fault is written there once.
fn log_faults(rt: Option<Res<GoboRuntime>>, mut told: Local<usize>) {
    let Some(rt) = rt else { return };
    // a reload or a resume took some off the list
    *told = (*told).min(rt.problems.len());
    for p in &rt.problems[*told..] {
        if p.kind != ProblemKind::Reload {
            error!(target: "gobo", "{} ({}) stopped: {}", p.subject, p.hook, p.message);
        }
    }
    *told = rt.problems.len();
}
