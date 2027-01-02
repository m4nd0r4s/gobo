//! What makes the widgets work: the pointer, dragging, typing, scrolling, the parts a widget draws
//! (a slider's fill, a toggle's mark, a list's rows), style states, and bindings.
use super::*;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::MouseWheel;
use bevy::ui::ScrollPosition;
use prism_scene::ui::{Shown, Template};
use prism_scene::ui_components::{UiList, UiProgress, UiSlider, UiStates, UiTextInput, UiToggle};

/// A widget that ignores the pointer and shows its `disabled` style.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct UiDisabled;

/// The background a widget has when nothing is hovering or pressing it.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiBase(pub Color);

/// The border a widget has when nothing is hovering or pressing it (a style whose `hover`,
/// `pressed` or `disabled` sets `border_color` changes it).
#[derive(Component, Clone, Debug)]
pub struct UiBaseBorder(pub BorderColor);

/// Something in the interface was used: a button clicked, a toggle flipped, a slider moved. The sounds of the interface listen to this.
#[derive(Message, Clone, Debug)]
pub struct UiUsed {
    pub entity: Entity,
    pub kind: UiKind,
    /// The method the click or the change calls on the controller (`resume`, `master_changed`), empty when there is none.
    pub method: String,
    /// The value of a slider (its position, 0 to 1 over its range) or of a toggle (0 or 1); 0 for a click.
    pub value: f32,
}

/// A press that began on this widget (a click is a press and a release over it).
#[derive(Component, Clone, Copy, Debug)]
struct UiPress;

/// A text with `{name}` in it: shown from the controller, rewritten only when a value changed.
#[derive(Component, Clone, Debug)]
pub struct UiBinding {
    pub template: Template,
    /// What the text was last rendered with.
    pub last: Vec<Shown>,
}

/// What a part of a widget is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartKind {
    /// The filled part of a slider or progress bar.
    Fill,
    /// The mark of a toggle that is on.
    Mark,
    /// The text of a text input.
    Input,
    /// One row of a list.
    Row(usize),
}

/// An entity a widget made for itself.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiPart {
    pub owner: Entity,
    pub kind: PartKind,
}

/// The text input that has the keyboard, and the changes typing made since the last frame.
#[derive(Resource, Default)]
pub struct UiFocus {
    pub focused: Option<Entity>,
    changed: Vec<Entity>,
}

#[derive(Clone, Copy)]
pub(crate) enum Fire {
    Click(Entity),
    Change(Entity, f32),
}

pub(crate) fn send(world: &mut World, node: Entity, fire: Fire) {
    let Some(mut root) = crate::root_of(world, node) else {
        return;
    };
    // a tree a script built (`ui::fill`) has no controller of its own: it answers to the document it was filled into,
    // and the behaviour that filled it hears it too
    let mut owners: Vec<Entity> = Vec::new();
    loop {
        let has_controller =
            crate::spawn::controller_of(world.resource::<GoboUi>(), root).is_some();
        if let Some(&owner) = world.resource::<GoboUi>().fill_owners.get(&root)
            && !owners.contains(&owner)
        {
            owners.push(owner);
        }
        let outer = world
            .get::<ChildOf>(root)
            .and_then(|c| crate::root_of(world, c.parent()));
        match outer {
            Some(up) if !has_controller => root = up,
            _ => break,
        }
    }
    let ty = {
        let ui = world.resource::<GoboUi>();
        crate::spawn::controller_of(ui, root)
    };
    let Some(w) = world.get::<UiWidget>(node) else {
        return;
    };
    let method = match fire {
        Fire::Click(_) => w.on_click.clone(),
        Fire::Change(..) => w.on_change.clone(),
    };
    let (kind, shown) = (w.kind, fire);
    let position = match (kind, world.get::<UiSlider>(node)) {
        (UiKind::Slider, Some(s)) if (s.max - s.min).abs() > f32::EPSILON => {
            (s.value - s.min) / (s.max - s.min)
        }
        _ => 0.0,
    };
    // a text field that changed is not a sound of the interface; a toggle sends a click and a change, and only the change counts
    let used = match shown {
        Fire::Click(_) => kind != UiKind::Toggle,
        Fire::Change(..) => matches!(kind, UiKind::Slider | UiKind::Toggle),
    };
    if used {
        let value = match (shown, kind) {
            (Fire::Change(_, v), UiKind::Toggle) => v,
            (Fire::Change(..), UiKind::Slider) => position,
            _ => 0.0,
        };
        world.write_message(UiUsed {
            entity: node,
            kind,
            method: method.clone(),
            value,
        });
    }
    let Some(ty) = ty else {
        return;
    };
    if !method.is_empty()
        && let Err(e) = world.call_behaviour_method(root, &ty, &method)
    {
        warn!("ui: {method}: {e}");
    }
    let (name, value) = match fire {
        Fire::Click(n) => (
            "Clicked",
            GValue::Struct(vec![("node".to_string(), entity_value(n))]),
        ),
        Fire::Change(n, v) => (
            "Changed",
            GValue::Struct(vec![
                ("node".to_string(), entity_value(n)),
                ("value".to_string(), GValue::Float(f64::from(v))),
            ]),
        ),
    };
    // no handler declared anywhere is not an error
    let mut rt = world.resource_mut::<GoboRuntime>();
    let _ = rt.send_event(name, root, &value);
    for owner in owners.into_iter().filter(|o| *o != root) {
        let _ = rt.send_event(name, owner, &value);
    }
}

