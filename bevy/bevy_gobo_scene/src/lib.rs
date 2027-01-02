//! The `scene` and `asset` host modules (G2): scenes, prefabs and data assets from scripts, in the
//! formats Prism Studio writes.
//!
//! ```gobo
//! use scene
//! use asset
//! use math::Vec3
//!
//! asset::bind(asset::data_file("data/waves/wave_1.data.ron"))   // fills the `@resource struct Wave`
//! scene::change("levels/arena.scene.ron")                  // unload the current scene, load this one
//! scene::fade_to("levels/boss.scene.ron", 0.6)             // the same behind a fade to black and back
//! let e = scene::instantiate(asset::prefab("prefabs/bullet.prefab.ron"), Vec3::new(1.0, 2.0, 0.0))
//! ```
//!
//! **The same files as the Studio.** [`GoboScenePlugin`] reads `.scene.ron` and `.data.ron` with
//! `prism_scene`, the crate the Studio edits and spawns them with: prefabs, variants, instances
//! with `at:` and `overrides:`, the `parent:` chain of a data asset. A scene the game loads is the
//! scene the Studio opens, spawned by the same function.
//!
//! **Behaviours attach by themselves.** An entry such as `"ship::Ship": (speed: 9.0)` on a scene
//! entity (or in its prefab) is a Gobo behaviour: after every spawn each one is attached to its
//! entity with the exports the scene gives, `Ref("id")` exports resolved among that spawn's
//! entities. A game does not attach anything in Rust.
//!
//! **When things happen.** A script is in the middle of its stage when it calls these functions, so a
//! change of scene (and `asset::bind`) is carried out at the end of the stage; the new scene's
//! behaviours start with the next frame's. `scene::instantiate` and `scene::load` spawn at once and
//! give the entity back (their behaviours attach at the end of the stage too).
//! `scene::just_loaded()` is true for the frame after a scene was loaded, and a `SceneLoaded` message
//! is sent for the behaviours that handle it.
use bevy::asset::{AssetServer, LoadState, UntypedHandle};
use bevy::prelude::*;
use bevy_gobo::AudioSample;
use bevy_gobo::{GoboAppExt, GoboRuntime, GoboWorld, HostCtx, ScriptSet};
use gobo::{EntityId, GoboData};
use gobo_core::schema::Value as GValue;
use prism_scene::data::{self, DataAsset, DataLoader};
use prism_scene::patch::{Address, ROOT};
use prism_scene::resolve::{self, SceneLoader};
use prism_scene::sdm::{Instance, Role, Scene, SceneEntity};
use prism_scene::spawn::{SceneEntityId, SpawnOptions, SpawnedScene};
use prism_scene::{Value, format};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

// ---- the files ---------------------------------------------------------------------------------

type Stamp = Option<SystemTime>;
type Cache<T> = Mutex<HashMap<String, (Stamp, Result<T, String>)>>;

fn stamp(path: &Path) -> Stamp {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Scenes and data assets under the asset root, read again when the file changed.
pub struct Files {
    root: PathBuf,
    scenes: Cache<Arc<Scene>>,
    datas: Cache<Arc<DataAsset>>,
}

impl Files {
    pub fn new(root: impl Into<PathBuf>) -> Files {
        Files {
            root: root.into(),
            scenes: Mutex::default(),
            datas: Mutex::default(),
        }
    }
    /// The asset root: an asset path is a path under it.
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn stamp_of(&self, path: &str) -> Stamp {
        stamp(&self.root.join(path))
    }
}

fn cached<T: Clone>(
    cache: &Cache<T>,
    files: &Files,
    path: &str,
    read: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
    let now = files.stamp_of(path);
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, r)) = c.get(path)
        && *at == now
    {
        return r.clone();
    }
    let text =
        gobo_core::vfs::read_to_string(&files.root.join(path)).map_err(|e| format!("{path}: {e}"));
    let r = text.and_then(|t| read(&t).map_err(|e| format!("{path}: {e}")));
    c.insert(path.to_string(), (now, r.clone()));
    r
}

impl SceneLoader for Files {
    fn load(&self, path: &str) -> Result<Arc<Scene>, String> {
        cached(&self.scenes, self, path, |t| {
            format::read(t).map(Arc::new).map_err(|e| e.to_string())
        })
    }
}

impl DataLoader for Files {
    fn load(&self, path: &str) -> Result<Arc<DataAsset>, String> {
        cached(&self.datas, self, path, |t| {
            data::read(t).map(Arc::new).map_err(|e| e.to_string())
        })
    }
}

