//! The functions of the `ui` module.
use super::*;
use crate::widgets::UiDisabled;
use prism_scene::ui_components::{UiList, UiProgress, UiSlider, UiTextInput, UiToggle};

pub struct UiApi;

fn handle_of(v: &GValue) -> Result<usize, String> {
    match v {
        GValue::Struct(fs) => fs
            .iter()
            .find(|(k, _)| k == "h")
            .and_then(|(_, v)| match v {
                GValue::Int(i) => usize::try_from(*i).ok(),
                _ => None,
            })
            .ok_or_else(|| "that is not a widget".to_string()),
        _ => Err("that is not a widget".to_string()),
    }
}

fn widget_value(h: usize) -> GValue {
    GValue::Struct(vec![("h".to_string(), GValue::Int(h as i64))])
}

fn kids_of(v: &GValue) -> Result<Vec<usize>, String> {
    match v {
        GValue::List(items) => items.iter().map(handle_of).collect(),
        _ => Err("the children are not a list of widgets".to_string()),
    }
}

/// An entity that is not there: scripts test `e.is_alive()` (the language's host signatures have no `Option`).
fn opt_entity(e: Option<Entity>) -> GValue {
    entity_value(e.unwrap_or(Entity::PLACEHOLDER))
}

fn build(
    ctx: &mut HostCtx,
    kind: WidgetKind,
    content: &str,
    props: &str,
    kids: &[usize],
) -> Result<GValue, String> {
    let mut ui = ctx.world().resource_mut::<GoboUi>();
    ui.builder
        .add(kind, content, props, kids)
        .map(widget_value)
        .map_err(|e| format!("ui::{}: {e}", kind.name()))
}

/// The entity whose `Text` a text operation means: the widget itself, or the first text under it (a
/// button's label).
fn text_entity(world: &World, e: Entity) -> Option<Entity> {
    if world.get::<Text>(e).is_some() {
        return Some(e);
    }
    let kids = world.get::<Children>(e)?;
    kids.iter().find(|k| world.get::<Text>(*k).is_some())
}

#[gobo::module(name = "ui", ctx = HostCtx)]
impl UiApi {
    /// Is the UI on screen already? False in the first frames, while the renderer still compiles what draws it: open the window (`app::show_window()`) and start heavy loading when it turns true.
    pub fn is_drawn(ctx: &mut HostCtx) -> bool {
        ctx.world()
            .get_resource::<crate::ShaderWork>()
            .is_none_or(|w| w.ui_drawn())
    }

    /// Does the player want the readable font everywhere ("Readable font always" in the settings)? Holding Shift over text shows it in the clear font either way.
    pub fn readable_always(ctx: &mut HostCtx) -> bool {
        ctx.world()
            .get_resource::<crate::Readable>()
            .is_some_and(|r| r.always)
    }

    /// Asks for the readable font everywhere (the setting); text the world wrote (`diegetic`) is never changed. The script keeps the choice in `save::set_bool("prefs.readable_always", ..)`.
    pub fn set_readable_always(ctx: &mut HostCtx, on: bool) {
        if let Some(mut r) = ctx.world().get_resource_mut::<crate::Readable>() {
            r.always = on;
        }
    }

    /// Is some UI text showing in the readable font right now (always on, or Shift held over a text)?
    pub fn readable_now(ctx: &mut HostCtx) -> bool {
        ctx.world()
            .get_resource::<crate::Readable>()
            .is_some_and(|r| r.showing())
    }

    /// How many shader pipelines the renderer is still compiling. A loading screen stays until this is zero, or the things it hides appear one by one.
    pub fn compiling(ctx: &mut HostCtx) -> i64 {
        ctx.world()
            .get_resource::<crate::ShaderWork>()
            .map_or(0, |w| w.compiling() as i64)
    }

