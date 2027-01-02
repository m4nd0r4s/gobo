//! The `ui` host module (G3+U1): UI documents, widgets, a controller behaviour and bindings, from scripts.
//!
//! ```gobo
//! use ui
//! use ui::{@node, Clicked}
//! use ecs::{@behaviour, @on, Entity}
//!
//! // ui/hud.ui.ron: the root lists the controller, `"hud::Hud": ()`; its widgets have ids
//! @behaviour
//! struct Hud {
//!     var score: int = 0                       // `{score}` in a Text of the document is bound to it
//!     var @node("play") play: Entity           // the widget `play`; an id that disappears is a compile error
//! }
//! impl Hud {
//!     @on(event) fn clicked(var self, e: Clicked) { if e.node == self.play { self.start() } }
//!     fn start(var self) { }                   // `on_click: "start"` in the document calls it too
//! }
//!
//! ui::spawn("ui/hud.ui.ron")                                          // from a file
//! ui::spawn_node(ui::column("gap: 8", [ui::text("Score: \{score}", ""), ui::button("Pause", "on_click: pause")]))
//! ```
//!
//! **One path for both.** A `.ui.ron` and a tree built with `ui::column(..)`, `ui::text(..)` are the same
//! thing to the spawner: a flat `prism_scene` [`Scene`] (prefabs and overrides resolved, the style classes
//! applied) spawned under one full-screen node with the Studio's own `spawn_scene`. `ui::spawn(path)` and
//! `ui::spawn_node(widget)` therefore make the same entities for the same tree.
//!
//! **The root is the controller's.** The root entity of the document (its first entity with no parent) is
//! not spawned as a child: its components go on the full-screen node, which is also where the controller
//! behaviour (`"hud::Hud": ()`) is attached. That node outlives a reload of the file, so a hot reload
//! replaces the widgets under it and fills the `@node` fields again, and the controller keeps its state.
//!
//! **Events** go two ways. A widget that names a controller method (`on_click: "start"`, `on_change:
//! "volume_changed"`) has it called, with `self` only (read the widget with `ui::value_of(node)`,
//! `ui::is_on(node)`, `ui::text_of(node)`). And every click and change is sent to the controller as the
//! events `ui::Clicked { node }` and `ui::Changed { node, value }`, which `@on(event)` handlers receive.
//!
//! **Bindings.** A `Text` with `{name}` or `{name:0.0}` in it is bound to the controller's field `name`:
//! the text is rewritten only when the field's value changed.
//!
//! **Styles.** `.style.ron` sheets (tokens and classes, see `prism_scene::ui`) apply to every widget by
//! its kind (`button`) and its `class`; edit one while the game runs and the documents that use it reload.
#![allow(deprecated)]
use bevy::prelude::*;
use bevy::ui::{Interaction, RelativeCursorPosition};
use bevy_gobo::{GoboRuntime, GoboWorld, HostCtx, ScriptSet};
use bevy_gobo_scene::Files;
use gobo::EntityId;
use gobo_core::schema::Value as GValue;
use prism_scene::resolve::{self, SceneLoader};
use prism_scene::sdm::Scene;
use prism_scene::spawn::{SceneEntityId, SpawnOptions};
use prism_scene::ui::{self as doc, Builder, StyleSheet, WidgetKind};
pub use prism_scene::ui_components::UiKind;
use prism_scene::ui_components::{UiRoot, UiWidget};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

mod api;
mod shaders;
pub use shaders::ShaderWork;
mod focus;
mod font;
mod iface;
mod readable;
mod spawn;
mod tween;
mod widgets;

pub use focus::{UiFocusMoved, UiFocused, UiHold, UiNav, UiRectOverride};
pub use iface::{interface_for, is_plain_name, nodes_enum};
pub use readable::{CardLine, CardRects, CardSpec, Diegetic, Readable, ReadableSet, TextRun};
pub use spawn::check_methods;
pub use tween::{Prop as TweenProp, UiCalm, UiTween};
pub use widgets::{PartKind, UiBinding, UiDisabled, UiFocus, UiPart, UiUsed};

type Stamp = Option<SystemTime>;

fn stamp(root: &Path, rel: &str) -> Stamp {
    std::fs::metadata(root.join(rel))
        .and_then(|m| m.modified())
        .ok()
}

/// Where a document came from.
#[derive(Clone)]
enum Source {
    Path(String),
    Built(Box<Scene>),
}

/// A spawned document.
struct Doc {
    root: Entity,
    source: Source,
    /// Every file the spawn read, with its stamp.
    deps: Vec<(String, Stamp)>,
    /// The controller: the behaviour's name and the RON of the root's entry for it.
    controller: Option<(String, String)>,
    /// Widget ids to entities (the root's id too).
    ids: HashMap<String, Entity>,
    /// The controller is attached and its `@node` fields filled.
    wired: bool,
    /// Frames the controller has waited for its behaviour to exist.
    waited: u32,
}

