//! Host modules (L4f): the vocabulary a host adds to the language, declared as data.
//!
//! The language core knows types, generics, traits, coroutines (suspension), modules and the
//! attribute mechanism. Everything about entities, components, systems and time lives in **host
//! modules** that a script imports like any other module:
//!
//! ```gobo
//! use ecs::{spawn, query, res, insert_res, send, component, system, behaviour}
//! use time::wait
//!
//! @component struct Bullet { vy: float = 14.0 }
//! @system(Update)
//! fn move_bullets(dt: float) { for (b, var t) in query<Bullet, mut Transform>() { .. } }
//! ```
//!
//! A [`HostModule`] is the declaration of one such module: the functions a script may call by
//! bare name once they are imported (`fn`s, with their signature as text for hover and signature
//! help), and the attributes it defines (`@component`, `@system`, ..., each valid on one kind of
//! item, with the companion attributes that come with it). The registry ([`modules`]) is what the
//! import gate ([`crate::hostgate`]), the migration ([`crate::migrate`]) and the language server
//! (completion after `use ecs::` and after `@`, hover, auto-import) read; nothing in the
//! checker, the compiler or the VM mentions a name from it.
//!
//! What *implements* a module is its lowering pass: for `ecs` it is [`crate::ecs`], which turns an
//! annotated struct into a component type, a `@system` function into a system with an access set
//! computed from the queries and `res` calls of its body, and every `query<..>` / `spawn(..)` call
//! site into the host calls of its concrete type list, once, at load time, so a call costs what a
//! hand-written host function costs. See `docs/guide/host-modules.md`.

/// What an attribute may be written on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// `struct Name { .. }`
    Struct,
    /// `fn name(..)`
    Fn,
    /// A `fn` inside a `@behaviour` struct (a hook).
    Hook,
    /// A field of a struct, component or behaviour.
    Field,
    /// `enum Name { .. }`
    Enum,
}

/// A function a module exports (called by bare name after `use module::name`).
#[derive(Clone, Copy, Debug)]
pub struct HostFn {
    pub name: &'static str,
    /// `spawn(components..) -> Entity`, as shown by hover and signature help.
    pub signature: &'static str,
    pub doc: &'static str,
    /// Written with generic arguments (`query<..>()`, `res<R>()`): parsed as its own expression.
    pub generic: bool,
}

/// An attribute a module defines.
#[derive(Clone, Copy, Debug)]
pub struct HostAttr {
    pub name: &'static str,
    pub target: Target,
    /// `@behaviour(requires: A, B)`, as shown by hover and completion.
    pub usage: &'static str,
    pub doc: &'static str,
    /// Valid only next to this attribute of the same module (`@editor` needs `@on`).
    /// Importing the parent is enough: companions need no import of their own.
    pub companion_of: Option<&'static str>,
}

/// A method the host declares on one of its types (`Entity`): shown by hover, completion and
/// signature help; the checker and the lowering implement it.
#[derive(Clone, Copy, Debug)]
pub struct HostMethod {
    pub ty: &'static str,
    pub name: &'static str,
    pub signature: &'static str,
    pub doc: &'static str,
}

/// One host module.
#[derive(Clone, Copy, Debug)]
pub struct HostModule {
    pub name: &'static str,
    pub doc: &'static str,
    pub fns: &'static [HostFn],
    pub attrs: &'static [HostAttr],
    /// Methods the module declares on its types (`Entity`).
    pub methods: &'static [HostMethod],
    /// Types the module exports (importing them is allowed, never required: they are in scope).
    pub types: &'static [&'static str],
}

impl HostModule {
    /// Every name `use name::<item>` accepts.
    pub fn item_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.fns
            .iter()
            .map(|f| f.name)
            .chain(
                self.attrs
                    .iter()
                    .filter(|a| a.companion_of.is_none())
                    .map(|a| a.name),
            )
            .chain(self.types.iter().copied())
    }
    pub fn function(&self, name: &str) -> Option<&'static HostFn> {
        self.fns.iter().find(|f| f.name == name)
    }
    pub fn attribute(&self, name: &str) -> Option<&'static HostAttr> {
        self.attrs.iter().find(|a| a.name == name)
    }
}