    /// Spawn a `.ui.ron` as screen-space UI on the game camera. The entity is the document's root: its controller behaviour (the `"hud::Hud": ()` entry of the root) lives on it, and a reload of the file or of the script keeps that behaviour's state. A document that cannot be read faults the calling system.
    pub fn spawn(ctx: &mut HostCtx, path: String) -> Result<EntityId, String> {
        ctx.world()
            .resource_scope(|w, mut ui: Mut<GoboUi>| {
                spawn::spawn_source(w, &mut ui, Source::Path(path), None)
            })
            .map(|e| EntityId(e.to_bits()))
    }

    /// Spawn a tree built with `ui::column(..)`, `ui::text(..)` and friends. It goes through the same spawner as a file: the entities are the ones a `.ui.ron` of the same tree makes.
    #[gobo(values, sig = "(w: Widget) -> Entity")]
    pub fn spawn_node(ctx: &mut HostCtx, w: GValue) -> Result<GValue, String> {
        let h = handle_of(&w)?;
        ctx.world()
            .resource_scope(|world, mut ui: Mut<GoboUi>| {
                let scene = ui.builder.scene(h, "ui");
                spawn::spawn_source(world, &mut ui, Source::Built(Box::new(scene)), None)
            })
            .map(entity_value)
    }

    /// Spawn a `.ui.ron` inside a widget of another UI (a slot), as a child of it. A UI prefab used as a widget.
    pub fn spawn_under(
        ctx: &mut HostCtx,
        slot: EntityId,
        path: String,
    ) -> Result<EntityId, String> {
        ctx.world()
            .resource_scope(|w, mut ui: Mut<GoboUi>| {
                spawn::spawn_source(w, &mut ui, Source::Path(path), Some(to_entity(slot)))
            })
            .map(|e| EntityId(e.to_bits()))
    }

    /// Build a widget tree inside a slot of an authored UI: what the slot held is removed first. Returns the root of the new part.
    /// The behaviour that calls it also hears `ui::Clicked` and `ui::Changed` of the widgets it built, wherever it lives (the document's controller hears them as well).
    #[gobo(values, sig = "(slot: Entity, w: Widget) -> Entity")]
    pub fn fill(ctx: &mut HostCtx, slot: GValue, w: GValue) -> Result<GValue, String> {
        let h = handle_of(&w)?;
        let GValue::Int(bits) = slot else {
            return Err("ui::fill: the slot is not an entity".into());
        };
        let slot = Entity::from_bits(bits as u64);
        let owner = ctx.caller();
        // a trace build of Bevy shows what the fills of a frame cost, and which of them rebuild
        let _span = bevy::log::info_span!("ui_fill").entered();
        ctx.world()
            .resource_scope(|world, mut ui: Mut<GoboUi>| {
                if world.get_entity(slot).is_err() {
                    ui.fills.remove(&slot);
                    return Err("ui::fill: the slot is gone".to_string());
                }
                let scene = ui.builder.scene(h, "ui");
                // the same tree as last time, still in place: keep it
                if let Some((last, root)) = ui.fills.get(&slot)
                    && *last == scene
                    && world
                        .get::<ChildOf>(*root)
                        .is_some_and(|p| p.parent() == slot)
                {
                    let root = *root;
                    ui.set_fill_owner(root, owner);
                    return Ok(root);
                }
                if let Ok(mut em) = world.get_entity_mut(slot) {
                    em.despawn_related::<Children>();
                }
                let root = spawn::spawn_source(
                    world,
                    &mut ui,
                    Source::Built(Box::new(scene.clone())),
                    Some(slot),
                )?;
                ui.fills.insert(slot, (scene, root));
                ui.set_fill_owner(root, owner);
                Ok(root)
            })
            .map(entity_value)
    }

    /// Take a UI document away, with its controller behaviour.
    pub fn despawn(ctx: &mut HostCtx, root: EntityId) {
        let root = to_entity(root);
        ctx.world().resource_scope(|_, mut ui: Mut<GoboUi>| {
            ui.docs.retain(|d| d.root != root);
        });
        // queued, not done here: the controller's instance goes with the entity only when the runtime is back in the world
        ctx.despawn_later(root);
    }

