//! L0 spike 7 (Bevy 0.20.1): behaviours held in a dense arena owned by the script runtime and
//! called in bulk from one exclusive system; plus the per-access cost of the reflection bridge.
//!
//! Mapping under test (proposal §6): a `Behaviour` component points into the arena; its
//! `on_add` / `on_remove` hooks allocate and compact the arena; the script stage is an exclusive
//! system that takes the runtime out of the world (`resource_scope`) and runs
//! `Runtime::call_batch(&mut World, ..)` over the whole array, so host calls see `&mut World`.
//!
//! Run: `CARGO_INCREMENTAL=0 cargo run --release` (inside this directory). `--check` runs only
//! the correctness checks.

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::reflect::ReflectComponent;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use bevy::reflect::{GetPath, ReflectMut, ReflectRef};
use gobo_core::vm::{Dispatch, Limits};
use gobo_host::{Engine, Runtime, Vec3 as GVec3};
use std::time::{Duration, Instant};

// ---- the host API: Gobo calls these with `&mut World` borrowed for the call ----------------

struct BevyApi;

#[gobo_host::module(name = "bevy", ctx = World)]
impl BevyApi {
    /// `self.entity.pos`, read through the typed path.
    pub fn get_pos(w: &World, e: i64) -> Result<GVec3, ()> {
        let t = w.get::<Transform>(Entity::from_bits(e as u64)).ok_or(())?;
        Ok(GVec3::new(
            t.translation.x,
            t.translation.y,
            t.translation.z,
        ))
    }
    /// `self.entity.pos = p`.
    pub fn set_pos(w: &mut World, e: i64, p: GVec3) -> Result<(), ()> {
        let mut t = w
            .get_mut::<Transform>(Entity::from_bits(e as u64))
            .ok_or(())?;
        t.translation = Vec3::new(p.x, p.y, p.z);
        Ok(())
    }
}

const SCRIPT: &str = "\
struct Mover { entity: int, speed: float, t: float, hits: int }

fn on_update_pure(var m: Mover, dt: float) {
    m.t += dt
    if m.t > 1.0 {
        m.t -= 1.0
        m.hits += 1
    }
}

fn on_update_read(var m: Mover, dt: float) {
    let p = get_pos(m.entity)
    m.t += dt
    if m.t > 1.0 or p.y > 1000.0 {
        m.t -= 1.0
        m.hits += 1
    }
}

fn on_update_move(var m: Mover, dt: float) {
    let p = get_pos(m.entity)
    set_pos(m.entity, Vec3(p.x + m.speed * dt, p.y, p.z))
    m.t += dt
    if m.t > 1.0 {
        m.t -= 1.0
        m.hits += 1
    }
}
";
const STRIDE: usize = 4; // entity, speed, t, hits
const VARIANTS: [&str; 3] = ["on_update_pure", "on_update_read", "on_update_move"];

// ---- the arena and the runtime resource ------------------------------------------------------

/// Dense array of behaviour instances. `owners[i]` is the entity of instance `i`.
struct Arena {
    data: Vec<u64>,
    owners: Vec<Entity>,
}
impl Arena {
    fn push(&mut self, e: Entity) -> usize {
        let i = self.owners.len();
        let speed = 1.0 + (i % 7) as f64;
        self.data
            .extend_from_slice(&[e.to_bits(), speed.to_bits(), 0f64.to_bits(), 0]);
        self.owners.push(e);
        i
    }
    /// Remove instance `i`, moving the last instance into its place. Returns the entity that moved.
    fn swap_remove(&mut self, i: usize) -> Option<Entity> {
        let last = self.owners.len() - 1;
        if i != last {
            self.data
                .copy_within(last * STRIDE..(last + 1) * STRIDE, i * STRIDE);
        }
        self.data.truncate(last * STRIDE);
        self.owners.swap_remove(i);
        (i != last).then(|| self.owners[i])
    }
}

#[derive(Resource)]
struct GoboRuntime {
    rt: Runtime<World>,
    arena: Arena,
    hooks: [u32; 3],
    active: usize,
    dt: f64,
}

#[derive(Resource, Default)]
struct StageTimes(Vec<Duration>);

/// `Behaviour<T>` of the proposal, for one script type: a handle into the arena.
#[derive(Component)]
#[component(on_add = Behaviour::on_add, on_remove = Behaviour::on_remove)]
struct Behaviour {
    index: u32,
}
impl Behaviour {
    fn on_add(mut world: DeferredWorld, ctx: HookContext) {
        let index = world.resource_mut::<GoboRuntime>().arena.push(ctx.entity);
        world.get_mut::<Behaviour>(ctx.entity).unwrap().index = index as u32;
    }
    fn on_remove(mut world: DeferredWorld, ctx: HookContext) {
        let index = world.get::<Behaviour>(ctx.entity).unwrap().index as usize;
        let moved = world.resource_mut::<GoboRuntime>().arena.swap_remove(index);
        if let Some(m) = moved {
            world.get_mut::<Behaviour>(m).unwrap().index = index as u32;
        }
    }
}

