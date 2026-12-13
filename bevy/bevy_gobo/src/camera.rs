//! The `camera` host module (G2): screen shake, follow, and the two conversions between the screen
//! and the world.
//!
//! ```gobo
//! use camera
//! camera::shake(0.8, 0.45)                  // strength 0 to 1, seconds: it dies down on its own
//! camera::follow(player, 0.15)              // the camera keeps its framing and glides after `player`
//! let spot = camera::screen_to_world(input::mouse_position())   // the point of the play plane (z = 0) under the cursor
//! let px = camera::world_to_screen(spot)
//! ```
//!
//! The module drives *the* camera: the active one with the lowest `order`. The shake is an offset
//! from where the camera is (a scene's camera is placed by the scene, a `follow` moves it): the offset
//! is taken off at the start of the frame and put back after scripts and before transform propagation,
//! so nothing else needs to know the camera shakes. A kick of strength `s`
//! lasting `d` seconds fades linearly, kicks add up to at most 1, and what the screen shows is
//! the square of it (a small kick is a tremble, a big one a jolt).
//!
//! `screen_to_world` and `world_to_screen` use the primary window's size and the camera's
//! `Projection`, so they work in a headless test with a `Window` and a camera, and in a game
//! whose camera draws to another target (a screenshot) they speak in window pixels all the same.
#![allow(non_snake_case)]
use crate::HostCtx;
use bevy::camera::{Camera, Projection};
use bevy::prelude::*;
use bevy::transform::TransformSystems;
use bevy::window::PrimaryWindow;
use gobo::EntityId;
use gobo_core::schema::Value;

struct Kick {
    strength: f32,
    duration: f32,
    left: f32,
}

/// What scripts ask the camera for.
#[derive(Resource, Default)]
pub struct CameraRig {
    kicks: Vec<Kick>,
    follow: Option<Follow>,
    /// The offset the shake added to the camera's transform last frame (taken off first).
    applied: Option<(Entity, Vec3, Quat)>,
    /// How hard the screen is shaking now, 0 to 1 (before the square).
    pub trauma: f32,
}

#[derive(Clone, Copy)]
struct Follow {
    target: Entity,
    smoothing: f32,
    /// camera minus target, taken the first frame after `follow` was called
    offset: Option<Vec3>,
}

impl CameraRig {
    /// A kick of `strength` (0 to 1) that fades over `duration` seconds.
    pub fn shake(&mut self, strength: f32, duration: f32) {
        if strength > 0.0 && duration > 0.0 {
            self.kicks.push(Kick {
                strength: strength.min(1.0),
                duration,
                left: duration,
            });
        }
    }
    /// Is the camera shaking?
    pub fn is_shaking(&self) -> bool {
        !self.kicks.is_empty()
    }
}

/// The camera scripts mean: the active one with the lowest `order`.
pub fn main_camera(world: &mut World) -> Option<Entity> {
    let mut q = world.query::<(Entity, &Camera)>();
    q.iter(world)
        .filter(|(_, c)| c.is_active)
        .min_by_key(|(_, c)| c.order)
        .map(|(e, _)| e)
}

fn unshake(mut rig: ResMut<CameraRig>, mut cams: Query<&mut Transform, With<Camera>>) {
    if let Some((e, dt, dr)) = rig.applied.take()
        && let Ok(mut t) = cams.get_mut(e)
    {
        t.translation -= dt;
        t.rotation *= dr.inverse();
    }
}