// ---- state -------------------------------------------------------------------------------------

/// Called after a scene is spawned, with the flattened scene and its root entity: what a game adds
/// that the generic spawner does not know (a material type that is not `Reflect`, say).
pub type SpawnHook = fn(&mut World, &Scene, Entity);

/// Marks an entity as part of the scene spawned under the root `.0` (it is despawned with it, even
/// when a system lifted it out of the root's hierarchy).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SceneMember(pub Entity);

/// A prefab spawned by `scene::instantiate` while the scene under the root `.0` was the current one:
/// it belongs to that scene, and `scene::change` takes it away with it (a unit summoned during a level
/// does not outlive the level).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnedIn(pub Entity);

/// "A scene was loaded": sent for `scene::change`, `scene::load` and `scene::fade_to`.
#[derive(Message, GoboData, Default, Clone)]
#[gobo(name = "SceneLoaded", module = "scene")]
pub struct SceneLoaded {
    /// How many entities the scene spawned.
    pub entities: i32,
}

enum Request {
    Change(String),
    Fade(String, f32),
    Bind(String),
}

struct Attach {
    scene: Scene,
    ids: HashMap<String, Entity>,
}

enum Phase {
    Out,
    In,
}

struct Fade {
    phase: Phase,
    t: f32,
    secs: f32,
    target: String,
    overlay: Entity,
}

struct Binding {
    path: String,
    /// The script resource the asset's `type:` named (`game::Wave`): one file at a time feeds it.
    resource: String,
    files: Vec<(String, Stamp)>,
}

/// The scenes, the files and what scripts asked for.
#[derive(Resource)]
pub struct GoboScenes {
    files: Files,
    hook: Option<SpawnHook>,
    current: Option<(String, Entity)>,
    /// The roots of the levels (`change`, `load`, `fade_to`): their members are the still world of the game, and their bounds are frozen once they are known.
    levels: Vec<Entity>,
    requests: Vec<Request>,
    attach: Vec<Attach>,
    fade: Option<Fade>,
    notify: Vec<i32>,
    binds: Vec<Binding>,
    preloaded: HashMap<String, UntypedHandle>,
    /// The frame counter: it moves at the end of the scene stage.
    tick: u64,
    loaded_for: Option<u64>,
    next_watch: f64,
    /// Scenes loaded so far (`change`, `fade_to`, `load`).
    pub loads: u64,
    /// Prefabs instantiated so far.
    pub instances: u64,
}

impl GoboScenes {
    /// The path of the current scene (`scene::change`), or `None`.
    pub fn current(&self) -> Option<&str> {
        self.current.as_ref().map(|(p, _)| p.as_str())
    }
    /// The root entity of the current scene.
    pub fn current_root(&self) -> Option<Entity> {
        self.current.as_ref().map(|(_, e)| *e)
    }
    /// Ask for a change of scene (carried out at the end of the next script stage).
    pub fn change(&mut self, path: &str) {
        self.requests.push(Request::Change(path.to_string()));
    }
    /// Is a change of the current scene asked for and not done yet (a `change`, or a fade still going out)?
    pub fn changing(&self) -> bool {
        self.requests
            .iter()
            .any(|r| matches!(r, Request::Change(_) | Request::Fade(..)))
            || self
                .fade
                .as_ref()
                .is_some_and(|f| matches!(f.phase, Phase::Out))
    }
    /// Ask to bind a data asset to the resource its `type:` names.
    pub fn bind(&mut self, path: &str) {
        self.requests.push(Request::Bind(path.to_string()));
    }
    pub fn files(&self) -> &Files {
        &self.files
    }

    /// A scene's flat form: prefabs, variants and instances resolved.
    fn resolve_scene(&self, path: &str) -> Result<Scene, String> {
        let scene = SceneLoader::load(&self.files, path)?;
        let r = resolve::resolve(&scene, &self.files);
        for p in &r.problems {
            warn!("{path}: {p:?}");
        }
        Ok(r.scene)
    }
}

// ---- spawning ----------------------------------------------------------------------------------

/// The spawned entities under `root` by their scene id.
fn entities_under(world: &World, root: Entity) -> HashMap<String, Entity> {
    let mut found = HashMap::new();
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if let Some(kids) = world.get::<Children>(e) {
            stack.extend(kids.iter());
        }
        if let Some(id) = world.get::<SceneEntityId>(e) {
            found.insert(id.0.clone(), e);
        }
    }
    found
}