/// The script stage: an exclusive system. One VM entry runs every behaviour.
fn script_stage(world: &mut World) {
    let t0 = Instant::now();
    world.resource_scope(|world, mut g: Mut<GoboRuntime>| {
        let g = g.bypass_change_detection();
        let (id, dt) = (g.hooks[g.active], g.dt.to_bits());
        g.rt.call_batch(world, id, &mut g.arena.data, STRIDE, &[dt])
            .expect("script trap");
    });
    let el = t0.elapsed();
    world.resource_mut::<StageTimes>().0.push(el);
}

/// What the same move costs as a native Rust system over a query.
fn native_move(mut q: Query<(&mut Transform, &Behaviour)>) {
    for (mut t, b) in &mut q {
        t.translation.x += (1.0 + (b.index % 7) as f32) * (1.0 / 60.0);
    }
}

fn build_app(n: usize, variant: usize, dispatch: Dispatch, native: bool) -> App {
    let engine = Engine::<World>::new()
        .module(BevyApi::module())
        .limits(Limits {
            fuel: i64::MAX,
            ..Limits::default()
        })
        .dispatch(dispatch);
    let rt = engine
        .load(SCRIPT)
        .unwrap_or_else(|e| panic!("{}", e.render("spike.gobo", SCRIPT)));
    let hooks = VARIANTS.map(|n| rt.vm().program().func_index(n).unwrap());
    let mut app = App::new();
    app.insert_resource(GoboRuntime {
        rt,
        arena: Arena {
            data: Vec::with_capacity(n * STRIDE),
            owners: Vec::with_capacity(n),
        },
        hooks,
        active: variant,
        dt: 1.0 / 60.0,
    });
    app.init_resource::<StageTimes>();
    if native {
        app.add_systems(Update, native_move);
    } else {
        app.add_systems(Update, script_stage);
    }
    for i in 0..n {
        app.world_mut().spawn((
            Transform::from_xyz(i as f32, 0.0, 0.0),
            Behaviour { index: 0 },
        ));
    }
    app
}

fn median(v: &mut [Duration]) -> Duration {
    v.sort();
    v[v.len() / 2]
}

// ---- correctness ---------------------------------------------------------------------------

fn check() {
    // lifecycle: hooks keep the arena dense and the handles correct
    let mut app = build_app(200, 2, Dispatch::Match, false);
    let victims: Vec<Entity> = app
        .world_mut()
        .query::<(Entity, &Behaviour)>()
        .iter(app.world())
        .filter(|(_, b)| b.index % 3 == 0)
        .map(|(e, _)| e)
        .collect();
    for v in &victims {
        app.world_mut().despawn(*v);
    }
    let live = 200 - victims.len();
    {
        let g = app.world().resource::<GoboRuntime>();
        assert_eq!(g.arena.owners.len(), live);
        assert_eq!(g.arena.data.len(), live * STRIDE);
    }
    let pairs: Vec<(Entity, u32)> = app
        .world_mut()
        .query::<(Entity, &Behaviour)>()
        .iter(app.world())
        .map(|(e, b)| (e, b.index))
        .collect();
    for (e, i) in &pairs {
        assert_eq!(
            app.world().resource::<GoboRuntime>().arena.owners[*i as usize],
            *e,
            "stale handle"
        );
        assert_eq!(
            app.world().resource::<GoboRuntime>().arena.data[*i as usize * STRIDE],
            e.to_bits()
        );
    }
    // bulk call really ran: every live entity moved by speed * dt, only once per frame
    let before: Vec<f32> = pairs
        .iter()
        .map(|(e, _)| app.world().get::<Transform>(*e).unwrap().translation.x)
        .collect();
    app.update();
    for ((e, i), x0) in pairs.iter().zip(before) {
        let speed = f64::from_bits(
            app.world().resource::<GoboRuntime>().arena.data[*i as usize * STRIDE + 1],
        );
        let x1 = app.world().get::<Transform>(*e).unwrap().translation.x;
        assert!(
            (x1 - x0 - (speed / 60.0) as f32).abs() < 1e-5,
            "entity moved {} expected {}",
            x1 - x0,
            speed / 60.0
        );
    }
    // a dead entity in a script is a trap, not a crash
    let mut app = build_app(1, 1, Dispatch::Match, false);
    let e = app.world().resource::<GoboRuntime>().arena.owners[0];
    app.world_mut().entity_mut(e).remove::<Transform>();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| app.update()));
    assert!(
        r.is_err(),
        "expected the stage to report the trap (we `expect` it here)"
    );
    println!("check: arena lifecycle, bulk dispatch and trap handling OK");
}