const fn f(
    name: &'static str,
    signature: &'static str,
    doc: &'static str,
    generic: bool,
) -> HostFn {
    HostFn {
        name,
        signature,
        doc,
        generic,
    }
}

const fn a(
    name: &'static str,
    target: Target,
    usage: &'static str,
    doc: &'static str,
    companion_of: Option<&'static str>,
) -> HostAttr {
    HostAttr {
        name,
        target,
        usage,
        doc,
        companion_of,
    }
}

/// `use ecs::*`: entities, components, resources, messages, systems and behaviours.
pub const ECS: HostModule = HostModule {
    name: "ecs",
    doc: "The entity-component-system vocabulary of the host: declare components, resources, messages, systems and behaviours, and reach them with queries and commands.",
    fns: &[
        f(
            "query",
            "query<[mut] A, B, Entity, Option<C>>(with: .., without: .., changed: ..) -> rows",
            "Iterate the entities that have the listed components (`mut` writes back). Valid in a `@system` fn.",
            true,
        ),
        f(
            "despawn_all",
            "despawn_all<C>()",
            "Despawn every entity that has the component `C` (at the end of the stage). A `@system` fn command.",
            true,
        ),
        f(
            "removed",
            "removed<C>() -> [Entity]",
            "The entities that lost the component `C` this frame.",
            true,
        ),
        f(
            "res",
            "res<[mut] R>() -> R",
            "A copy of the resource `R`. `var g = res<mut R>()` writes the copy back after each change; `let g = res<R>()` is read-only.",
            true,
        ),
        f(
            "has_res",
            "has_res<R>() -> bool",
            "Is the resource `R` there? It is, from the start, until `remove_res<R>()` takes it away; `insert_res` puts it back.",
            true,
        ),
        f(
            "remove_res",
            "remove_res<R>()",
            "Take the resource `R` away at once. Reading it with `res<R>()` while it is gone traps; test with `has_res<R>()` first.",
            true,
        ),
        f(
            "insert_res",
            "insert_res(value: R)",
            "Replace the resource of the type of `value`.",
            false,
        ),
        f(
            "spawn",
            "spawn(components..) -> Entity",
            "Create an entity with the given components (and behaviours) after the stage.",
            false,
        ),
        f(
            "send",
            "send(message: M)",
            "Send a message (to behaviours' `message` hooks and to Rust).",
            false,
        ),
    ],
    types: &["Entity"],
    methods: &[
        HostMethod {
            ty: "Entity",
            name: "despawn",
            signature: "e.despawn()",
            doc: "Despawn the entity at the end of the stage.",
        },
        HostMethod {
            ty: "Entity",
            name: "is_alive",
            signature: "e.is_alive() -> bool",
            doc: "Does the entity still exist?",
        },
        HostMethod {
            ty: "Entity",
            name: "insert",
            signature: "e.insert(component)",
            doc: "Add a component (or attach a behaviour) to the entity after the stage.",
        },
        HostMethod {
            ty: "Entity",
            name: "remove",
            signature: "e.remove<C>()",
            doc: "Remove the component `C` from the entity after the stage.",
        },
        HostMethod {
            ty: "Entity",
            name: "trigger",
            signature: "e.trigger(event)",
            doc: "Trigger an event on the entity.",
        },
        HostMethod {
            ty: "Entity",
            name: "get",
            signature: "e.get<[mut] C>() -> C?",
            doc: "A copy of the component `C` of another entity. `get<mut C>` binds a copy that is written back after each change.",
        },
        HostMethod {
            ty: "Entity",
            name: "has",
            signature: "e.has<C>() -> bool",
            doc: "Does the entity have the component `C`?",
        },
    ],
    attrs: &[
        a(
            "component",
            Target::Struct,
            "@component struct Name { field: T = default }",
            "A component: plain data stored on entities and in scenes; its fields are exports.",
            None,
        ),
        a(
            "resource",
            Target::Struct,
            "@resource struct Name { field: T = default }",
            "A resource: one value per world (flat fields only: no strings, lists or maps).",
            None,
        ),
        a(
            "message",
            Target::Struct,
            "@message struct Name { .. }",
            "A message: `send` it, read it in `message` hooks or in Rust.",
            None,
        ),
        a(
            "event",
            Target::Struct,
            "@event struct Name { .. }",
            "An event: `trigger` it on an entity.",
            None,
        ),
        a(
            "system",
            Target::Fn,
            "@system(Update, after: [other], before: [another], run_if: condition) fn name(dt: float)",
            "A system: runs every frame in its schedule (positional: First, PreUpdate, Update, PostUpdate, FixedUpdate or Last; default Update); `after` and `before` list the systems it is ordered against (paths allowed: `bullets::move_bullets`); `run_if: f` runs the system only while the `fn f() -> bool` holds. Its access set is computed from its queries and `res` calls.",
            None,
        ),
        a(
            "behaviour",
            Target::Struct,
            "@behaviour(requires: [Health], after: [Mover]) struct Name { export x: T = v  var state: T = v }",
            "A behaviour: the struct is the state of one instance per entity (exports show in Details); its hooks are the `@on` methods of `impl Name`. The host attaches it to entities.",
            None,
        ),
        a(
            "on",
            Target::Hook,
            "@on(start | update | fixed_update | late_update | enable | disable | despawn | event | message | change | reload | edit | run) fn any_name(var self, ..)  |  @on(enter(GameState::Playing)) fn any_name()",
            "Marks a method of a behaviour's `impl` as the hook of that name. Parameters are injected by the host: `dt: float`, `e: Entity`, `var t: Transform` (a required component) or the message, event or component the hook is about.",
            None,
        ),
        a(
            "editor",
            Target::Hook,
            "@editor",
            "The hook also runs in the Studio's Edit World.",
            Some("on"),
        ),
    ],
};