    /// The widget with this id in any document that is up; an entity that is not alive (`e.is_alive()`) when there is none.
    #[gobo(values, sig = "(id: string) -> Entity")]
    pub fn find(ctx: &mut HostCtx, id: String) -> GValue {
        let ui = ctx.world().resource::<GoboUi>();
        opt_entity(ui.docs.iter().find_map(|d| d.ids.get(&id).copied()))
    }

    /// The widget with this id in the document under `root`; a dead entity when there is none.
    #[gobo(values, sig = "(root: Entity, id: string) -> Entity")]
    pub fn find_in(ctx: &mut HostCtx, root: GValue, id: String) -> GValue {
        let GValue::Int(bits) = root else {
            return opt_entity(None);
        };
        let root = Entity::from_bits(bits as u64);
        let ui = ctx.world().resource::<GoboUi>();
        opt_entity(ui.node(root, &id))
    }

    /// The document a widget is in; a dead entity when it is in none.
    #[gobo(values, sig = "(node: Entity) -> Entity")]
    pub fn root_of(ctx: &mut HostCtx, node: GValue) -> GValue {
        let GValue::Int(bits) = node else {
            return opt_entity(None);
        };
        opt_entity(crate::root_of(ctx.world(), Entity::from_bits(bits as u64)))
    }

    /// The text of a Text widget, or the label of a Button.
    pub fn set_text(ctx: &mut HostCtx, node: EntityId, text: String) {
        let w = ctx.world();
        if let Some(t) = text_entity(w, to_entity(node))
            && let Some(mut c) = w.get_mut::<Text>(t)
            && c.0 != text
        {
            c.0 = text;
        }
    }

    /// The text of a Text or TextInput widget (the label of a Button).
    pub fn text_of(ctx: &mut HostCtx, node: EntityId) -> String {
        let w = ctx.world();
        let e = to_entity(node);
        if let Some(i) = w.get::<UiTextInput>(e) {
            return i.text.clone();
        }
        text_entity(w, e)
            .and_then(|t| w.get::<Text>(t).map(|t| t.0.clone()))
            .unwrap_or_default()
    }

    /// How far a scroll box is scrolled, in pixels from the top (0 for a widget that does not scroll).
    pub fn scroll_of(ctx: &mut HostCtx, node: EntityId) -> f64 {
        ctx.world()
            .get::<ScrollPosition>(to_entity(node))
            .map_or(0.0, |p| f64::from(p.y))
    }

    /// Scrolls a scroll box to this many pixels from the top (what is beyond the end of its content is cut off by the layout).
    /// A panel that is built again keeps its place with `let y = ui::scroll_of(box)`, the new tree, `ui::set_scroll(box, y)`: its content has no size until the frame after.
    pub fn set_scroll(ctx: &mut HostCtx, node: EntityId, y: f64) {
        if let Some(mut p) = ctx.world().get_mut::<ScrollPosition>(to_entity(node)) {
            p.y = (y as f32).max(0.0);
        }
    }

    /// Clicks a button (or flips a toggle) as the mouse would at the next frame: the method it names and `ui::Clicked` follow. For hands-free tests.
    pub fn click(ctx: &mut HostCtx, node: EntityId) {
        ctx.world()
            .resource_mut::<GoboUi>()
            .pending_clicks
            .push(to_entity(node));
    }

    /// Show or hide a widget with everything in it. A hidden widget takes no room in the layout.
    pub fn set_visible(ctx: &mut HostCtx, node: EntityId, visible: bool) {
        if let Some(mut n) = ctx.world().get_mut::<Node>(to_entity(node)) {
            let d = if visible {
                Display::Flex
            } else {
                Display::None
            };
            if n.display != d {
                n.display = d;
            }
        }
    }