/// Spawn a flat scene under `root` with the Studio's spawner, mark its entities, and queue its
/// behaviours. Returns the entities by scene id.
fn spawn_flat(
    world: &mut World,
    sc: &mut GoboScenes,
    flat: &Scene,
    root: Entity,
) -> HashMap<String, Entity> {
    let report = prism_scene::spawn::spawn_scene(
        world,
        flat,
        root,
        &SpawnOptions {
            deactivate_cameras: false,
        },
    );
    // a field that does not exist leaves the whole component out: say so, or a sun that is not there is a riddle
    let file = world
        .get::<SpawnedScene>(root)
        .map_or_else(|| flat.name.clone(), |s| s.rel.clone());
    for (id, what) in &report.problems {
        error!("{file}: `{id}` is without a component: {what}");
    }
    if let Some(hook) = sc.hook {
        hook(world, flat, root);
    }
    let ids = entities_under(world, root);
    for &e in ids.values() {
        world.entity_mut(e).insert(SceneMember(root));
    }
    sc.attach.push(Attach {
        scene: flat.clone(),
        ids: ids.clone(),
    });
    ids
}

/// A new, empty root for a scene loaded from `path`.
fn new_root(world: &mut World, path: &str) -> Entity {
    world
        .spawn((
            Name::new("scene"),
            SpawnedScene {
                rel: path.to_string(),
            },
            Transform::default(),
            Visibility::default(),
        ))
        .id()
}

/// Despawn a scene's root and everything marked as its member.
fn unload(world: &mut World, root: Entity) {
    let members: Vec<Entity> = world
        .query::<(Entity, &SceneMember)>()
        .iter(world)
        .filter(|(_, m)| m.0 == root)
        .map(|(e, _)| e)
        .collect();
    // the prefabs instantiated while it was current, with their parts
    let spawned: Vec<Entity> = world
        .query::<(Entity, &SpawnedIn)>()
        .iter(world)
        .filter(|(_, s)| s.0 == root)
        .map(|(e, _)| e)
        .collect();
    let parts: Vec<Entity> = world
        .query::<(Entity, &SceneMember)>()
        .iter(world)
        .filter(|(_, m)| spawned.contains(&m.0))
        .map(|(e, _)| e)
        .collect();
    for e in members.into_iter().chain(parts).chain(spawned) {
        if let Ok(em) = world.get_entity_mut(e) {
            em.despawn();
        }
    }
    if let Ok(em) = world.get_entity_mut(root) {
        em.despawn();
    }
}

/// Load a scene as an extra root (it does not replace the current one). Returns the root.
fn load_scene(world: &mut World, sc: &mut GoboScenes, path: &str) -> Result<Entity, String> {
    let flat = sc.resolve_scene(path)?;
    let root = new_root(world, path);
    sc.levels.push(root);
    let ids = spawn_flat(world, sc, &flat, root);
    sc.loads += 1;
    sc.notify.push(ids.len() as i32);
    sc.loaded_for = Some(sc.tick + 1);
    info!("scene {path}: {} entities", ids.len());
    Ok(root)
}

/// Replace the current scene: the old one is unloaded after the new one has been read (a scene
/// that cannot be read leaves the old one in place).
fn change_scene(world: &mut World, sc: &mut GoboScenes, path: &str) {
    let flat = match sc.resolve_scene(path) {
        Ok(f) => f,
        Err(e) => {
            error!("scene::change: {e}");
            return;
        }
    };
    if let Some((_, old)) = sc.current.take() {
        unload(world, old);
    }
    let root = new_root(world, path);
    sc.levels.push(root);
    let ids = spawn_flat(world, sc, &flat, root);
    sc.current = Some((path.to_string(), root));
    sc.loads += 1;
    sc.notify.push(ids.len() as i32);
    sc.loaded_for = Some(sc.tick + 1);
    info!("scene {path}: {} entities", ids.len());
}

