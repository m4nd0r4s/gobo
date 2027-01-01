//! Spawning documents, wiring their controllers, and reloading them when their files change.
use super::*;
use crate::widgets::{PartKind, UiBase, UiBaseBorder, UiBinding, UiPart};
use bevy::asset::AssetServer;
use prism_scene::reflect::{BuildCtx, insert_component};
use prism_scene::sdm::ComponentData;
use prism_scene::spawn::spawn_scene;
use prism_scene::ui::Template;
use prism_scene::ui_components::{UiList, UiProgress, UiSlider, UiStates, UiTextInput, UiToggle};

/// A document read and styled, ready to spawn under a holder.
struct Built {
    /// The widgets below the root.
    flat: Scene,
    /// The root's components that are not the controller's.
    root_comps: Vec<ComponentData>,
    root_id: String,
    root_name: String,
    controller: Option<(String, String)>,
    deps: Vec<String>,
}

fn build(ui: &mut GoboUi, source: &Source) -> Result<Built, String> {
    let (mut flat, mut deps) = match source {
        Source::Path(p) => ui.flat_of(p)?,
        Source::Built(s) => ((**s).clone(), Vec::new()),
    };
    let mut sheets = ui.sheets.clone();
    if let Some(items) = flat
        .settings
        .as_ref()
        .and_then(|s| s.field("styles"))
        .and_then(|v| v.items())
    {
        for p in items.iter().filter_map(|v| v.as_str()) {
            if !sheets.iter().any(|s| s == p) {
                sheets.push(p.to_string());
            }
        }
    }
    let mut loaded = Vec::new();
    for p in &sheets {
        deps.push(p.clone());
        match ui.sheet(p) {
            Ok(s) => loaded.push(s),
            Err(e) => warn!("ui: {e}"),
        }
    }
    let refs: Vec<&StyleSheet> = loaded.iter().map(|s| &**s).collect();
    for p in doc::apply_styles(&mut flat, &refs) {
        warn!("ui: {p}");
    }
    let root = doc::root_of(&flat)
        .ok_or_else(|| "the document has no entities".to_string())?
        .clone();
    let controller = doc::controller(&flat).map(|(t, v)| (t.to_string(), v.to_ron()));
    flat.entities.retain(|e| e.id != root.id);
    for e in &mut flat.entities {
        if e.parent.as_deref() == Some(root.id.as_str()) {
            e.parent = None;
        }
    }
    Ok(Built {
        flat,
        root_comps: root
            .components
            .iter()
            .filter(|c| !c.ty.contains("::"))
            .cloned()
            .collect(),
        root_id: root.id.clone(),
        root_name: root.name.clone(),
        controller,
        deps,
    })
}

fn new_holder(world: &mut World, name: &str, parent: Option<Entity>) -> Entity {
    let node = match parent {
        Some(_) => Node::default(),
        None => Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
    };
    let e = world
        .spawn((
            Name::new(name.to_string()),
            UiRoot {
                path: name.to_string(),
            },
            // the Studio's Hierarchy tells where a widget came from by its scene's `rel`
            prism_scene::spawn::SpawnedScene {
                rel: name.to_string(),
            },
            node,
            Visibility::default(),
        ))
        .id();
    if let Some(p) = parent {
        world.entity_mut(e).insert(ChildOf(p));
    }
    e
}

/// The root's `Node` over the full-screen one: what the root does not set is the full screen's.
fn full_screen(own: &prism_scene::Value) -> prism_scene::Value {
    use prism_scene::Value;
    let base =
        Value::parse("(position_type: Absolute, width: Percent(100.0), height: Percent(100.0))")
            .unwrap_or(Value::Struct(None, Vec::new()));
    match (base, own) {
        (Value::Struct(name, mut fields), Value::Struct(_, own)) => {
            for (k, v) in own {
                fields.retain(|(fk, _)| fk != k);
                fields.push((k.clone(), v.clone()));
            }
            Value::Struct(name, fields)
        }
        (_, own) => own.clone(),
    }
}