fn drive_camera(
    time: Res<Time<Real>>,
    mut rig: ResMut<CameraRig>,
    cams: Query<(Entity, &Camera)>,
    mut transforms: Query<(&mut Transform, &GlobalTransform, Has<ChildOf>)>,
) {
    let dt = time.delta_secs();
    let Some((cam, _)) = cams
        .iter()
        .filter(|(_, c)| c.is_active)
        .min_by_key(|(_, c)| c.order)
    else {
        return;
    };
    // follow
    if let Some(mut f) = rig.follow {
        // a root target is read from its `Transform` (exact this frame); a child's global position
        // is the one propagation computed last frame
        let at = transforms.get(f.target).map(|(t, g, child)| {
            if child {
                g.translation()
            } else {
                t.translation
            }
        });
        match at {
            Ok(target) => {
                if let Ok((mut t, _, _)) = transforms.get_mut(cam) {
                    let offset = *f.offset.get_or_insert(t.translation - target);
                    let want = target + offset;
                    let a = if f.smoothing <= 0.0 {
                        1.0
                    } else {
                        1.0 - (-dt / f.smoothing).exp()
                    };
                    t.translation = t.translation.lerp(want, a);
                }
                rig.follow = Some(f);
            }
            // the target is gone: stop following
            Err(_) => rig.follow = None,
        }
    }
    // shake
    for k in &mut rig.kicks {
        k.left -= dt;
    }
    rig.kicks.retain(|k| k.left > 0.0);
    let trauma = rig
        .kicks
        .iter()
        .map(|k| k.strength * (k.left / k.duration))
        .sum::<f32>()
        .min(1.0);
    rig.trauma = trauma;
    if trauma <= 0.0 {
        return;
    }
    let k = trauma * trauma;
    let t = time.elapsed_secs() * 38.0;
    let off = Vec3::new(
        0.5 * k * (t * 1.3).sin(),
        0.5 * k * (t * 1.9 + 1.0).sin(),
        0.0,
    );
    let rot = Quat::from_rotation_z(0.03 * k * (t * 1.1 + 2.0).sin());
    if let Ok((mut tr, _, _)) = transforms.get_mut(cam) {
        tr.translation += off;
        tr.rotation *= rot;
        rig.applied = Some((cam, off, rot));
    }
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<CameraRig>();
    app.add_systems(First, unshake);
    app.add_systems(PostUpdate, drive_camera.before(TransformSystems::Propagate));
}

/// The window's size in pixels: the screen scripts speak about.
fn screen_size(world: &mut World) -> Option<Vec2> {
    let mut q = world.query_filtered::<&Window, With<PrimaryWindow>>();
    let w = q.iter(world).next()?;
    Some(Vec2::new(w.width(), w.height()))
}

/// `(world_from_view, clip_from_view)` of the main camera, the projection updated to `size`.
fn camera_matrices(world: &mut World, size: Vec2) -> Option<(Mat4, Mat4)> {
    let cam = main_camera(world)?;
    let g = *world.get::<GlobalTransform>(cam)?;
    // a camera nobody has propagated yet: its own transform is where it is
    let world_from_view = if g == GlobalTransform::default() {
        world.get::<Transform>(cam)?.to_matrix()
    } else {
        g.to_matrix()
    };
    let mut p = world.get::<Projection>(cam)?.clone();
    p.update(size.x, size.y);
    Some((world_from_view, p.get_clip_from_view()))
}

/// The point of the plane `z = plane_z` under the window pixel `p` (origin top left).
pub fn screen_to_world(world: &mut World, p: Vec2, plane_z: f32) -> Option<Vec3> {
    let size = screen_size(world)?;
    let (world_from_view, clip_from_view) = camera_matrices(world, size)?;
    let ndc = Vec2::new(p.x / size.x * 2.0 - 1.0, 1.0 - p.y / size.y * 2.0);
    let view_from_clip = clip_from_view.inverse();
    let near = world_from_view.transform_point3(view_from_clip.project_point3(ndc.extend(1.0)));
    let far =
        world_from_view.transform_point3(view_from_clip.project_point3(ndc.extend(f32::EPSILON)));
    let dir = far - near;
    if dir.z.abs() < 1e-6 {
        return Some(near);
    }
    let t = (plane_z - near.z) / dir.z;
    Some(near + dir * t)
}

/// The window pixel (origin top left) a world point shows at.
pub fn world_to_screen(world: &mut World, p: Vec3) -> Option<Vec2> {
    let size = screen_size(world)?;
    let (world_from_view, clip_from_view) = camera_matrices(world, size)?;
    let ndc = (clip_from_view * world_from_view.inverse()).project_point3(p);
    if !ndc.is_finite() {
        return None;
    }
    Some(Vec2::new(
        (ndc.x + 1.0) * 0.5 * size.x,
        (1.0 - ndc.y) * 0.5 * size.y,
    ))
}