/// Spawn a prefab at `at` (a position) with overrides (`"root:Enemy.col"` to a RON value), through the
/// same resolver as an instance in a scene. Returns the instance's root entity.
fn instantiate(
    world: &mut World,
    sc: &mut GoboScenes,
    path: &str,
    at: Vec3,
    overrides: &[(String, String)],
) -> Result<Entity, String> {
    let mut inst = Instance {
        of: path.to_string(),
        patch: Default::default(),
    };
    inst.patch.sets.push((
        Address::field(
            &[ROOT.to_string()],
            "Transform",
            &["translation".to_string()],
        ),
        Value::Tuple(
            None,
            vec![
                Value::Float(f64::from(at.x)),
                Value::Float(f64::from(at.y)),
                Value::Float(f64::from(at.z)),
            ],
        ),
    ));
    for (addr, ron) in overrides {
        let a = Address::parse(addr).map_err(|e| e.to_string())?;
        let v = Value::parse(ron).map_err(|e| format!("override {addr}: {e}"))?;
        inst.patch.sets.push((a, v));
    }
    let host = Scene {
        role: Role::Level,
        name: path.to_string(),
        entities: vec![SceneEntity {
            id: "instance".into(),
            name: "instance".into(),
            parent: None,
            locked: false,
            components: Vec::new(),
            instance: Some(inst),
        }],
        ..Default::default()
    };
    let resolved = resolve::resolve(&host, &sc.files);
    for p in &resolved.problems {
        warn!("{path}: {p:?}");
    }
    if resolved.scene.entities.is_empty() {
        return Err(format!("{path}: nothing to spawn"));
    }
    let holder = new_root(world, path);
    let ids = spawn_flat(world, sc, &resolved.scene, holder);
    let Some(&e) = ids.get("instance") else {
        world.entity_mut(holder).despawn();
        return Err(format!("{path}: the instance has no root entity"));
    };
    // the prefab's root stands alone (not a child of the holder) and owns its parts
    world.entity_mut(e).remove::<ChildOf>();
    for &m in ids.values() {
        world.entity_mut(m).insert(SceneMember(e));
    }
    if let Some((_, current)) = &sc.current {
        world.entity_mut(e).insert(SpawnedIn(*current));
    }
    world.entity_mut(holder).despawn();
    sc.instances += 1;
    Ok(e)
}

/// A prefab writes `Ref("head")` about its own entities, and an instance of it called `boar` names them
/// `boar.head`: each reference of `entity` gets the name of the closest entity it can mean, from the
/// innermost prefab out to the scene. `Ref("root")` is the instance itself.
fn scope_refs(value: &mut Value, entity: &str, ids: &HashMap<String, Entity>) {
    match value {
        Value::Tuple(Some(kind), items) if kind == "Ref" => {
            let [Value::Str(name)] = items.as_mut_slice() else {
                return;
            };
            let mut scope = Some(entity);
            while let Some(at) = scope {
                let inside = format!("{at}.{name}");
                if ids.contains_key(&inside) {
                    *name = inside;
                    return;
                }
                let has_parts = || ids.keys().any(|k| k.starts_with(&format!("{at}.")));
                if name == ROOT && !ids.contains_key(ROOT) && has_parts() {
                    *name = at.to_string();
                    return;
                }
                scope = at.rsplit_once('.').map(|(outer, _)| outer);
            }
        }
        Value::Tuple(_, items) | Value::List(items) => {
            for item in items {
                scope_refs(item, entity, ids);
            }
        }
        Value::Struct(_, fields) => {
            for (_, field) in fields {
                scope_refs(field, entity, ids);
            }
        }
        Value::Map(pairs) => {
            for (_, item) in pairs {
                scope_refs(item, entity, ids);
            }
        }
        Value::Option(Some(inner)) => scope_refs(inner, entity, ids),
        _ => {}
    }
}

/// The scene's behaviour entries are the truth: every component an entity lists under a Gobo
/// behaviour's stable name (`"ship::Ship"`) is attached to the spawned entity with the exports
/// the entry gives.
fn attach_behaviours(world: &mut World, a: &Attach) {
    let Some(mut rt) = world.get_resource_mut::<GoboRuntime>() else {
        return;
    };
    rt.set_scene_ids(a.ids.clone());
    for e in &a.scene.entities {
        let Some(&entity) = a.ids.get(&e.id) else {
            continue;
        };
        if world.get_entity(entity).is_err() {
            continue;
        }
        for c in e.components.iter().filter(|c| c.ty.contains("::")) {
            let mut value = c.value.clone();
            scope_refs(&mut value, &e.id, &a.ids);
            let ron = value.to_ron();
            if let Err(err) = world.add_behaviour(entity, &c.ty, Some(&ron)) {
                error!("{}: behaviour {} not attached: {err}", e.id, c.ty);
            }
        }
    }
}

// ---- data assets -------------------------------------------------------------------------------

/// Read a data asset with its `parent:` chain: its type, its values as sparse RON, the files it came from.
fn read_data(files: &Files, path: &str) -> Result<(String, String, Vec<String>), String> {
    let asset = DataLoader::load(files, path)?;
    let r = data::resolve(&asset, path, files);
    for p in &r.problems {
        warn!("{path}: {p:?}");
    }
    let ty =
        r.ty.clone()
            .ok_or_else(|| format!("{path}: the data asset has no `type:`"))?;
    let mut deps = r.deps.clone();
    deps.push(path.to_string());
    Ok((ty, r.value.to_ron(), deps))
}