// ---- B1 frame cost ---------------------------------------------------------------------------

#[derive(Component, Reflect, Default, Clone)]
#[reflect(Component)]
struct Health {
    current: f32,
    max: f32,
    regen: f32,
}

fn bench_frames() {
    let n = 10_000;
    println!(
        "\n# B1 in Bevy 0.20.1: {n} behaviours, exclusive system, bulk call (release, M4 Pro)\n"
    );
    println!(
        "| variant | dispatch | stage median (ms) | stage p99 (ms) | per behaviour (ns) | whole `app.update()` median (ms) |"
    );
    println!("|---|---|---:|---:|---:|---:|");
    for variant in 0..3 {
        for dispatch in [Dispatch::Match, Dispatch::Threaded] {
            let mut app = build_app(n, variant, dispatch, false);
            for _ in 0..30 {
                app.update();
            }
            app.world_mut().resource_mut::<StageTimes>().0.clear();
            let mut frames = Vec::new();
            for _ in 0..300 {
                let t = Instant::now();
                app.update();
                frames.push(t.elapsed());
            }
            let mut stage = app.world().resource::<StageTimes>().0.clone();
            let med = median(&mut stage);
            let p99 = stage[stage.len() * 99 / 100];
            println!(
                "| {} | {dispatch:?} | {:.3} | {:.3} | {:.0} | {:.3} |",
                VARIANTS[variant],
                med.as_secs_f64() * 1e3,
                p99.as_secs_f64() * 1e3,
                med.as_secs_f64() * 1e9 / n as f64,
                median(&mut frames).as_secs_f64() * 1e3
            );
        }
    }
    // the native baseline: the same move as a Rust system
    let mut app = build_app(n, 0, Dispatch::Match, true);
    for _ in 0..30 {
        app.update();
    }
    let mut frames = Vec::new();
    for _ in 0..300 {
        let t = Instant::now();
        app.update();
        frames.push(t.elapsed());
    }
    let med = median(&mut frames);
    println!(
        "| native Rust system (Query<&mut Transform>) | - | {:.3} | - | {:.0} | {:.3} |",
        med.as_secs_f64() * 1e3,
        med.as_secs_f64() * 1e9 / n as f64,
        med.as_secs_f64() * 1e3
    );
}

// ---- B10: the reflection bridge --------------------------------------------------------------