/// `use time::wait`: suspending a coroutine for a while.
pub const TIME: HostModule = HostModule {
    name: "time",
    doc: "Waiting inside coroutines: the host decides what a frame and a second are.",
    fns: &[
        f(
            "wait",
            "wait(seconds: float)",
            "Suspend the coroutine for that many seconds of game time.",
            false,
        ),
        f(
            "wait_frames",
            "wait_frames(frames: int)",
            "Suspend the coroutine for that many frames.",
            false,
        ),
        f(
            "next_frame",
            "next_frame() -> float",
            "Suspend until the next frame; returns its delta time (`next_frame()` alone is the way to wait one frame; `wait_frames(n)` waits n).",
            false,
        ),
        f(
            "tween",
            "tween(var place, to, seconds, Ease::..)",
            "Move a value to a target over time (sugar for a loop with `yield_frame`).",
            false,
        ),
        f(
            "animate",
            "animate(seconds, Ease::.., |k| ..)",
            "For that many seconds call the closure once per frame with the eased progress `k` (0 to 1, exactly 1 at the end).",
            false,
        ),
        f(
            "tween_from",
            "tween_from(var place, from, to, seconds, Ease::..)",
            "As `tween`, starting from a given value.",
            false,
        ),
    ],
    attrs: &[],
    methods: &[],
    types: &["Timer"],
};