/// The numbers of a `Vec2` or `Vec3` argument: a host function gets a vector as a struct of
/// `x`, `y`, `z` fields (what it gives back is a `Value::Vec`).
fn components(v: &Value) -> Vec<f32> {
    match v {
        Value::Vec(c) => c.iter().map(|x| *x as f32).collect(),
        Value::Struct(fs) => ["x", "y", "z"]
            .iter()
            .filter_map(|n| v.field(n).and_then(Value::as_f64))
            .map(|x| x as f32)
            .take(fs.len())
            .collect(),
        _ => Vec::new(),
    }
}

fn vec2_of(v: &Value) -> Vec2 {
    match components(v)[..] {
        [x, y, ..] => Vec2::new(x, y),
        _ => Vec2::ZERO,
    }
}

fn vec3_of(v: &Value) -> Vec3 {
    match components(v)[..] {
        [x, y, z, ..] => Vec3::new(x, y, z),
        _ => Vec3::ZERO,
    }
}

pub struct CameraApi;
#[gobo::module(name = "camera", ctx = HostCtx)]
impl CameraApi {
    /// Shake the screen: `strength` 0 to 1, fading to nothing over `duration` seconds. Kicks add up (at most 1).
    pub fn shake(ctx: &mut HostCtx, strength: f64, duration: f64) {
        ctx.world()
            .resource_mut::<CameraRig>()
            .shake(strength as f32, duration as f32);
    }
    /// Is the screen shaking?
    pub fn is_shaking(ctx: &mut HostCtx) -> bool {
        ctx.world().resource::<CameraRig>().is_shaking()
    }
    /// Make the camera glide after `target`, keeping its framing (the offset it has now). `smoothing` is the time in seconds it takes to close most of the gap (0 follows at once).
    pub fn follow(ctx: &mut HostCtx, target: EntityId, smoothing: f64) {
        ctx.world().resource_mut::<CameraRig>().follow = Some(Follow {
            target: Entity::from_bits(target.0),
            smoothing: smoothing as f32,
            offset: None,
        });
    }
    /// Stop following; the camera stays where it is.
    pub fn stop_follow(ctx: &mut HostCtx) {
        ctx.world().resource_mut::<CameraRig>().follow = None;
    }
    /// The point of the play plane (`z = 0`) under a window pixel (origin top left, like `input::mouse_position()`). `(0, 0, 0)` when there is no camera or window.
    #[gobo(values, sig = "(pixel: Vec2) -> Vec3")]
    pub fn screen_to_world(ctx: &mut HostCtx, pixel: Value) -> Value {
        let p = screen_to_world(ctx.world(), vec2_of(&pixel), 0.0).unwrap_or(Vec3::ZERO);
        Value::Vec(vec![f64::from(p.x), f64::from(p.y), f64::from(p.z)])
    }
    /// The point of the plane `z = plane_z` under a window pixel.
    #[gobo(values, sig = "(pixel: Vec2, plane_z: float) -> Vec3")]
    pub fn screen_to_plane(ctx: &mut HostCtx, pixel: Value, plane_z: f64) -> Value {
        let p = screen_to_world(ctx.world(), vec2_of(&pixel), plane_z as f32).unwrap_or(Vec3::ZERO);
        Value::Vec(vec![f64::from(p.x), f64::from(p.y), f64::from(p.z)])
    }
    /// The window pixel (origin top left) where a world point is drawn. `(0, 0)` when there is no camera or window.
    #[gobo(values, sig = "(point: Vec3) -> Vec2")]
    pub fn world_to_screen(ctx: &mut HostCtx, point: Value) -> Value {
        let p = world_to_screen(ctx.world(), vec3_of(&point)).unwrap_or(Vec2::ZERO);
        Value::Vec(vec![f64::from(p.x), f64::from(p.y)])
    }
}