/// The documents, the files and what scripts asked for.
#[derive(Resource)]
pub struct GoboUi {
    files: Files,
    root: PathBuf,
    /// Style sheets every document gets, as paths under the asset root.
    sheets: Vec<String>,
    sheet_cache: HashMap<String, (Stamp, Result<Arc<StyleSheet>, String>)>,
    builder: Builder,
    /// What `ui::fill` last built in each slot: the same tree again is left alone, so its widgets keep their state (hover, a readable font) from frame to frame.
    fills: HashMap<Entity, (Scene, Entity)>,
    /// The behaviour that called `ui::fill` for the tree whose root is the key: it hears the clicks and changes of that tree as well as the document's controller.
    fill_owners: HashMap<Entity, Entity>,
    /// Widgets `ui::click` asked to click: done at the next `interact`.
    pending_clicks: Vec<Entity>,
    docs: Vec<Doc>,
    interface_path: Option<PathBuf>,
    next_watch: f64,
    /// The script generation the `@node` fields were last filled for.
    seen_generation: u64,
    /// Documents spawned so far.
    pub spawns: u64,
    /// Documents reloaded from a changed file so far.
    pub reloads: u64,
}

impl GoboUi {
    /// Remembers which behaviour built the tree at `root` (none when a system or a task did: the controller alone hears it then).
    pub(crate) fn set_fill_owner(&mut self, root: Entity, owner: Option<Entity>) {
        match owner {
            Some(o) => {
                self.fill_owners.insert(root, o);
            }
            None => {
                self.fill_owners.remove(&root);
            }
        }
    }

    fn new(root: PathBuf, sheets: Vec<String>) -> GoboUi {
        GoboUi {
            files: Files::new(&root),
            root,
            sheets,
            sheet_cache: HashMap::new(),
            builder: Builder::new(),
            fills: HashMap::new(),
            fill_owners: HashMap::new(),
            pending_clicks: Vec::new(),
            docs: Vec::new(),
            interface_path: None,
            next_watch: 0.0,
            seen_generation: 0,
            spawns: 0,
            reloads: 0,
        }
    }

    /// The asset root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The root entities of the documents that are up.
    pub fn roots(&self) -> Vec<Entity> {
        self.docs.iter().map(|d| d.root).collect()
    }

    /// The entity of the widget `id` in the document under `root`.
    pub fn node(&self, root: Entity, id: &str) -> Option<Entity> {
        self.docs
            .iter()
            .find(|d| d.root == root)
            .and_then(|d| d.ids.get(id).copied())
    }

    /// The path a document was spawned from (`None` for one built in a script).
    pub fn path_of(&self, root: Entity) -> Option<&str> {
        self.docs
            .iter()
            .find(|d| d.root == root)
            .and_then(|d| match &d.source {
                Source::Path(p) => Some(p.as_str()),
                Source::Built(_) => None,
            })
    }

    /// A style sheet, read again when its file changed.
    fn sheet(&mut self, path: &str) -> Result<Arc<StyleSheet>, String> {
        let now = stamp(&self.root, path);
        if let Some((at, r)) = self.sheet_cache.get(path)
            && *at == now
        {
            return r.clone();
        }
        let r = gobo_core::vfs::read_to_string(&self.root.join(path))
            .map_err(|e| format!("{path}: {e}"))
            .and_then(|t| StyleSheet::read(&t).map_err(|e| format!("{path}: {e}")))
            .map(Arc::new);
        self.sheet_cache.insert(path.to_string(), (now, r.clone()));
        r
    }

    /// The flat form of a document: prefabs, variants and instances resolved. Returns it with the files
    /// that were read (a change in any of them makes the document reload).
    fn flat_of(&self, path: &str) -> Result<(Scene, Vec<String>), String> {
        let scene = SceneLoader::load(&self.files, path)?;
        let r = resolve::resolve(&scene, &self.files);
        for p in &r.problems {
            warn!("{path}: {p:?}");
        }
        let mut deps = r.deps.clone();
        deps.push(path.to_string());
        let mut out = r.scene;
        if out.settings.is_none() {
            out.settings = scene.settings.clone();
        }
        Ok((out, deps))
    }
}

/// Adds the `ui` module: `GoboUiPlugin::new(assets_dir)`, after [`bevy_gobo::GoboPlugin`] and before the
/// scripts load.
pub struct GoboUiPlugin {
    root: PathBuf,
    sheets: Vec<String>,
    interface: Option<PathBuf>,
    readable_font: Option<String>,
}

impl GoboUiPlugin {
    /// `root` is the asset root: `"ui/hud.ui.ron"` is `root/ui/hud.ui.ron`.
    pub fn new(root: impl Into<PathBuf>) -> GoboUiPlugin {
        GoboUiPlugin {
            root: root.into(),
            sheets: Vec::new(),
            interface: None,
            readable_font: None,
        }
    }