/// Fill the holder: the root's components, the widgets, and what makes them work.
fn populate(world: &mut World, holder: Entity, b: &Built) -> HashMap<String, Entity> {
    {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let reg = registry.read();
        let server = world.get_resource::<AssetServer>().cloned();
        let ctx = BuildCtx {
            assets: server.as_ref(),
        };
        let screen = world.get::<ChildOf>(holder).is_none();
        let mut em = world.entity_mut(holder);
        em.insert(Name::new(b.root_name.clone()));
        for c in &b.root_comps {
            // a root's `Node` (from its own values or its classes) still fills the screen
            let value = if screen && c.ty == "Node" {
                full_screen(&c.value)
            } else {
                c.value.clone()
            };
            if let Err(e) = insert_component(&mut em, &reg, &c.ty, &value, &ctx) {
                warn!("ui: {}: {}: {e}", b.root_id, c.ty);
            }
        }
    }
    for p in spawn_scene(world, &b.flat, holder, &opts()).problems {
        warn!("ui: {}: {}", p.0, p.1);
    }
    let mut ids = HashMap::new();
    let mut stack = vec![holder];
    while let Some(e) = stack.pop() {
        if let Some(kids) = world.get::<Children>(e) {
            stack.extend(kids.iter());
        }
        if e != holder
            && let Some(id) = world.get::<SceneEntityId>(e)
        {
            ids.insert(id.0.clone(), e);
        }
    }
    ids.insert(b.root_id.clone(), holder);
    for se in &b.flat.entities {
        if let Some(&e) = ids.get(&se.id) {
            decorate(world, e, se);
        }
    }
    ids
}

fn part(world: &mut World, owner: Entity, kind: PartKind, node: Node, bg: Color) {
    world.spawn((
        Name::new("part"),
        UiPart { owner, kind },
        node,
        BackgroundColor(bg),
        ChildOf(owner),
    ));
}

fn text_part(world: &mut World, owner: Entity, kind: PartKind, text: &str, color: Color) {
    world.spawn((
        Name::new("part"),
        UiPart { owner, kind },
        Text::new(text),
        TextColor(color),
        ChildOf(owner),
    ));
}

/// What a widget needs beyond its components: the pointer, its parts, its binding.
fn decorate(world: &mut World, e: Entity, se: &prism_scene::sdm::SceneEntity) {
    let kind = doc::kind_of(se);
    let ink = world
        .get::<TextColor>(e)
        .map(|c| c.0)
        .unwrap_or(Color::WHITE);
    if let (Some(bg), true) = (
        world.get::<BackgroundColor>(e).map(|b| b.0),
        world.get::<UiStates>(e).is_some(),
    ) {
        world.entity_mut(e).insert(UiBase(bg));
    }
    if let (Some(b), true) = (
        world.get::<BorderColor>(e).cloned(),
        world.get::<UiStates>(e).is_some(),
    ) {
        world.entity_mut(e).insert(UiBaseBorder(b));
    }
    match kind {
        WidgetKind::Button | WidgetKind::Toggle | WidgetKind::TextInput => {
            world.entity_mut(e).insert(Interaction::default());
        }
        WidgetKind::Slider | WidgetKind::Scroll => {
            world
                .entity_mut(e)
                .insert((Interaction::default(), RelativeCursorPosition::default()));
        }
        _ => {}
    }
    // a Progress written without its value (a hand-written document) still has one to set
    if matches!(kind, WidgetKind::Progress) && world.get::<UiProgress>(e).is_none() {
        world.entity_mut(e).insert(UiProgress::default());
    }
    match kind {
        WidgetKind::Slider | WidgetKind::Progress => {
            part(
                world,
                e,
                PartKind::Fill,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    bottom: Val::Px(0.0),
                    width: Val::Percent(0.0),
                    ..default()
                },
                ink,
            );
        }
        WidgetKind::Toggle => {
            part(
                world,
                e,
                PartKind::Mark,
                Node {
                    position_type: PositionType::Absolute,
                    right: Val::Px(6.0),
                    top: Val::Px(6.0),
                    width: Val::Px(12.0),
                    height: Val::Px(12.0),
                    ..default()
                },
                ink,
            );
        }
        WidgetKind::TextInput => text_part(world, e, PartKind::Input, "", ink),
        WidgetKind::List => {
            let items = world
                .get::<UiList>(e)
                .map(|l| l.items.clone())
                .unwrap_or_default();
            for (i, t) in items.iter().enumerate() {
                text_part(world, e, PartKind::Row(i), t, ink);
            }
        }
        WidgetKind::Text => {
            let tpl = world.get::<Text>(e).and_then(|t| Template::parse(&t.0));
            if let Some(template) = tpl {
                world.entity_mut(e).insert(UiBinding {
                    template,
                    last: Vec::new(),
                });
            }
        }
        _ => {}
    }
    // the values the parts show are drawn by the first sync
    if let Some(mut s) = world.get_mut::<UiSlider>(e) {
        s.set_changed();
    }
    if let Some(mut s) = world.get_mut::<UiProgress>(e) {
        s.set_changed();
    }
    if let Some(mut s) = world.get_mut::<UiToggle>(e) {
        s.set_changed();
    }
    if let Some(mut s) = world.get_mut::<UiTextInput>(e) {
        s.set_changed();
    }
}