/// `use editor::{Curve, Gradient, Problem}`: the types of the editor's fields and validators.
pub const EDITOR: HostModule = HostModule {
    name: "editor",
    doc: "What the editor and the test runner add: value types (curves, gradients, problems) and the attributes that show a declaration in Details, validate it, put it in a menu or run it as a test.",
    fns: &[],
    attrs: &[
        a(
            "data",
            Target::Struct,
            "@data struct Name { export x: T = v }",
            "A value type edited in Details and saved with scenes (not an entity's component).",
            None,
        ),
        a(
            "validate",
            Target::Fn,
            "@validate(Weapon) fn check(self) -> [Problem]",
            "A validator of a `@data` type: Details shows the problems it reports.",
            None,
        ),
        a(
            "test",
            Target::Fn,
            "@test fn name() { .. }  |  @test(\"a name\") fn name() { .. }",
            "A test: `gobo test` runs it in a fresh VM (a `coro` runs in simulated time).",
            None,
        ),
        a(
            "tool",
            Target::Struct,
            "@tool @behaviour struct Name { .. }",
            "A behaviour that also runs in the editor's own VM.",
            None,
        ),
        a(
            "menu",
            Target::Fn,
            "@menu(\"Edit/Drop to ground\") fn name()",
            "A command for the editor's menu and palette.",
            None,
        ),
        a(
            "shortcut",
            Target::Fn,
            "@shortcut(\"cmd+shift+g\") fn name()",
            "A keyboard shortcut for a command.",
            None,
        ),
        a(
            "reload",
            Target::Fn,
            "@reload(restart | finish | abort)",
            "What a hot reload does with a live task of this coroutine.",
            None,
        ),
        a(
            "range",
            Target::Field,
            "@range(lo, hi) export x: float",
            "The slider range of an export in Details.",
            None,
        ),
        a(
            "unit",
            Target::Field,
            "@unit(\"m\") export x: float",
            "The unit Details shows next to an export.",
            None,
        ),
        a(
            "group",
            Target::Field,
            "@group(\"Senses\") export x: float",
            "The Details group an export is shown in.",
            None,
        ),
        a(
            "visible_if",
            Target::Field,
            "@visible_if(other_field) export x: float",
            "Show this export only while another field is true.",
            None,
        ),
        a(
            "was",
            Target::Field,
            "@was(\"old_name\") export x: float",
            "The previous name of a renamed export: scenes saved with it still load.",
            None,
        ),
    ],
    methods: &[],
    types: &["Curve", "CurveKey", "Gradient", "GradientStop", "Problem"],
};

/// `use state::@state`: game states declared in Gobo and run by the host (see [`crate::state`]).
pub const STATE: HostModule = HostModule {
    name: "state",
    doc: "Game states: declare an enum with `@state`, switch with `state::set(..)`, react with `@on(enter(..))` and `@on(exit(..))`, and run systems and behaviours only while a state is active.",
    fns: &[
        f(
            "set",
            "state::set(GameState::Playing)",
            "Ask for the next state. Like Bevy's `NextState`, it takes effect at the start of the next frame (`state::current()` still says the old state until then).",
            false,
        ),
        f(
            "current",
            "state::current() -> GameState",
            "The state the game is in (with several `@state` enums write `GameState::current()`).",
            false,
        ),
        f(
            "is",
            "state::is(GameState::Level(_)) -> bool",
            "Is the game in a state that matches the pattern (`GameState::Menu`, `GameState::Level(_)`, `GameState::Level(2)`, `A or B`)? The condition of `@system(Update, run_if: state::is(..))` and of `@in_state(..)`.",
            false,
        ),
    ],
    attrs: &[
        a(
            "state",
            Target::Enum,
            "@state enum GameState { Menu, Playing, Paused }",
            "A game state: the first variant is the initial one. The host keeps it as a Bevy `States` value (Rust systems can read `State<..>`); a hot reload keeps the current state.",
            None,
        ),
        a(
            "substate",
            Target::Enum,
            "@substate(GameState::Level(_)) enum Play { Running, Paused }",
            "A state that exists only while its parent matches the pattern (a Bevy `SubStates`): it starts at its first variant each time the parent is entered, `state::set(Play::Paused)` moves it, and it is gone when the parent leaves.",
            None,
        ),
        a(
            "computed",
            Target::Enum,
            "@computed(from: GameState::Level(_) or Play::Paused) enum InGame { Yes }",
            "A state derived from others (a Bevy `ComputedStates`), never set. `from:` is `or` of `and` of patterns of root states and substates and names the condition of the first variant; with several variants, give each a `@when(cond)` (the first that holds is the state, none means it does not exist).",
            None,
        ),
        a(
            "when",
            Target::Field,
            "@when(GameState::Menu or GameState::Victory) Idle",
            "The condition under which a variant of a `@computed` enum is the state.",
            None,
        ),
        a(
            "in_state",
            Target::Fn,
            "@in_state(GameState::Playing) fn name(..)  |  @in_state(GameState::Playing) @behaviour struct Name",
            "Run the system, the hook or the behaviour's per-frame hooks (`update`, `fixed_update`, `late_update`) only while the game is in that state.",
            None,
        ),
    ],
    methods: &[],
    types: &[],
};