    /// The clear font (a TTF under the asset root) that text shows in while Shift is held over it, or
    /// always when the player asked: see the `readable` module. Without it the swap does nothing.
    pub fn readable_font(mut self, path: impl Into<String>) -> GoboUiPlugin {
        self.readable_font = Some(path.into());
        self
    }

    /// A style sheet (a path under the asset root) every document gets, in the order given; a document
    /// adds its own with `settings: (styles: ["ui/menu.style.ron"])`.
    pub fn style(mut self, path: impl Into<String>) -> GoboUiPlugin {
        self.sheets.push(path.into());
        self
    }

    /// Where the `.goboi` of the game is written (the same path as `GoboScriptsPlugin::write_interface`):
    /// it is rewritten when a UI document's widget ids change, so the language server shows an id that
    /// disappeared.
    pub fn write_interface(mut self, path: impl Into<PathBuf>) -> GoboUiPlugin {
        self.interface = Some(path.into());
        self
    }
}

/// The UI types the spawner finds in the type registry (Bevy's UI plugin registers them too).
fn register_bevy_ui_types(app: &mut App) {
    app.register_type::<Node>()
        .register_type::<Text>()
        .register_type::<TextFont>()
        .register_type::<TextColor>()
        .register_type::<TextLayout>()
        .register_type::<ImageNode>()
        .register_type::<BackgroundColor>()
        .register_type::<BorderColor>()
        .register_type::<ZIndex>()
        .register_type::<GlobalZIndex>()
        .register_type::<Visibility>()
        .register_type::<Name>();
}

impl Plugin for GoboUiPlugin {
    fn build(&self, app: &mut App) {
        let ui = {
            let Some(mut rt) = app.world_mut().get_resource_mut::<GoboRuntime>() else {
                error!("ui: add `GoboPlugin` before `GoboUiPlugin`");
                return;
            };
            rt.add_module(api::UiApi::module());
            rt.add_interface(iface::TYPES);
            let mut ui = GoboUi::new(self.root.clone(), self.sheets.clone());
            ui.interface_path = self.interface.clone();
            rt.set_interface_part("ui", &iface::interface_for(&ui.files, &ui.root));
            ui
        };
        prism_scene::ui_components::register(app);
        register_bevy_ui_types(app);
        app.init_resource::<Time<Real>>();
        // the keyboard and the wheel are read as messages (a headless app has no input plugin)
        app.add_message::<bevy::input::keyboard::KeyboardInput>();
        app.add_message::<bevy::input::mouse::MouseWheel>();
        app.init_resource::<widgets::UiFocus>();
        app.add_message::<widgets::UiUsed>();
        app.add_message::<focus::UiFocusMoved>();
        app.init_resource::<focus::UiNav>();
        app.init_resource::<tween::UiCalm>();
        app.insert_resource(ui);
        app.add_plugins(shaders::plugin);
        app.add_plugins(readable::plugin);
        app.add_systems(Startup, font::of_the_game);
        if let Some(p) = &self.readable_font {
            app.insert_resource(readable::ReadableFontFile(self.root.join(p)));
        }
        // clicks and drags are read before the scripts run, so a method they call is in the same frame's stage
        app.add_systems(
            Update,
            (
                widgets::keyboard,
                widgets::scroll,
                widgets::interact,
                focus::navigate,
            )
                .chain()
                .before(ScriptSet::Update),
        );
        app.add_systems(
            Update,
            (
                spawn::ui_stage,
                widgets::bind,
                tween::run,
                widgets::paint_states,
                widgets::paint_text_states,
                widgets::paint_border_states,
                widgets::sync_parts,
            )
                .chain()
                .after(ScriptSet::Update),
        );
    }
}

/// The document root a widget is in (the entity with `UiRoot` above it, or itself).
pub fn root_of(world: &World, mut e: Entity) -> Option<Entity> {
    loop {
        if world.get::<UiRoot>(e).is_some() {
            return Some(e);
        }
        e = world.get::<ChildOf>(e)?.parent();
    }
}

/// The entity under `root` with this scene id (a widget id), by walking its hierarchy.
pub fn find_under(world: &World, root: Entity, id: &str) -> Option<Entity> {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if world.get::<SceneEntityId>(e).is_some_and(|i| i.0 == id) {
            return Some(e);
        }
        if let Some(kids) = world.get::<Children>(e) {
            stack.extend(kids.iter());
        }
    }
    None
}

fn opts() -> SpawnOptions {
    SpawnOptions {
        deactivate_cameras: false,
    }
}

fn entity_value(e: Entity) -> GValue {
    GValue::Int(e.to_bits() as i64)
}

fn to_entity(id: EntityId) -> Entity {
    Entity::from_bits(id.0)
}

/// A host-side convenience for tests and Rust code: spawn a document now, as `ui::spawn` does.
pub fn spawn_document(world: &mut World, path: &str) -> Result<Entity, String> {
    world.resource_scope(|world, mut ui: Mut<GoboUi>| {
        spawn::spawn_source(world, &mut ui, Source::Path(path.into()), None)
    })
}