fn bench_reflection() {
    let n = 10_000usize;
    let passes = 100usize;
    let mut app = App::new();
    app.register_type::<Health>();
    let entities: Vec<Entity> = (0..n)
        .map(|i| {
            app.world_mut()
                .spawn(Health {
                    current: i as f32,
                    max: 100.0,
                    regen: 0.5,
                })
                .id()
        })
        .collect();
    let world = app.world_mut();
    let registry = world.resource::<AppTypeRegistry>().clone();
    let cid = world.component_id::<Health>().unwrap();

    // prepared accessor, resolved once "at load": (ReflectComponent, field index) from names
    let (reflect_component, field_index) = {
        let reg = registry.read();
        let registration = reg
            .get_with_type_path("spike_bevy::Health")
            .expect("registered");
        let rc = registration
            .data::<ReflectComponent>()
            .expect("#[reflect(Component)]")
            .clone();
        let idx = match registration.type_info() {
            bevy::reflect::TypeInfo::Struct(s) => s.index_of("current").unwrap(),
            _ => unreachable!(),
        };
        (rc, idx)
    };
    let offset = std::mem::offset_of!(Health, current);

    let accesses = (n * passes) as f64;
    let run = |name: &str, f: &mut dyn FnMut() -> f32| -> f64 {
        for _ in 0..3 {
            std::hint::black_box(f());
        }
        let mut best = f64::MAX;
        for _ in 0..7 {
            let t = Instant::now();
            std::hint::black_box(f());
            best = best.min(t.elapsed().as_secs_f64() * 1e9 / accesses);
        }
        println!("| {name} | {best:.1} |");
        best
    };

    println!(
        "\n# B10: reflection bridge, ns per field read (entity lookup included unless noted; min of 7 runs of {} accesses)\n",
        n * passes
    );
    println!("| access path | ns / access |");
    println!("|---|---:|");
    let w: &World = world;
    run(
        "typed: `world.get::<Health>(e).current` (the derive path with a typed lookup)",
        &mut || {
            let mut s = 0.0;
            for _ in 0..passes {
                for &e in &entities {
                    s += w.get::<Health>(e).unwrap().current;
                }
            }
            s
        },
    );
    run(
        "raw: `get_by_id(ComponentId)` + `offset_of!` (what a generated accessor does)",
        &mut || {
            let mut s = 0.0;
            for _ in 0..passes {
                for &e in &entities {
                    let ptr = w.get_entity(e).unwrap().get_by_id(cid).unwrap();
                    s += unsafe { *ptr.byte_add(offset).deref::<f32>() };
                }
            }
            s
        },
    );
    run(
        "reflect, prepared: `ReflectComponent::reflect` + `field_at(idx)` + downcast",
        &mut || {
            let mut s = 0.0;
            for _ in 0..passes {
                for &e in &entities {
                    let r = reflect_component.reflect(w.get_entity(e).unwrap()).unwrap();
                    if let ReflectRef::Struct(st) = r.reflect_ref() {
                        s += *st
                            .field_at(field_index)
                            .unwrap()
                            .try_downcast_ref::<f32>()
                            .unwrap();
                    }
                }
            }
            s
        },
    );
    run(
        "reflect, by name: `ReflectComponent::reflect` + `field(\"current\")` + downcast",
        &mut || {
            let mut s = 0.0;
            for _ in 0..passes {
                for &e in &entities {
                    let r = reflect_component.reflect(w.get_entity(e).unwrap()).unwrap();
                    if let ReflectRef::Struct(st) = r.reflect_ref() {
                        s += *st
                            .field("current")
                            .unwrap()
                            .try_downcast_ref::<f32>()
                            .unwrap();
                    }
                }
            }
            s
        },
    );
    run(
        "reflect, path string: `reflect_path(\"current\")`",
        &mut || {
            let mut s = 0.0;
            for _ in 0..passes {
                for &e in &entities {
                    let r = reflect_component.reflect(w.get_entity(e).unwrap()).unwrap();
                    s += *r
                        .reflect_path("current")
                        .unwrap()
                        .try_downcast_ref::<f32>()
                        .unwrap();
                }
            }
            s
        },
    );
    run(
        "reflect, unprepared: registry lookup by `TypeId` on every access",
        &mut || {
            let mut s = 0.0;
            let reg = registry.read();
            for _ in 0..passes {
                for &e in &entities {
                    let rc = reg
                        .get(std::any::TypeId::of::<Health>())
                        .unwrap()
                        .data::<ReflectComponent>()
                        .unwrap();
                    let r = rc.reflect(w.get_entity(e).unwrap()).unwrap();
                    if let ReflectRef::Struct(st) = r.reflect_ref() {
                        s += *st
                            .field_at(field_index)
                            .unwrap()
                            .try_downcast_ref::<f32>()
                            .unwrap();
                    }
                }
            }
            s
        },
    );
    // the reflection step alone, on a reference we already hold
    let held: Vec<&dyn Reflect> = entities
        .iter()
        .map(|&e| reflect_component.reflect(w.get_entity(e).unwrap()).unwrap())
        .collect();
    run(
        "reflect only (reference already held): `field_at(idx)` + downcast",
        &mut || {
            let mut s = 0.0;
            for _ in 0..passes {
                for r in &held {
                    if let ReflectRef::Struct(st) = r.reflect_ref() {
                        s += *st
                            .field_at(field_index)
                            .unwrap()
                            .try_downcast_ref::<f32>()
                            .unwrap();
                    }
                }
            }
            s
        },
    );
    drop(held);

    // the write path (a Details edit or a script setting a field)
    let wm: &mut World = app.world_mut();
    println!("| **writes** | |");
    let mut t = |name: &str, f: &mut dyn FnMut(&mut World)| {
        let mut best = f64::MAX;
        for _ in 0..7 {
            let t0 = Instant::now();
            f(wm);
            best = best.min(t0.elapsed().as_secs_f64() * 1e9 / accesses);
        }
        println!("| {name} | {best:.1} |");
    };
    t("typed: `get_mut::<Health>(e).current = x`", &mut |w| {
        for _ in 0..passes {
            for &e in &entities {
                w.get_mut::<Health>(e).unwrap().current = 3.0;
            }
        }
    });
    t(
        "reflect, prepared: `reflect_mut` + `field_at_mut(idx)` + downcast",
        &mut |w| {
            for _ in 0..passes {
                for &e in &entities {
                    let mut em = w.get_entity_mut(e).unwrap();
                    let mut r = reflect_component.reflect_mut(&mut em).unwrap();
                    if let ReflectMut::Struct(st) = r.reflect_mut() {
                        *st.field_at_mut(field_index)
                            .unwrap()
                            .try_downcast_mut::<f32>()
                            .unwrap() = 3.0;
                    }
                }
            }
        },
    );
}

fn main() {
    check();
    if std::env::args().any(|a| a == "--check") {
        return;
    }
    bench_frames();
    bench_reflection();
}