    /// The document the menu keys are for (`menu_up`, `menu_down`, `menu_left`, `menu_right`, `menu_confirm`, `menu_hold` of the input map): its buttons, sliders and toggles take the focus, which is styled like the pointer's `hover`. A dead entity ends it. The focus starts on the first widget; `ui::focus(node)` picks another.
    #[gobo(values, sig = "(root: Entity)")]
    pub fn focus_scope(ctx: &mut HostCtx, root: GValue) {
        let GValue::Int(bits) = root else { return };
        ctx.world()
            .resource_mut::<crate::UiNav>()
            .set_scope(Some(Entity::from_bits(bits as u64)));
    }

    /// The menu keys are for no document: nothing has the focus.
    pub fn clear_focus_scope(ctx: &mut HostCtx) {
        ctx.world().resource_mut::<crate::UiNav>().set_scope(None);
    }

    /// Gives the focus to this widget as soon as it is on the screen (inside the document of `focus_scope`).
    pub fn focus(ctx: &mut HostCtx, node: EntityId) {
        ctx.world()
            .resource_mut::<crate::UiNav>()
            .want(to_entity(node));
    }

    /// The widget that has the focus; a dead entity when none has.
    #[gobo(values, sig = "() -> Entity")]
    pub fn focused(ctx: &mut HostCtx) -> GValue {
        opt_entity(ctx.world().resource::<crate::UiNav>().focused())
    }

    /// Does this widget have the focus?
    pub fn is_focused(ctx: &mut HostCtx, node: EntityId) -> bool {
        ctx.world().resource::<crate::UiNav>().focused() == Some(to_entity(node))
    }

    /// A widget that is confirmed by holding the `menu_hold` action for this many seconds (a melt, a reset). 0 takes it away: a plain confirm clicks it again.
    pub fn set_hold(ctx: &mut HostCtx, node: EntityId, seconds: f64) {
        if let Ok(mut em) = ctx.world().get_entity_mut(to_entity(node)) {
            if seconds > 0.0 {
                em.insert(crate::UiHold(seconds as f32));
            } else {
                em.remove::<crate::UiHold>();
            }
        }
    }

    /// How far the hold on the focused widget is: 0 to 1.
    pub fn hold_progress(ctx: &mut HostCtx) -> f64 {
        let w = ctx.world();
        f64::from(w.resource::<crate::UiNav>().progress_of(w))
    }

    /// Inside an `on_change` method of a `< value >` button: which way the player pushed, -1 (left) or 1 (right).
    pub fn nav_step(ctx: &mut HostCtx) -> i64 {
        i64::from(ctx.world().resource::<crate::UiNav>().step())
    }

    /// A widget's `left`, `top`, `width`, `height` (pixels) or `opacity` (the alpha of its background, 0 to 1) moving from `from` to `to` over `seconds`, in `steps` whole steps (0 is smooth). A new glide of the same property replaces the running one.
    pub fn glide(
        ctx: &mut HostCtx,
        node: EntityId,
        prop: String,
        from: f64,
        to: f64,
        seconds: f64,
        steps: i64,
    ) -> Result<(), String> {
        let p = crate::TweenProp::parse(&prop).ok_or_else(|| {
            format!("ui::glide: `{prop}` is not left, top, width, height or opacity")
        })?;
        crate::tween::start_number(
            ctx.world(),
            to_entity(node),
            p,
            from as f32,
            to as f32,
            seconds as f32,
            steps.max(0) as u32,
        );
        Ok(())
    }

    /// A widget's `background`, text `color` or `border_color` moving between two colours (`"#rrggbb"` or `"#rrggbbaa"`), like `glide`.
    pub fn glide_color(
        ctx: &mut HostCtx,
        node: EntityId,
        prop: String,
        from: String,
        to: String,
        seconds: f64,
        steps: i64,
    ) -> Result<(), String> {
        let p = crate::TweenProp::parse(&prop).ok_or_else(|| {
            format!("ui::glide_color: `{prop}` is not background, color or border_color")
        })?;
        crate::tween::start_colour(
            ctx.world(),
            to_entity(node),
            p,
            &from,
            &to,
            seconds as f32,
            steps.max(0) as u32,
        )
        .map_err(|e| format!("ui::glide_color: {e}"))
    }

