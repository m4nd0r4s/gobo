//! Keyboard and gamepad focus: a menu that answers to the arrows, WASD, a D-pad and the confirm and back buttons as well as to the mouse.
//!
//! The game says which document is up for the keys (`ui::focus_scope(root)`); from then on the focus walks over its buttons,
//! sliders and toggles:
//!
//! * **up, down, left, right** move to the nearest widget in that direction (by where they are on the screen). A slider takes
//!   left and right as a step of its value, a toggle as off and on, a button that names an `on_change` method as a step of that
//!   method (`ui::nav_step()` is -1 or 1 inside it: a `< value >` row). Held, they repeat.
//! * **confirm** clicks the button or flips the toggle. A widget with `ui::set_hold(node, seconds)` is confirmed by holding the
//!   **hold** action for that long instead (`ui::hold_progress()` says how far it is).
//! * the widget that has the focus is styled like one under the pointer (the style's `hover`), and the pointer takes the focus
//!   when it moves onto another widget, so only one is lit.
//!
//! The actions are the ones of the game's input map, by name (the game declares them in its `menu` context and switches that
//! context on with the screen): `menu_up`, `menu_down`, `menu_left`, `menu_right`, `menu_confirm`, `menu_hold`, and `menu_stick` (a Vec2: an analog stick leaning past half way is a direction). Back and the tab
//! buttons are the game's to read (`input::just_pressed`): they close pages, not move the focus.
use super::*;
use crate::widgets::{self, UiDisabled};
use bevy::camera::visibility::InheritedVisibility;
use bevy::ui::{ComputedNode, UiGlobalTransform};
use bevy_gobo::GoboInput;

/// The widget that has the keyboard or gamepad focus.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct UiFocused;

/// Where a widget is when nothing lays it out (a headless test): its centre and size in logical pixels.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiRectOverride {
    pub centre: Vec2,
    pub size: Vec2,
}

/// A widget that is confirmed by holding the hold action for this many seconds.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiHold(pub f32);

/// The focus moved to another widget (the interface sound of a step).
#[derive(Message, Clone, Debug)]
pub struct UiFocusMoved {
    pub entity: Entity,
}

/// Where the focus is and what it is doing.
#[derive(Resource, Default, Debug)]
pub struct UiNav {
    scope: Option<Entity>,
    focused: Option<Entity>,
    /// A widget the game asked to focus: taken as soon as it is on the screen.
    wanted: Option<Entity>,
    hold: f32,
    hold_fired: bool,
    /// Seconds until a held direction repeats, and the one that is held.
    repeat: f32,
    held: Option<(i32, i32)>,
    /// The widget under the pointer last frame.
    hovering: Option<Entity>,
    /// The horizontal step a `< value >` button took this frame.
    step: i32,
}