/// Write a data asset's values into the script resource its type names (`type: "Wave"` is
/// `game::Wave` or any one resource called `Wave`).
fn bind_data(world: &mut World, sc: &mut GoboScenes, path: &str) -> Result<(), String> {
    let (ty, ron, deps) = read_data(&sc.files, path)?;
    let short = ty.rsplit("::").next().unwrap_or(&ty).to_string();
    let names = world.resource::<GoboRuntime>().resource_names();
    let hits: Vec<&String> = names
        .iter()
        .filter(|n| **n == ty || n.rsplit("::").next() == Some(short.as_str()))
        .collect();
    let name = match hits.as_slice() {
        [one] => (*one).clone(),
        [] => {
            return Err(format!(
                "{path}: no script `@resource struct {short}` for its `type: \"{ty}\"`"
            ));
        }
        many => {
            return Err(format!(
                "{path}: `type: \"{ty}\"` is ambiguous: {}",
                many.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    };
    world
        .resource_mut::<GoboRuntime>()
        .set_resource(&name, &ron)
        .map_err(|e| format!("{path}: {name}: {e}"))?;
    let files: Vec<(String, Stamp)> = deps
        .into_iter()
        .map(|f| {
            let s = sc.files.stamp_of(&f);
            (f, s)
        })
        .collect();
    // a resource is fed by one file at a time: binding `data/difficulty/hard.data.ron` after
    // `normal.data.ron` (both `type: "Difficulty"`) hands the resource over, so saving the old file
    // later does not overwrite the new one
    sc.binds.retain(|b| b.resource != name || b.path == path);
    match sc.binds.iter_mut().find(|b| b.path == path) {
        Some(b) => b.files = files,
        None => sc.binds.push(Binding {
            path: path.to_string(),
            resource: name,
            files,
        }),
    }
    Ok(())
}

// ---- the stage ---------------------------------------------------------------------------------

fn overlay(world: &mut World) -> Entity {
    world
        .spawn((
            Name::new("fade"),
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.0)),
            GlobalZIndex(i32::MAX),
        ))
        .id()
}

fn set_alpha(world: &mut World, e: Entity, a: f32) {
    if let Some(mut bg) = world.get_mut::<BackgroundColor>(e) {
        bg.0 = Color::srgba(0.0, 0.0, 0.0, a);
    }
}

/// Bevy looks at every mesh each frame to see whether its asset changed (`calculate_bounds`: an asset-change filter that costs about a
/// microsecond a mesh, 2 ms of a frame for a city of seven thousand). The members of a level are the still world: their meshes are made
/// once, so once a member has its bounds it is told not to compute them again (`NoAutoAabb`). Prefabs (`instantiate`) keep the automatic bounds:
/// a creature's mesh can change.
#[allow(clippy::type_complexity)]
fn freeze_level_bounds(
    mut commands: Commands,
    mut scenes: ResMut<GoboScenes>,
    members: Query<
        (Entity, &SceneMember),
        (
            With<bevy::camera::primitives::Aabb>,
            Without<bevy::camera::visibility::NoAutoAabb>,
        ),
    >,
    alive: Query<(), With<SpawnedScene>>,
    mut off: Local<Option<bool>>,
) {
    // `GOBO_AUTO_BOUNDS=1` keeps Bevy's automatic bounds on everything (to measure what freezing saves)
    if *off.get_or_insert_with(|| std::env::var_os("GOBO_AUTO_BOUNDS").is_some())
        || scenes.levels.is_empty()
    {
        return;
    }
    for (e, member) in &members {
        if scenes.levels.contains(&member.0) {
            commands
                .entity(e)
                .try_insert(bevy::camera::visibility::NoAutoAabb);
        }
    }
    // a level that was taken away is forgotten
    if scenes.levels.iter().any(|root| !alive.contains(*root)) {
        scenes.levels.retain(|root| alive.contains(*root));
    }
}

fn scene_stage(world: &mut World) {
    let dt = world.resource::<Time<Real>>().delta_secs();
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    world.resource_scope(|world, mut sc: Mut<GoboScenes>| {
        let sc = &mut *sc;
        for r in std::mem::take(&mut sc.requests) {
            match r {
                Request::Bind(p) => {
                    if let Err(e) = bind_data(world, sc, &p) {
                        error!("asset::bind: {e}");
                    }
                }
                Request::Change(p) => change_scene(world, sc, &p),
                Request::Fade(p, secs) => {
                    if secs <= 0.0 {
                        change_scene(world, sc, &p);
                    } else if sc.fade.is_none() {
                        let o = overlay(world);
                        sc.fade = Some(Fade {
                            phase: Phase::Out,
                            t: 0.0,
                            secs,
                            target: p,
                            overlay: o,
                        });
                    }
                }
            }
        }
        // the fade
        if let Some(mut f) = sc.fade.take() {
            f.t += dt;
            let a = (f.t / f.secs).clamp(0.0, 1.0);
            let keep = match f.phase {
                Phase::Out => {
                    if f.t >= f.secs {
                        let target = f.target.clone();
                        change_scene(world, sc, &target);
                        f.phase = Phase::In;
                        f.t = 0.0;
                    }
                    set_alpha(world, f.overlay, a);
                    true
                }
                Phase::In => {
                    set_alpha(world, f.overlay, 1.0 - a);
                    if f.t >= f.secs {
                        if let Ok(em) = world.get_entity_mut(f.overlay) {
                            em.despawn();
                        }
                        false
                    } else {
                        true
                    }
                }
            };
            if keep {
                sc.fade = Some(f);
            }
        }
        // behaviours of what was spawned (this stage or a request above)
        for a in std::mem::take(&mut sc.attach) {
            attach_behaviours(world, &a);
        }
        for entities in std::mem::take(&mut sc.notify) {
            world.write_message(SceneLoaded { entities });
        }
        // data assets changed on disk are read again (twice a second)
        if now >= sc.next_watch {
            sc.next_watch = now + 0.5;
            let stale: Vec<String> = sc
                .binds
                .iter()
                .filter(|b| b.files.iter().any(|(f, s)| sc.files.stamp_of(f) != *s))
                .map(|b| b.path.clone())
                .collect();
            for p in stale {
                match bind_data(world, sc, &p) {
                    Ok(()) => info!("data reloaded: {p}"),
                    Err(e) => warn!("data not reloaded: {e}"),
                }
            }
        }
        sc.tick += 1;
    });
}

// ---- the plugin ----------------------------------------------------------------------------------

/// Adds the `scene` and `asset` modules: `GoboScenePlugin::new(assets_dir)`, after
/// [`bevy_gobo::GoboPlugin`] and before the scripts load.
pub struct GoboScenePlugin {
    root: PathBuf,
    hook: Option<SpawnHook>,
}

impl GoboScenePlugin {
    /// `root` is the asset root: `"levels/arena.scene.ron"` is `root/levels/arena.scene.ron`.
    pub fn new(root: impl Into<PathBuf>) -> GoboScenePlugin {
        GoboScenePlugin {
            root: root.into(),
            hook: None,
        }
    }
    /// A function called after each spawn with the flattened scene and the root (see [`SpawnHook`]).
    pub fn after_spawn(mut self, hook: SpawnHook) -> GoboScenePlugin {
        self.hook = Some(hook);
        self
    }
}

impl Plugin for GoboScenePlugin {
    fn build(&self, app: &mut App) {
        let Some(mut rt) = app.world_mut().get_resource_mut::<GoboRuntime>() else {
            error!("scene: add `GoboPlugin` before `GoboScenePlugin`");
            return;
        };
        rt.add_module(SceneApi::module());
        rt.add_module(AssetApi::module());
        app.register_gobo_message::<SceneLoaded>();
        app.init_resource::<Time<Real>>();
        app.insert_resource(GoboScenes {
            files: Files::new(&self.root),
            hook: self.hook,
            current: None,
            levels: Vec::new(),
            requests: Vec::new(),
            attach: Vec::new(),
            fade: None,
            notify: Vec::new(),
            binds: Vec::new(),
            preloaded: HashMap::new(),
            tick: 0,
            loaded_for: None,
            next_watch: 0.0,
            loads: 0,
            instances: 0,
        });
        app.add_systems(Update, scene_stage.after(ScriptSet::Update));
        app.add_systems(
            PostUpdate,
            freeze_level_bounds.after(bevy::camera::visibility::VisibilitySystems::CalculateBounds),
        );
    }
}

// ---- the modules ---------------------------------------------------------------------------------

fn scenes<'a>(ctx: &'a mut HostCtx) -> Mut<'a, GoboScenes> {
    ctx.world().resource_mut::<GoboScenes>()
}