    /// Is this widget still moving?
    pub fn gliding(ctx: &mut HostCtx, node: EntityId) -> bool {
        ctx.world()
            .get::<crate::UiTween>(to_entity(node))
            .is_some_and(|t| !t.is_empty())
    }

    /// "Calm menus": every tween jumps to its end at once.
    pub fn set_calm(ctx: &mut HostCtx, on: bool) {
        ctx.world().resource_mut::<crate::UiCalm>().0 = on;
    }

    /// A disabled widget does not react to the pointer and shows its `disabled` style.
    pub fn set_enabled(ctx: &mut HostCtx, node: EntityId, enabled: bool) {
        let w = ctx.world();
        if let Ok(mut em) = w.get_entity_mut(to_entity(node)) {
            if enabled {
                em.remove::<UiDisabled>();
            } else {
                em.insert(UiDisabled);
            }
        }
    }

    /// The value of a Slider or a Progress.
    pub fn set_value(ctx: &mut HostCtx, node: EntityId, v: f64) {
        let w = ctx.world();
        let e = to_entity(node);
        if let Some(mut s) = w.get_mut::<UiSlider>(e) {
            let (lo, hi) = (s.min.min(s.max), s.max.max(s.min));
            let v = (v as f32).clamp(lo, hi);
            if s.value != v {
                s.value = v;
            }
        } else if let Some(mut p) = w.get_mut::<UiProgress>(e) {
            let v = (v as f32).clamp(0.0, 1.0);
            if p.value != v {
                p.value = v;
            }
        }
    }

    /// The value of a Slider or a Progress.
    pub fn value_of(ctx: &mut HostCtx, node: EntityId) -> f64 {
        let w = ctx.world();
        let e = to_entity(node);
        w.get::<UiSlider>(e)
            .map(|s| f64::from(s.value))
            .or_else(|| w.get::<UiProgress>(e).map(|p| f64::from(p.value)))
            .unwrap_or(0.0)
    }

    /// A Toggle's state.
    pub fn set_on(ctx: &mut HostCtx, node: EntityId, on: bool) {
        if let Some(mut t) = ctx.world().get_mut::<UiToggle>(to_entity(node))
            && t.on != on
        {
            t.on = on;
        }
    }

    /// A Toggle's state.
    pub fn is_on(ctx: &mut HostCtx, node: EntityId) -> bool {
        ctx.world()
            .get::<UiToggle>(to_entity(node))
            .is_some_and(|t| t.on)
    }

    /// The rows of a List.
    #[gobo(values, sig = "(node: Entity, items: [string])")]
    pub fn set_items(ctx: &mut HostCtx, node: GValue, items: GValue) {
        let (GValue::Int(bits), GValue::List(items)) = (node, items) else {
            return;
        };
        let items: Vec<String> = items
            .into_iter()
            .filter_map(|v| match v {
                GValue::Str(s) => Some(s),
                _ => None,
            })
            .collect();
        if let Some(mut l) = ctx
            .world()
            .get_mut::<UiList>(Entity::from_bits(bits as u64))
            && l.items != items
        {
            l.items = items;
        }
    }

    /// A box. `props` is a list of `key: value` pairs separated by `;`: the layout and colours of the widget (`gap: 8; padding: 12; background: $panel`) and `id`, `class`, `on_click`, `on_change`.
    #[gobo(values, sig = "(props: string, kids: [Widget]) -> Widget")]
    pub fn panel(ctx: &mut HostCtx, props: String, kids: GValue) -> Result<GValue, String> {
        build(ctx, WidgetKind::Panel, "", &props, &kids_of(&kids)?)
    }

    /// A box that stacks its children top to bottom (`direction: column`).
    #[gobo(values, sig = "(props: string, kids: [Widget]) -> Widget")]
    pub fn column(ctx: &mut HostCtx, props: String, kids: GValue) -> Result<GValue, String> {
        let props = format!("direction: column; {props}");
        build(ctx, WidgetKind::Panel, "", &props, &kids_of(&kids)?)
    }