impl UiNav {
    /// The widget with the focus.
    pub fn focused(&self) -> Option<Entity> {
        self.focused
    }
    /// The document the keys are for.
    pub fn scope(&self) -> Option<Entity> {
        self.scope
    }
    pub(crate) fn set_scope(&mut self, root: Option<Entity>) {
        if self.scope != root {
            self.scope = root;
            self.focused = None;
            self.wanted = None;
            self.hold = 0.0;
            self.held = None;
        }
    }
    pub(crate) fn want(&mut self, e: Entity) {
        self.wanted = Some(e);
    }
    pub(crate) fn step(&self) -> i32 {
        self.step
    }
    /// How far the hold on the focused widget is, 0 to 1.
    pub(crate) fn progress_of(&self, world: &World) -> f32 {
        let Some(f) = self.focused else { return 0.0 };
        match world.get::<UiHold>(f) {
            Some(h) if h.0 > 0.0 => (self.hold / h.0).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }
}

struct Cand {
    e: Entity,
    centre: Vec2,
    size: Vec2,
}

fn inside(world: &World, mut e: Entity, scope: Entity) -> bool {
    loop {
        if e == scope {
            return true;
        }
        match world.get::<ChildOf>(e) {
            Some(p) => e = p.parent(),
            None => return false,
        }
    }
}

/// Every widget in the scope that can take the focus and is on the screen.
#[allow(clippy::type_complexity)]
fn candidates(world: &mut World, scope: Entity) -> Vec<Cand> {
    let all: Vec<(Entity, Vec2, Vec2)> = world
        .query_filtered::<(
            Entity,
            &UiWidget,
            Option<&ComputedNode>,
            Option<&UiGlobalTransform>,
            Option<&InheritedVisibility>,
            Option<&UiRectOverride>,
        ), Without<UiDisabled>>()
        .iter(world)
        .filter(|(_, w, ..)| matches!(w.kind, UiKind::Button | UiKind::Toggle | UiKind::Slider))
        .filter_map(|(e, _, n, t, v, o)| {
            if let Some(o) = o {
                return Some((e, o.centre, o.size));
            }
            let (n, t, v) = (n?, t?, v?);
            if !v.get() || n.size().x <= 0.0 || n.size().y <= 0.0 {
                return None;
            }
            let k = n.inverse_scale_factor();
            Some((e, t.translation * k, n.size() * k))
        })
        .collect();
    all.into_iter()
        .filter(|(e, ..)| inside(world, *e, scope))
        .map(|(e, centre, size)| Cand { e, centre, size })
        .collect()
}

/// The nearest candidate from `from` in the direction `(dx, dy)` (screen axes: y grows downward).
fn pick(from: &Cand, cands: &[Cand], dx: i32, dy: i32) -> Option<Entity> {
    let dir = Vec2::new(dx as f32, dy as f32);
    let across = Vec2::new(dir.y.abs(), dir.x.abs());
    cands
        .iter()
        .filter(|c| c.e != from.e)
        .filter_map(|c| {
            let d = c.centre - from.centre;
            let along = d.dot(dir);
            // it has to be in front, by more than a sliver
            if along < 1.0 {
                return None;
            }
            let side = (d * across).length();
            // a widget in the same column (row) wins over a closer one that is off to the side
            let reach = (from.size * across).length() / 2.0 + (c.size * across).length() / 2.0;
            let off = (side - reach * 0.5).max(0.0);
            Some((c.e, along + off * 3.0))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(e, _)| e)
}

fn action(world: &World, name: &str) -> bevy_gobo::ActionState {
    world
        .get_resource::<GoboInput>()
        .and_then(|i| i.state(name))
        .unwrap_or_default()
}

fn set_focus(world: &mut World, to: Option<Entity>, sound: bool) {
    let old = world.resource::<UiNav>().focused;
    if old == to {
        return;
    }
    if let Some(o) = old
        && let Ok(mut em) = world.get_entity_mut(o)
    {
        em.remove::<UiFocused>();
    }
    if let Some(n) = to
        && let Ok(mut em) = world.get_entity_mut(n)
    {
        em.insert(UiFocused);
        if sound {
            world.write_message(UiFocusMoved { entity: n });
        }
    }
    let mut nav = world.resource_mut::<UiNav>();
    nav.focused = to;
    nav.hold = 0.0;
    nav.hold_fired = false;
}

/// Reads the menu actions and the pointer, moves the focus and uses the widget that has it.
pub fn navigate(world: &mut World) {
    let dt = world.resource::<Time<Real>>().delta_secs();
    world.resource_mut::<UiNav>().step = 0;
    let scope = world.resource::<UiNav>().scope;
    let alive = scope.filter(|s| world.get_entity(*s).is_ok());
    let Some(scope) = alive else {
        if scope.is_some() {
            world.resource_mut::<UiNav>().set_scope(None);
        }
        set_focus(world, None, false);
        return;
    };
    let cands = candidates(world, scope);
    // a focus that is gone (or hidden, disabled) is not a focus
    let focused = world.resource::<UiNav>().focused;
    if let Some(f) = focused
        && !cands.iter().any(|c| c.e == f)
    {
        set_focus(world, None, false);
    }
    // the widget the game asked for, as soon as it can be
    if let Some(w) = world.resource::<UiNav>().wanted {
        if world.get_entity(w).is_err() {
            world.resource_mut::<UiNav>().wanted = None;
        } else if cands.iter().any(|c| c.e == w) {
            world.resource_mut::<UiNav>().wanted = None;
            set_focus(world, Some(w), false);
        }
    }
    // a pointer that moves onto another widget takes the focus
    let hovered = world
        .query::<(Entity, &Interaction)>()
        .iter(world)
        .find(|(e, i)| **i != Interaction::None && cands.iter().any(|c| c.e == *e))
        .map(|(e, _)| e);
    if hovered != world.resource::<UiNav>().hovering {
        world.resource_mut::<UiNav>().hovering = hovered;
        if let Some(h) = hovered {
            set_focus(world, Some(h), true);
        }
    }
    // nothing focused: the first widget, top to bottom, left to right
    if world.resource::<UiNav>().focused.is_none() && world.resource::<UiNav>().wanted.is_none() {
        let first = cands.iter().min_by(|a, b| {
            (a.centre.y.round(), a.centre.x)
                .partial_cmp(&(b.centre.y.round(), b.centre.x))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if let Some(f) = first {
            set_focus(world, Some(f.e), false);
        }
    }
    let Some(f) = world.resource::<UiNav>().focused else {
        return;
    };
    let Some(from) = cands.iter().find(|c| c.e == f) else {
        return;
    };
    // the direction asked for this frame: pressed now, or held long enough to repeat
    let dirs = [
        ("menu_up", 0, -1),
        ("menu_down", 0, 1),
        ("menu_left", -1, 0),
        ("menu_right", 1, 0),
    ];
    let mut asked: Option<(i32, i32)> = None;
    let mut still: Option<(i32, i32)> = None;
    for (name, dx, dy) in dirs {
        let st = action(world, name);
        if st.just_pressed {
            asked = Some((dx, dy));
            still = Some((dx, dy));
            let mut nav = world.resource_mut::<UiNav>();
            nav.held = Some((dx, dy));
            nav.repeat = 0.42;
        } else if st.pressed {
            still = Some((dx, dy));
        }
    }
    // an analog stick (`menu_stick`, a Vec2 action) counts as the direction it leans to past half way
    if still.is_none() {
        let v = action(world, "menu_stick").value;
        if v.x.abs().max(v.y.abs()) > 0.5 {
            let dir = if v.x.abs() > v.y.abs() {
                (v.x.signum() as i32, 0)
            } else {
                (0, -(v.y.signum() as i32))
            };
            still = Some(dir);
            let mut nav = world.resource_mut::<UiNav>();
            if nav.held != still {
                asked = still;
                nav.held = still;
                nav.repeat = 0.42;
            }
        }
    }
    {
        let mut nav = world.resource_mut::<UiNav>();
        if still.is_none() || still != nav.held {
            nav.held = still;
            nav.repeat = 0.42;
        } else if asked.is_none() {
            nav.repeat -= dt;
            if nav.repeat <= 0.0 {
                nav.repeat = 0.09;
                asked = nav.held;
            }
        }
    }
    if let Some((dx, dy)) = asked {
        let kind = world
            .get::<UiWidget>(f)
            .map(|w| (w.kind, !w.on_change.is_empty()));
        let handled = match (kind, dx) {
            (Some((UiKind::Slider, _)), d) if d != 0 => {
                widgets::step_slider(world, f, d as f32);
                true
            }
            (Some((UiKind::Toggle, _)), d) if d != 0 => {
                widgets::set_toggle(world, f, d > 0);
                true
            }
            (Some((UiKind::Button, true)), d) if d != 0 => {
                world.resource_mut::<UiNav>().step = d;
                widgets::send(world, f, widgets::Fire::Change(f, d as f32));
                true
            }
            _ => false,
        };
        if !handled && let Some(to) = pick(from, &cands, dx, dy) {
            set_focus(world, Some(to), true);
        }
    }
    // confirming: a click, or a hold for a widget that asks for one
    let Some(f) = world.resource::<UiNav>().focused else {
        return;
    };
    let hold_for = world.get::<UiHold>(f).map(|h| h.0);
    let confirm = action(world, "menu_confirm");
    let hold = action(world, "menu_hold");
    match hold_for {
        Some(secs) => {
            if hold.pressed {
                let fire = {
                    let mut nav = world.resource_mut::<UiNav>();
                    nav.hold += dt;
                    let fire = nav.hold >= secs && !nav.hold_fired;
                    nav.hold_fired |= fire;
                    fire
                };
                if fire {
                    widgets::activate(world, f);
                }
            } else {
                let mut nav = world.resource_mut::<UiNav>();
                nav.hold = 0.0;
                nav.hold_fired = false;
            }
        }
        None => {
            if confirm.just_pressed {
                widgets::activate(world, f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(i: u32, x: f32, y: f32) -> Cand {
        Cand {
            e: Entity::from_raw_u32(i).unwrap(),
            centre: Vec2::new(x, y),
            size: Vec2::new(200.0, 40.0),
        }
    }

    #[test]
    fn down_picks_the_widget_below_and_left_finds_nothing_in_a_column() {
        let list = [c(1, 100.0, 100.0), c(2, 100.0, 160.0), c(3, 100.0, 220.0)];
        assert_eq!(pick(&list[0], &list, 0, 1), Some(list[1].e));
        assert_eq!(pick(&list[1], &list, 0, 1), Some(list[2].e));
        assert_eq!(pick(&list[2], &list, 0, 1), None);
        assert_eq!(pick(&list[2], &list, 0, -1), Some(list[1].e));
        assert_eq!(pick(&list[1], &list, -1, 0), None);
    }

    #[test]
    fn a_widget_in_the_same_column_wins_over_a_nearer_one_off_to_the_side() {
        let list = [c(1, 100.0, 100.0), c(2, 400.0, 130.0), c(3, 100.0, 260.0)];
        assert_eq!(pick(&list[0], &list, 0, 1), Some(list[2].e));
        assert_eq!(pick(&list[0], &list, 1, 0), Some(list[1].e));
    }
}