/// The path an `Asset<..>` value names.
fn path_of(v: &GValue) -> Option<String> {
    match v {
        GValue::Int(i) => gobo_core::assets::path_of(*i as u64),
        GValue::Str(s) => Some(s.clone()),
        _ => None,
    }
}

fn vec3_of(v: &GValue) -> Vec3 {
    let get = |n: &str| match v {
        GValue::Struct(fs) => fs
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| match v {
                GValue::Float(f) => *f as f32,
                GValue::Int(i) => *i as f32,
                _ => 0.0,
            })
            .unwrap_or(0.0),
        _ => 0.0,
    };
    match v {
        GValue::Vec(c) if c.len() >= 3 => Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32),
        _ => Vec3::new(get("x"), get("y"), get("z")),
    }
}

pub struct SceneApi;
#[gobo::module(name = "scene", ctx = HostCtx)]
impl SceneApi {
    /// Unload the current scene and load this one (a `.scene.ron` the Studio wrote). It happens at the end of the frame; `SceneLoaded` and `scene::just_loaded()` tell the next frame it is there.
    pub fn change(ctx: &mut HostCtx, path: String) {
        scenes(ctx).change(&path);
    }
    /// As `change`, behind a fade to black and back: `seconds` out, the change, `seconds` in.
    pub fn fade_to(ctx: &mut HostCtx, path: String, seconds: f64) {
        scenes(ctx)
            .requests
            .push(Request::Fade(path, seconds as f32));
    }
    /// Load a scene on top of the current one, which stays (an overlay, a sub-level). Returns its root; `scene::unload(root)` takes it away.
    pub fn load(ctx: &mut HostCtx, path: String) -> Result<EntityId, String> {
        ctx.world()
            .resource_scope(|world, mut sc: Mut<GoboScenes>| load_scene(world, &mut sc, &path))
            .map(|e| EntityId(e.to_bits()))
    }
    /// Unload a scene loaded with `scene::load` (its root and everything in it).
    pub fn unload(ctx: &mut HostCtx, root: EntityId) {
        unload(ctx.world(), Entity::from_bits(root.0));
    }
    /// The path of the current scene, `""` before the first `change`.
    pub fn current(ctx: &mut HostCtx) -> String {
        scenes(ctx).current().unwrap_or_default().to_string()
    }
    /// Is a `change` or a `fade_to` on its way? The current scene is leaving: it is still there (its behaviours still run) until the change is carried out at the end of the frame, or until a fade is black. A behaviour of the old scene that would act on the new state (end a level, count a kill) holds while this is true.
    pub fn changing(ctx: &mut HostCtx) -> bool {
        scenes(ctx).changing()
    }
    /// Is this the first frame after a scene was loaded?
    pub fn just_loaded(ctx: &mut HostCtx) -> bool {
        let sc = scenes(ctx);
        sc.loaded_for == Some(sc.tick)
    }
    /// Spawn a prefab (a `.prefab.ron`, one root entity) at a position, now, and give back its root entity. Its behaviours attach at the end of the frame. It belongs to the current scene: `scene::change` takes it away. A prefab that cannot be read faults the calling system.
    #[gobo(values, sig = "(prefab: Asset<Prefab>, at: Vec3) -> Entity")]
    pub fn instantiate(ctx: &mut HostCtx, prefab: GValue, at: GValue) -> Result<GValue, String> {
        spawn(ctx, prefab, at, &[])
    }
    /// As `instantiate`, with overrides like an instance in a scene has: `{"root:Enemy.col": "3"}` sets a field of a component of the prefab's root entity (the value is RON text).
    #[gobo(
        values,
        sig = "(prefab: Asset<Prefab>, at: Vec3, overrides: Map<string, string>) -> Entity"
    )]
    pub fn instantiate_with(
        ctx: &mut HostCtx,
        prefab: GValue,
        at: GValue,
        overrides: GValue,
    ) -> Result<GValue, String> {
        let pairs: Vec<(String, String)> = match overrides {
            GValue::Map(m) => m
                .into_iter()
                .filter_map(|(k, v)| match (k, v) {
                    (GValue::Str(k), GValue::Str(v)) => Some((k, v)),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        spawn(ctx, prefab, at, &pairs)
    }
}

fn spawn(
    ctx: &mut HostCtx,
    prefab: GValue,
    at: GValue,
    overrides: &[(String, String)],
) -> Result<GValue, String> {
    let path = path_of(&prefab).ok_or("instantiate: that is not a prefab asset")?;
    let at = vec3_of(&at);
    ctx.world()
        .resource_scope(|world, mut sc: Mut<GoboScenes>| {
            instantiate(world, &mut sc, &path, at, overrides)
        })
        .map(|e| GValue::Int(e.to_bits() as i64))
}

pub struct AssetApi;
#[gobo::module(name = "asset", ctx = HostCtx)]
impl AssetApi {
    /// A sound asset (`.wav`, `.ogg`, ..) by its path under the asset root.
    #[gobo(values, sig = "(path: string) -> Asset<Audio>")]
    pub fn audio(ctx: &mut HostCtx, path: String) -> GValue {
        let _ = ctx;
        GValue::Str(path)
    }
    /// A prefab (a `.prefab.ron`) by its path.
    #[gobo(values, sig = "(path: string) -> Asset<Prefab>")]
    pub fn prefab(ctx: &mut HostCtx, path: String) -> GValue {
        let _ = ctx;
        GValue::Str(path)
    }
    /// A material (`.mat.ron`) by its path.
    #[gobo(values, sig = "(path: string) -> Asset<Material>")]
    pub fn material(ctx: &mut HostCtx, path: String) -> GValue {
        let _ = ctx;
        GValue::Str(path)
    }
    /// A data asset (`.data.ron`) by its path.
    #[gobo(values, sig = "(path: string) -> Asset<Data>")]
    pub fn data_file(ctx: &mut HostCtx, path: String) -> GValue {
        let _ = ctx;
        GValue::Str(path)
    }
    /// The path an asset reference names (`""` for none): what `scene::change` and `scene::fade_to` take, for a level an `Asset<Prefab>` field (a data asset's, a behaviour's export) points at.
    #[gobo(values, sig = "(a: Asset<Prefab>) -> string")]
    pub fn path(ctx: &mut HostCtx, a: GValue) -> String {
        let _ = ctx;
        path_of(&a).unwrap_or_default()
    }
    /// Fill the script `@resource struct` that the data asset's `type:` names with its values (the `parent:` chain applied; a field the asset does not set keeps the struct's default), and keep it up to date while the game runs: save the file and the resource changes. It takes effect at the end of the frame.
    #[gobo(values, sig = "(file: Asset<Data>)")]
    pub fn bind(ctx: &mut HostCtx, file: GValue) {
        match path_of(&file) {
            Some(p) => scenes(ctx).bind(&p),
            None => warn!("asset::bind: that is not a data asset"),
        }
    }
    /// Start loading an asset by its path (a sound, a material, a scene, a data asset), so that `asset::ready` turns true when it is there.
    pub fn load(ctx: &mut HostCtx, path: String) {
        ctx.world()
            .resource_scope(|world, mut sc: Mut<GoboScenes>| preload(world, &mut sc, &path));
    }
    /// Has the asset been loaded? A scene or data asset is ready when its files read; anything else when the asset server has it (without an asset server, when the file exists). `asset::load` it first.
    pub fn ready(ctx: &mut HostCtx, path: String) -> bool {
        let world = ctx.world();
        let sc = world.resource::<GoboScenes>();
        is_ready(world, sc, &path)
    }
}

fn preload(world: &mut World, sc: &mut GoboScenes, path: &str) {
    if path.ends_with(".scene.ron") || path.ends_with(".prefab.ron") {
        if let Err(e) = sc.resolve_scene(path) {
            warn!("asset::load: {e}");
        }
        return;
    }
    if path.ends_with(".data.ron") {
        if let Err(e) = DataLoader::load(&sc.files, path) {
            warn!("asset::load: {e}");
        }
        return;
    }
    let Some(server) = world.get_resource::<AssetServer>().cloned() else {
        return;
    };
    if sc.preloaded.contains_key(path) {
        return;
    }
    let ext = path.rsplit('.').next().unwrap_or("");
    let handle: UntypedHandle = if matches!(ext, "wav" | "ogg" | "mp3" | "flac") {
        server.load::<AudioSample>(path.to_string()).untyped()
    } else {
        server
            .load_builder()
            .load_untyped(path.to_string())
            .untyped()
    };
    sc.preloaded.insert(path.to_string(), handle);
}

fn is_ready(world: &World, sc: &GoboScenes, path: &str) -> bool {
    if path.ends_with(".scene.ron") || path.ends_with(".prefab.ron") {
        return SceneLoader::load(&sc.files, path).is_ok();
    }
    if path.ends_with(".data.ron") {
        return DataLoader::load(&sc.files, path).is_ok();
    }
    match (world.get_resource::<AssetServer>(), sc.preloaded.get(path)) {
        (Some(server), Some(h)) => matches!(server.load_state(h.id()), LoadState::Loaded),
        (Some(_), None) => false,
        (None, _) => sc.files.root().join(path).is_file(),
    }
}