/// What a click does to a widget, done from the keyboard or a gamepad: a button is clicked, a toggle flips.
pub(crate) fn activate(world: &mut World, node: Entity) {
    match world.get::<UiWidget>(node).map(|w| w.kind) {
        Some(UiKind::Button) => send(world, node, Fire::Click(node)),
        Some(UiKind::Toggle) => {
            if let Some(mut t) = world.get_mut::<UiToggle>(node) {
                t.on = !t.on;
                let v = if t.on { 1.0 } else { 0.0 };
                send(world, node, Fire::Click(node));
                send(world, node, Fire::Change(node, v));
            }
        }
        _ => {}
    }
}

/// A toggle set to a side (left is off, right is on); true when it changed.
pub(crate) fn set_toggle(world: &mut World, node: Entity, on: bool) -> bool {
    let Some(mut t) = world.get_mut::<UiToggle>(node) else {
        return false;
    };
    if t.on == on {
        return false;
    }
    t.on = on;
    send(world, node, Fire::Change(node, if on { 1.0 } else { 0.0 }));
    true
}

/// A slider moved one notch (`dir` is -1 or 1): its step, or a twentieth of its range. True when it moved.
pub(crate) fn step_slider(world: &mut World, node: Entity, dir: f32) -> bool {
    let Some(mut s) = world.get_mut::<UiSlider>(node) else {
        return false;
    };
    let (lo, hi) = (s.min.min(s.max), s.max.max(s.min));
    let notch = if s.step > 0.0 {
        s.step
    } else {
        (hi - lo) / 20.0
    };
    let v = (s.value + dir * notch).clamp(lo, hi);
    let v = if s.step > 0.0 {
        (lo + ((v - lo) / s.step).round() * s.step).clamp(lo, hi)
    } else {
        v
    };
    if (v - s.value).abs() < f32::EPSILON {
        return false;
    }
    s.value = v;
    send(world, node, Fire::Change(node, v));
    true
}

fn quantize(min: f32, max: f32, step: f32, t: f32) -> f32 {
    let v = min + t.clamp(0.0, 1.0) * (max - min);
    if step > 0.0 {
        let n = ((v - min) / step).round();
        (min + n * step).clamp(min.min(max), max.max(min))
    } else {
        v
    }
}

/// Where fingers left the screen in this frame, in its pixels. Bevy knows no pointer any more when the finger is gone, and says
/// that the button it was on is not under one.
fn lifted(world: &mut World) -> Vec<Vec2> {
    let Some(touches) = world.get_resource::<bevy::input::touch::Touches>() else {
        return Vec::new();
    };
    let at: Vec<Vec2> = touches.iter_just_released().map(|t| t.position()).collect();
    if at.is_empty() {
        return at;
    }
    let scale = world
        .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
        .iter(world)
        .next()
        .map_or(1.0, |w| w.scale_factor());
    at.into_iter().map(|p| p * scale).collect()
}