/// `use ui`: UI documents and widgets, and `@node` for a controller's widget ids (see `bevy_gobo_ui`).
pub const UI: HostModule = HostModule {
    name: "ui",
    doc: "UI documents and widgets: `ui::spawn(\"ui/hud.ui.ron\")`, a tree built in code with `ui::column(..)`, and the controller behaviour on a document's root with `@node(\"id\")` fields for its widgets.",
    fns: &[
        f(
            "spawn",
            "ui::spawn(path: string) -> Entity",
            "Spawn a `.ui.ron` as screen-space UI on the game camera; the entity is the document's root, where its controller behaviour lives.",
            false,
        ),
        f(
            "spawn_node",
            "ui::spawn_node(w: Widget) -> Entity",
            "Spawn a tree built with `ui::column(..)` and friends. The same entities a `.ui.ron` of that tree makes.",
            false,
        ),
        f(
            "spawn_under",
            "ui::spawn_under(slot: Entity, path: string) -> Entity",
            "Spawn a `.ui.ron` inside a widget (a slot) of another UI, as a child of it.",
            false,
        ),
        f(
            "fill",
            "ui::fill(slot: Entity, w: Widget) -> Entity",
            "Build a widget tree inside a slot of an authored UI; what the slot held before is removed.",
            false,
        ),
        f(
            "despawn",
            "ui::despawn(root: Entity)",
            "Take a UI document away, with its controller.",
            false,
        ),
        f(
            "find",
            "ui::find(id: string) -> Entity",
            "The widget with this id in any document (a dead entity, `e.is_alive()` false, when there is none).",
            false,
        ),
        f(
            "find_in",
            "ui::find_in(root: Entity, id: string) -> Entity",
            "The widget with this id in the document under `root`.",
            false,
        ),
        f(
            "root_of",
            "ui::root_of(node: Entity) -> Entity",
            "The document a widget is in.",
            false,
        ),
        f(
            "set_text",
            "ui::set_text(node: Entity, text: string)",
            "The text of a Text widget (or the label of a Button).",
            false,
        ),
        f(
            "text_of",
            "ui::text_of(node: Entity) -> string",
            "The text of a Text or TextInput widget.",
            false,
        ),
        f(
            "set_visible",
            "ui::set_visible(node: Entity, visible: bool)",
            "Show or hide a widget and what is in it (a hidden widget takes no room).",
            false,
        ),
        f(
            "set_enabled",
            "ui::set_enabled(node: Entity, enabled: bool)",
            "A disabled button does not react and shows its `disabled` style.",
            false,
        ),
        f(
            "set_value",
            "ui::set_value(node: Entity, v: float)",
            "The value of a Slider or Progress.",
            false,
        ),
        f(
            "value_of",
            "ui::value_of(node: Entity) -> float",
            "The value of a Slider or Progress.",
            false,
        ),
        f(
            "set_on",
            "ui::set_on(node: Entity, on: bool)",
            "A Toggle's state.",
            false,
        ),
        f(
            "is_on",
            "ui::is_on(node: Entity) -> bool",
            "A Toggle's state.",
            false,
        ),
        f(
            "set_items",
            "ui::set_items(node: Entity, items: [string])",
            "The rows of a List.",
            false,
        ),
        f(
            "panel",
            "ui::panel(props: string, kids: [Widget]) -> Widget",
            "A box. `props` is `\"gap: 8; padding: 12; class: card\"`.",
            false,
        ),
        f(
            "column",
            "ui::column(props: string, kids: [Widget]) -> Widget",
            "A box that stacks its children top to bottom.",
            false,
        ),
        f(
            "row",
            "ui::row(props: string, kids: [Widget]) -> Widget",
            "A box that lines its children up left to right.",
            false,
        ),
        f(
            "stack",
            "ui::stack(props: string, kids: [Widget]) -> Widget",
            "A box whose children are laid over each other.",
            false,
        ),
        f(
            "grid",
            "ui::grid(props: string, kids: [Widget]) -> Widget",
            "A box that lays its children out in `columns: n`.",
            false,
        ),
        f(
            "scroll",
            "ui::scroll(props: string, kids: [Widget]) -> Widget",
            "A box that scrolls its children with the wheel.",
            false,
        ),
        f(
            "text",
            "ui::text(content: string, props: string) -> Widget",
            "Text; `{name}` in it is bound to the controller's field `name`.",
            false,
        ),
        f(
            "image",
            "ui::image(path: string, props: string) -> Widget",
            "A picture.",
            false,
        ),
        f(
            "button",
            "ui::button(label: string, props: string) -> Widget",
            "A button; `on_click: method` names a controller method.",
            false,
        ),
        f(
            "slider",
            "ui::slider(props: string) -> Widget",
            "A slider: `min`, `max`, `value`, `step`, `on_change`.",
            false,
        ),
        f(
            "toggle",
            "ui::toggle(label: string, props: string) -> Widget",
            "An on/off switch: `on: true`, `on_change`.",
            false,
        ),
        f(
            "progress",
            "ui::progress(props: string) -> Widget",
            "A bar that shows `value` (0 to 1).",
            false,
        ),
        f(
            "list",
            "ui::list(items: [string], props: string) -> Widget",
            "Rows of text.",
            false,
        ),
        f(
            "text_input",
            "ui::text_input(props: string) -> Widget",
            "A line of editable text: `placeholder`, `on_change`.",
            false,
        ),
    ],
    attrs: &[HostAttr {
        name: "node",
        target: Target::Field,
        usage: "@node(\"play\") var play: Entity",
        doc: "The widget of the controller's document with this id: filled in when the document is spawned and again after a reload. An id the document does not have is an error, in the editor too.",
        companion_of: None,
    }],
    methods: &[],
    types: &["Widget", "Clicked", "Changed"],
};