fn stamps(ui: &GoboUi, deps: &[String]) -> Vec<(String, Stamp)> {
    let mut seen: Vec<&String> = Vec::new();
    let mut out = Vec::new();
    for d in deps {
        if !seen.contains(&d) {
            seen.push(d);
            out.push((d.clone(), stamp(&ui.root, d)));
        }
    }
    out
}

fn load_doc(
    world: &mut World,
    ui: &mut GoboUi,
    holder: Entity,
    source: Source,
) -> Result<Doc, String> {
    let b = build(ui, &source)?;
    let ids = populate(world, holder, &b);
    if let Some(mut r) = world.get_mut::<UiRoot>(holder)
        && let Source::Path(p) = &source
    {
        r.path = p.clone();
    }
    Ok(Doc {
        root: holder,
        deps: stamps(ui, &b.deps),
        controller: b.controller,
        ids,
        wired: false,
        waited: 0,
        source,
    })
}

/// Spawn a document (from a file or a built tree): a holder, then its widgets. With a `parent` the
/// holder is a child of it (a slot); without, it is a full-screen root.
pub(crate) fn spawn_source(
    world: &mut World,
    ui: &mut GoboUi,
    source: Source,
    parent: Option<Entity>,
) -> Result<Entity, String> {
    let name = match &source {
        Source::Path(p) => p.clone(),
        Source::Built(_) => "ui".to_string(),
    };
    // read first: a document that does not read leaves nothing behind
    build(ui, &source)?;
    let holder = new_holder(world, &name, parent);
    match load_doc(world, ui, holder, source) {
        Ok(doc) => {
            ui.docs.push(doc);
            ui.spawns += 1;
            Ok(holder)
        }
        Err(e) => {
            world.entity_mut(holder).despawn();
            Err(e)
        }
    }
}

/// The controller behaviour of the document with this root.
pub(crate) fn controller_of(ui: &GoboUi, root: Entity) -> Option<String> {
    ui.docs
        .iter()
        .find(|d| d.root == root)
        .and_then(|d| d.controller.as_ref().map(|(t, _)| t.clone()))
}

/// Set the controller's `@node` fields to the widgets they name.
fn fill_nodes(world: &mut World, doc: &Doc, ty: &str) {
    let fields: Vec<(String, String)> = world
        .resource::<GoboRuntime>()
        .table()
        .and_then(|t| t.find(ty))
        .map(|t| {
            t.fields
                .iter()
                .filter_map(|f| f.attrs.node.clone().map(|id| (f.name.clone(), id)))
                .collect()
        })
        .unwrap_or_default();
    for (field, id) in fields {
        match doc.ids.get(&id) {
            Some(&e) => {
                if let Err(err) = world.set_behaviour_field(doc.root, ty, &field, entity_value(e)) {
                    warn!("ui: {ty}.{field}: {err}");
                }
            }
            None => warn!("ui: {ty}.{field}: the document has no widget `{id}`"),
        }
    }
}

/// The widgets of a document whose `on_click` or `on_change` names a method the controller does not have.
fn method_problems(world: &World, doc: &Doc, ty: &str) -> Vec<String> {
    let rt = world.resource::<GoboRuntime>();
    let mut out = Vec::new();
    for (id, &e) in &doc.ids {
        let Some(w) = world.get::<UiWidget>(e) else {
            continue;
        };
        for (event, method) in [("on_click", &w.on_click), ("on_change", &w.on_change)] {
            if !method.is_empty() && !rt.has_method(ty, method) {
                out.push(format!(
                    "widget `{id}`: {event} names `{method}`, which `{ty}` does not have (a `fn {method}(var self)`)"
                ));
            }
        }
    }
    out.sort();
    out
}