    /// A box that lines its children up left to right (`direction: row`).
    #[gobo(values, sig = "(props: string, kids: [Widget]) -> Widget")]
    pub fn row(ctx: &mut HostCtx, props: String, kids: GValue) -> Result<GValue, String> {
        let props = format!("direction: row; {props}");
        build(ctx, WidgetKind::Panel, "", &props, &kids_of(&kids)?)
    }

    /// A box whose children lie over each other (`display: stack`).
    #[gobo(values, sig = "(props: string, kids: [Widget]) -> Widget")]
    pub fn stack(ctx: &mut HostCtx, props: String, kids: GValue) -> Result<GValue, String> {
        let props = format!("display: stack; {props}");
        build(ctx, WidgetKind::Panel, "", &props, &kids_of(&kids)?)
    }

    /// A box that lays its children out in a grid: `columns: 3`.
    #[gobo(values, sig = "(props: string, kids: [Widget]) -> Widget")]
    pub fn grid(ctx: &mut HostCtx, props: String, kids: GValue) -> Result<GValue, String> {
        let props = format!("display: grid; {props}");
        build(ctx, WidgetKind::Panel, "", &props, &kids_of(&kids)?)
    }

    /// A box that scrolls its children with the wheel.
    #[gobo(values, sig = "(props: string, kids: [Widget]) -> Widget")]
    pub fn scroll(ctx: &mut HostCtx, props: String, kids: GValue) -> Result<GValue, String> {
        build(ctx, WidgetKind::Scroll, "", &props, &kids_of(&kids)?)
    }

    /// Text. `{name}` or `{name:0.0}` in it is bound to the field `name` of the document's controller: the text is rewritten only when the field's value changed (write a literal brace as `\{`).
    #[gobo(values, sig = "(content: string, props: string) -> Widget")]
    pub fn text(ctx: &mut HostCtx, content: String, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::Text, &content, &props, &[])
    }

    /// A picture, by its path under the asset root.
    #[gobo(values, sig = "(path: string, props: string) -> Widget")]
    pub fn image(ctx: &mut HostCtx, path: String, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::Image, &path, &props, &[])
    }

    /// A button. `on_click: pause` names a method of the controller (`fn pause(var self)`); every click is also the event `ui::Clicked`.
    #[gobo(values, sig = "(label: string, props: string) -> Widget")]
    pub fn button(ctx: &mut HostCtx, label: String, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::Button, &label, &props, &[])
    }

    /// A slider: `min`, `max`, `value`, `step`, `on_change`.
    #[gobo(values, sig = "(props: string) -> Widget")]
    pub fn slider(ctx: &mut HostCtx, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::Slider, "", &props, &[])
    }

    /// An on/off switch: `on: true`, `on_change`.
    #[gobo(values, sig = "(label: string, props: string) -> Widget")]
    pub fn toggle(ctx: &mut HostCtx, label: String, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::Toggle, &label, &props, &[])
    }

    /// A bar that shows `value` (0 to 1) of its width.
    #[gobo(values, sig = "(props: string) -> Widget")]
    pub fn progress(ctx: &mut HostCtx, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::Progress, "", &props, &[])
    }

    /// Rows of text.
    #[gobo(values, sig = "(items: [string], props: string) -> Widget")]
    pub fn list(ctx: &mut HostCtx, items: GValue, props: String) -> Result<GValue, String> {
        let GValue::List(items) = items else {
            return Err("ui::list: the items are not a list".into());
        };
        let rows: Vec<String> = items
            .into_iter()
            .filter_map(|v| match v {
                GValue::Str(s) => Some(s),
                _ => None,
            })
            .collect();
        build(ctx, WidgetKind::List, &rows.join("\n"), &props, &[])
    }

    /// A line of editable text: `placeholder`, `on_change`.
    #[gobo(values, sig = "(props: string) -> Widget")]
    pub fn text_input(ctx: &mut HostCtx, props: String) -> Result<GValue, String> {
        build(ctx, WidgetKind::TextInput, "", &props, &[])
    }
}