static MODULES: [&HostModule; 5] = [&ECS, &TIME, &EDITOR, &STATE, &UI];

/// The modules a host added with [`register`] (`bevy_gobo` registers the ones it provides).
static EXTRA: std::sync::RwLock<Vec<&'static HostModule>> = std::sync::RwLock::new(Vec::new());

/// Add a host module to the registry: its functions, attributes and types are then known to the
/// import gate, `gobo migrate` and the language server (completion, hover, auto-import), like those
/// of `ecs`. Registering a name twice (or a name the language ships with) does nothing.
///
/// ```
/// use gobo_core::hostmod::{self, HostAttr, HostFn, HostModule, Target};
/// static GAME: HostModule = HostModule {
///     name: "game",
///     doc: "What my game adds.",
///     fns: &[HostFn {
///         name: "despawn_all",
///         signature: "despawn_all<C>()",
///         doc: "Despawn every entity with the component C.",
///         generic: true,
///     }],
///     attrs: &[HostAttr {
///         name: "boss",
///         target: Target::Struct,
///         usage: "@boss struct Name { .. }",
///         doc: "A boss behaviour.",
///         companion_of: None,
///     }],
///     methods: &[],
///     types: &[],
/// };
/// hostmod::register(&GAME);
/// assert!(hostmod::module("game").is_some());
/// ```
pub fn register(m: &'static HostModule) {
    if MODULES.iter().any(|x| x.name == m.name) {
        return;
    }
    if let Ok(mut g) = EXTRA.write()
        && !g.iter().any(|x| x.name == m.name)
    {
        g.push(m);
    }
}

/// The host modules: the ones the language ships with, then the ones a host registered.
pub fn modules() -> Vec<&'static HostModule> {
    let mut v: Vec<&'static HostModule> = MODULES.to_vec();
    if let Ok(g) = EXTRA.read() {
        v.extend(g.iter().copied());
    }
    v
}

/// The module called `name`.
pub fn module(name: &str) -> Option<&'static HostModule> {
    modules().into_iter().find(|m| m.name == name)
}

/// The host modules that export a function called `name`.
pub fn modules_with_fn(name: &str) -> impl Iterator<Item = &'static HostModule> + '_ {
    modules()
        .into_iter()
        .filter(move |m| m.function(name).is_some())
}

/// The module that defines the attribute `name` (companions included).
pub fn module_with_attr(name: &str) -> Option<(&'static HostModule, &'static HostAttr)> {
    modules()
        .into_iter()
        .find_map(|m| m.attribute(name).map(|at| (m, at)))
}