/// What is wrong between the documents that are up and their controllers (a method a widget names that
/// the behaviour does not have): the Studio and the checks show these.
pub fn check_methods(world: &World) -> Vec<String> {
    let ui = world.resource::<GoboUi>();
    let mut out = Vec::new();
    for d in &ui.docs {
        if let Some((ty, _)) = &d.controller {
            out.extend(method_problems(world, d, ty));
        }
    }
    out
}

fn wire(world: &mut World, ui: &mut GoboUi) {
    let generation = world.resource::<GoboRuntime>().generation();
    if generation != ui.seen_generation {
        ui.seen_generation = generation;
        for d in &mut ui.docs {
            d.wired = false;
        }
    }
    for i in 0..ui.docs.len() {
        let (root, ctl, wired) = {
            let d = &ui.docs[i];
            (d.root, d.controller.clone(), d.wired)
        };
        let Some((ty, ron)) = ctl else {
            ui.docs[i].wired = true;
            continue;
        };
        if wired {
            continue;
        }
        if world.behaviour_value(root, &ty).is_none()
            && let Err(e) = world.add_behaviour(root, &ty, Some(&ron))
        {
            let d = &mut ui.docs[i];
            d.waited += 1;
            if d.waited == 240 {
                error!("ui: controller {ty} not attached: {e}");
            }
            continue;
        }
        fill_nodes(world, &ui.docs[i], &ty);
        for problem in method_problems(world, &ui.docs[i], &ty) {
            warn!("ui: {problem}");
        }
        ui.docs[i].wired = true;
    }
}

fn reload(world: &mut World, ui: &mut GoboUi, i: usize) {
    let (root, source) = (ui.docs[i].root, ui.docs[i].source.clone());
    match load_doc(world, ui, root, source) {
        Ok(doc) => {
            ui.docs[i] = doc;
            ui.reloads += 1;
            if let Some(p) = ui.path_of(root) {
                info!("ui reloaded: {p}");
            }
        }
        Err(e) => {
            // keep the old one up, and do not retry until the file changes again
            warn!("ui not reloaded: {e}");
            let deps: Vec<String> = ui.docs[i].deps.iter().map(|(d, _)| d.clone()).collect();
            ui.docs[i].deps = stamps(ui, &deps);
        }
    }
}

fn watch(world: &mut World, ui: &mut GoboUi) {
    let stale: Vec<usize> = ui
        .docs
        .iter()
        .enumerate()
        .filter(|(_, d)| d.deps.iter().any(|(f, s)| stamp(&ui.root, f) != *s))
        .map(|(i, _)| i)
        .collect();
    for i in stale {
        // the part a fill put into a document that was just reloaded went away with the old widgets
        if world.get_entity(ui.docs[i].root).is_err() {
            continue;
        }
        reload(world, ui, i);
    }
}

/// The interface the documents under the asset root make: when it changed, the scripts are checked
/// against it again and the `.goboi` is written.
fn refresh_interface(world: &mut World, ui: &GoboUi) {
    let text = iface::interface_for(&ui.files, &ui.root);
    let changed = world
        .resource_mut::<GoboRuntime>()
        .set_interface_part("ui", &text);
    if !changed {
        return;
    }
    if let Some(p) = &ui.interface_path
        && let Err(e) = world.gobo_write_interface(p)
    {
        warn!("ui: the interface was not written: {e}");
    }
    world.resource_mut::<GoboRuntime>().requeue_sources();
}

/// After the scripts: controllers attach, `@node` fields fill, files that changed reload.
pub(crate) fn ui_stage(world: &mut World) {
    let now = world.resource::<Time<Real>>().elapsed_secs_f64();
    world.resource_scope(|world, mut ui: Mut<GoboUi>| {
        let ui = &mut *ui;
        ui.docs.retain(|d| world.get_entity(d.root).is_ok());
        if now >= ui.next_watch {
            ui.next_watch = now + 0.5;
            watch(world, ui);
            refresh_interface(world, ui);
        }
        wire(world, ui);
    });
}