/// Presses, releases, dragging, and the changes typing made: methods and events go to the controller.
pub fn interact(world: &mut World) {
    for node in std::mem::take(&mut world.resource_mut::<GoboUi>().pending_clicks) {
        activate(world, node);
    }
    struct Row {
        e: Entity,
        pressed: bool,
        was: bool,
        over: bool,
        kind: UiKind,
        x: Option<f32>,
    }
    let lifted = lifted(world);
    let rows: Vec<Row> = world
        .query_filtered::<(
            Entity,
            &Interaction,
            &UiWidget,
            Option<&RelativeCursorPosition>,
            Has<UiPress>,
            Option<(&bevy::ui::ComputedNode, &bevy::ui::UiGlobalTransform)>,
        ), Without<UiDisabled>>()
        .iter(world)
        .map(|(e, i, w, rel, was, area)| Row {
            e,
            pressed: *i == Interaction::Pressed,
            was,
            over: *i != Interaction::None
                || area.is_some_and(|(n, t)| lifted.iter().any(|at| n.contains_point(*t, *at))),
            kind: w.kind,
            x: rel.and_then(|r| r.normalized).map(|n| n.x + 0.5),
        })
        .collect();
    let mut fires = Vec::new();
    for r in rows {
        if r.pressed && !r.was {
            world.entity_mut(r.e).insert(UiPress);
            if r.kind == UiKind::TextInput {
                world.resource_mut::<UiFocus>().focused = Some(r.e);
            }
        }
        if r.kind == UiKind::Slider
            && r.pressed
            && let Some(x) = r.x
            && let Some(mut s) = world.get_mut::<UiSlider>(r.e)
        {
            let v = quantize(s.min, s.max, s.step, x);
            if v != s.value {
                s.value = v;
                fires.push(Fire::Change(r.e, v));
            }
        }
        if !r.pressed && r.was {
            world.entity_mut(r.e).remove::<UiPress>();
            if r.over {
                match r.kind {
                    UiKind::Button => fires.push(Fire::Click(r.e)),
                    UiKind::Toggle => {
                        if let Some(mut t) = world.get_mut::<UiToggle>(r.e) {
                            t.on = !t.on;
                            let v = if t.on { 1.0 } else { 0.0 };
                            fires.push(Fire::Click(r.e));
                            fires.push(Fire::Change(r.e, v));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    for e in std::mem::take(&mut world.resource_mut::<UiFocus>().changed) {
        fires.push(Fire::Change(e, 0.0));
    }
    for f in fires {
        let node = match f {
            Fire::Click(n) | Fire::Change(n, _) => n,
        };
        send(world, node, f);
    }
}

/// Typing into the focused text input.
pub fn keyboard(
    mut keys: MessageReader<KeyboardInput>,
    mut focus: ResMut<UiFocus>,
    mut inputs: Query<&mut UiTextInput>,
) {
    let Some(e) = focus.focused else {
        keys.clear();
        return;
    };
    let Ok(mut input) = inputs.get_mut(e) else {
        keys.clear();
        focus.focused = None;
        return;
    };
    let mut changed = false;
    for k in keys.read() {
        if !k.state.is_pressed() {
            continue;
        }
        match &k.logical_key {
            Key::Backspace => changed |= input.text.pop().is_some(),
            Key::Escape | Key::Enter => {
                focus.focused = None;
                break;
            }
            _ => {
                if let Some(t) = &k.text {
                    let t: String = t.chars().filter(|c| !c.is_control()).collect();
                    if !t.is_empty() {
                        input.text.push_str(&t);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        focus.changed.push(e);
    }
}

/// The wheel over a scroll box moves its content.
pub fn scroll(
    mut wheel: MessageReader<MouseWheel>,
    mut boxes: Query<(&UiWidget, &RelativeCursorPosition, &mut ScrollPosition)>,
) {
    let dy: f32 = wheel
        .read()
        .map(|w| match w.unit {
            bevy::input::mouse::MouseScrollUnit::Line => w.y * 24.0,
            bevy::input::mouse::MouseScrollUnit::Pixel => w.y,
        })
        .sum();
    if dy == 0.0 {
        return;
    }
    for (w, rel, mut pos) in &mut boxes {
        if w.kind == UiKind::Scroll && rel.cursor_over {
            pos.y = (pos.y - dy).max(0.0);
        }
    }
}

fn shown_of(v: &GValue) -> Option<Shown> {
    match v {
        GValue::Int(i) => Some(Shown::Int(*i)),
        GValue::Float(f) => Some(Shown::Float(*f)),
        GValue::Bool(b) => Some(Shown::Bool(*b)),
        GValue::Str(s) => Some(Shown::Str(s.clone())),
        GValue::Some(v) => shown_of(v),
        GValue::Enum { variant, .. } => Some(Shown::Str(variant.clone())),
        _ => None,
    }
}

fn lookup(v: &GValue, path: &str) -> Option<Shown> {
    let mut cur = v;
    for seg in path.split('.') {
        match cur {
            GValue::Struct(fs) => cur = &fs.iter().find(|(k, _)| k == seg)?.1,
            _ => return None,
        }
    }
    shown_of(cur)
}

/// Bindings: read each controller once, compare the values a text shows with the ones it showed, and
/// rewrite the text only when one changed.
pub fn bind(world: &mut World) {
    let list: Vec<Entity> = world
        .query_filtered::<Entity, With<UiBinding>>()
        .iter(world)
        .collect();
    if list.is_empty() {
        return;
    }
    let mut controllers: HashMap<Entity, Option<GValue>> = HashMap::new();
    for e in list {
        let Some(root) = crate::root_of(world, e) else {
            continue;
        };
        controllers.entry(root).or_insert_with(|| {
            let ty = crate::spawn::controller_of(world.resource::<GoboUi>(), root);
            ty.and_then(|t| world.behaviour_value(root, &t))
        });
        let Some(Some(ctl)) = controllers.get(&root) else {
            continue;
        };
        let Some(b) = world.get::<UiBinding>(e) else {
            continue;
        };
        let now: Vec<Shown> = b
            .template
            .vars()
            .map(|v| lookup(ctl, v).unwrap_or(Shown::Str(format!("?{v}"))))
            .collect();
        if now == b.last {
            continue;
        }
        let mut it = now.iter();
        let text = b.template.render(|_| it.next().cloned());
        if let Some(mut t) = world.get_mut::<Text>(e)
            && t.0 != text
        {
            t.0 = text;
        }
        if let Some(mut b) = world.get_mut::<UiBinding>(e) {
            b.last = now;
        }
    }
}

/// The hover, pressed and disabled colours.
#[allow(clippy::type_complexity)]
pub fn paint_states(
    mut q: Query<(
        &Interaction,
        Has<UiDisabled>,
        Has<crate::focus::UiFocused>,
        &UiStates,
        &UiBase,
        &mut BackgroundColor,
    )>,
) {
    for (i, disabled, focused, st, base, mut bg) in &mut q {
        let want = if disabled {
            st.disabled_bg
        } else {
            match i {
                Interaction::Pressed => st.pressed_bg.or(st.hover_bg),
                Interaction::Hovered => st.hover_bg,
                Interaction::None if focused => st.hover_bg,
                Interaction::None => None,
            }
        }
        .unwrap_or(base.0);
        if bg.0 != want {
            bg.0 = want;
        }
    }
}

/// The colour a widget's text takes while it is hovered, focused, pressed or disabled (the style's `hover: (color: ..)`), put back when the state ends.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiBaseText(pub Color);

/// Text colours of the states: every text inside the widget takes it (the label of a button).
#[allow(clippy::type_complexity)]
pub fn paint_text_states(
    widgets: Query<
        (
            Entity,
            &Interaction,
            Has<UiDisabled>,
            Has<crate::focus::UiFocused>,
            &UiStates,
        ),
        Or<(Changed<Interaction>, Added<UiStates>, Changed<UiStates>)>,
    >,
    focus_changes: Query<Entity, Changed<crate::focus::UiFocused>>,
    mut removed: RemovedComponents<crate::focus::UiFocused>,
    all: Query<(
        Entity,
        &Interaction,
        Has<UiDisabled>,
        Has<crate::focus::UiFocused>,
        &UiStates,
    )>,
    children: Query<&Children>,
    mut texts: Query<(&mut TextColor, Option<&UiBaseText>), With<Text>>,
    mut commands: Commands,
) {
    let mut todo: Vec<Entity> = widgets.iter().map(|w| w.0).collect();
    todo.extend(focus_changes.iter());
    todo.extend(removed.read());
    todo.sort();
    todo.dedup();
    for e in todo {
        let Ok((_, i, disabled, focused, st)) = all.get(e) else {
            continue;
        };
        if st.hover_text.is_none() && st.pressed_text.is_none() && st.disabled_text.is_none() {
            continue;
        }
        let want = if disabled {
            st.disabled_text
        } else {
            match i {
                Interaction::Pressed => st.pressed_text.or(st.hover_text),
                Interaction::Hovered => st.hover_text,
                Interaction::None if focused => st.hover_text,
                Interaction::None => None,
            }
        };
        let mut stack: Vec<Entity> = children
            .get(e)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        if texts.contains(e) {
            stack.push(e);
        }
        while let Some(t) = stack.pop() {
            if let Ok((mut colour, base)) = texts.get_mut(t) {
                let base = match base {
                    Some(b) => b.0,
                    None => {
                        commands.entity(t).insert(UiBaseText(colour.0));
                        colour.0
                    }
                };
                let to = want.unwrap_or(base);
                if colour.0 != to {
                    colour.0 = to;
                }
            }
            if let Ok(c) = children.get(t) {
                stack.extend(c.iter());
            }
        }
    }
}

/// The hover, pressed and disabled border colours (`hover: (border_color: ..)`).
#[allow(clippy::type_complexity)]
pub fn paint_border_states(
    mut q: Query<(
        &Interaction,
        Has<UiDisabled>,
        Has<crate::focus::UiFocused>,
        &UiStates,
        &UiBaseBorder,
        &mut BorderColor,
    )>,
) {
    for (i, disabled, focused, st, base, mut border) in &mut q {
        let want = if disabled {
            st.disabled_border
        } else {
            match i {
                Interaction::Pressed => st.pressed_border.or(st.hover_border),
                Interaction::Hovered => st.hover_border,
                Interaction::None if focused => st.hover_border,
                Interaction::None => None,
            }
        }
        .map_or_else(|| base.0, BorderColor::all);
        if *border != want {
            *border = want;
        }
    }
}

/// What the parts show: fills, marks, input text, and the rows of lists whose items changed.
#[allow(clippy::type_complexity)]
pub fn sync_parts(
    mut commands: Commands,
    mut parts: Query<(Entity, &UiPart, Option<&mut Node>, Option<&mut Text>)>,
    sliders: Query<&UiSlider>,
    progress: Query<&UiProgress>,
    toggles: Query<&UiToggle>,
    inputs: Query<&UiTextInput>,
    lists: Query<(Entity, &UiList), Changed<UiList>>,
) {
    for (_, p, node, text) in &mut parts {
        match p.kind {
            PartKind::Fill => {
                let frac = if let Ok(s) = sliders.get(p.owner) {
                    let span = s.max - s.min;
                    if span.abs() < f32::EPSILON {
                        0.0
                    } else {
                        (s.value - s.min) / span
                    }
                } else if let Ok(g) = progress.get(p.owner) {
                    g.value
                } else {
                    continue;
                };
                if let Some(mut n) = node {
                    let w = Val::Percent(frac.clamp(0.0, 1.0) * 100.0);
                    if n.width != w {
                        n.width = w;
                    }
                }
            }
            PartKind::Mark => {
                if let (Ok(t), Some(mut n)) = (toggles.get(p.owner), node) {
                    let d = if t.on { Display::Flex } else { Display::None };
                    if n.display != d {
                        n.display = d;
                    }
                }
            }
            PartKind::Input => {
                if let (Ok(i), Some(mut t)) = (inputs.get(p.owner), text) {
                    let shown = if i.text.is_empty() {
                        &i.placeholder
                    } else {
                        &i.text
                    };
                    if &t.0 != shown {
                        t.0 = shown.clone();
                    }
                }
            }
            PartKind::Row(_) => {}
        }
    }
    for (owner, l) in &lists {
        for (e, p, ..) in &parts {
            if p.owner == owner && matches!(p.kind, PartKind::Row(_)) {
                commands.entity(e).despawn();
            }
        }
        for (i, t) in l.items.iter().enumerate() {
            commands.spawn((
                Name::new("part"),
                UiPart {
                    owner,
                    kind: PartKind::Row(i),
                },
                Text::new(t.clone()),
                TextColor(Color::WHITE),
                ChildOf(owner),
            ));
        }
    }
}
