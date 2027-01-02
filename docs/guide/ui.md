# UI: documents, widgets, controllers (G3+U1)

The `ui` host module and the crate that provides it, **`bevy_gobo_ui`** (it links the Studio's `prism_scene`, like `bevy_gobo_scene`).
A game's UI is **documents** (`.ui.ron`, the same file format as a scene, edited by the Studio) with a **controller**: a Gobo
behaviour on the document's root. Every function has a `///` doc in the generated `.goboi`, so hover and completion show it.

```gobo
use ui
use ui::{@node, Clicked}
use ecs::{res, Entity, @behaviour, @on}
use game::Game

@behaviour
struct Hud {
    var score: int = 0                       // `SCORE {score:000000}` in the document is bound to it
    var @node("pause") pause_button: Entity  // the widget `pause`: an id the document lacks is an error
}

impl Hud {
    @on(update) fn update(var self, dt: float) { self.score = res<Game>().score }
    fn pause(var self) { state::set(Round::Paused) }                          // `on_click: "pause"` in the file
    @on(event) fn clicked(var self, e: Clicked) { if e.node == self.pause_button { log::info("pause") } }
}

fn start() { let hud = ui::spawn("ui/hud.ui.ron") }
```

```
// assets/ui/hud.ui.ron
( version: 1, role: Level, name: "HUD", entities: [
    ( id: "hud", name: "HUD", components: { "hud::Hud": () } ),                    // the root: the controller is here
    ( id: "score", name: "Score", parent: "hud", components: {
        "UiWidget": ( kind: Text, class: "hud-score" ),
        "Text": ( "SCORE {score:000000}" ),
    } ),
    ( id: "pause", name: "Pause", parent: "hud", components: {
        "UiWidget": ( kind: Button, on_click: "pause" ),
    } ),
] )
```

## Documents

A `.ui.ron` is a scene (`prism_scene`) that holds only Bevy UI nodes and the widget components: `Node`, `Text`, `TextFont`, `TextColor`,
`BackgroundColor`, `ImageNode`, ... and `UiWidget`, `UiSlider`, `UiToggle`, `UiProgress`, `UiTextInput`, `UiList`, `UiStates`.
Prefabs, variants and `of:` instances work as in any scene, so **a UI prefab is a widget**. `prism_scene::ui::problems` lists components
that do not belong (a mesh, a light).

* **Spawning.** `ui::spawn(path)` spawns the document on screen, on the game camera, and returns its root entity. The **root** (the first
  entity without a `parent:`) is not a child: its components go on one full-screen node (`position: absolute; width: 100%; height: 100%`
  under the root's own `Node` values), and that node is where the controller lives. There is no `lift_ui_roots` to write: the widgets are
  children of a UI root, which is what Bevy lays out.
* **The same entities from code.** `ui::spawn_node(ui::column("gap: 8", [ui::text("Score: \{score}", ""), ui::button("Pause", "on_click: pause")]))`
  builds a tree in memory, turns it into the scene the same tree would be in a file and spawns that: **the same function spawns both**, so
  `ui::spawn(path)` and `ui::spawn_node(widget)` give identical entities for the same tree (a test compares the two).
* **Slots.** A part of an authored UI that a script fills: `ui::fill(slot, widget)` builds a tree inside the widget `slot` (what it
  held is removed), `ui::spawn_under(slot, path)` brings in a document as a child of it. Find the slot with a `@node` field or `ui::find(id)`.
  **Who hears the clicks:** the document's controller hears `ui::Clicked` and `ui::Changed` of every widget in the document, the ones a script filled too, and so does the
  **behaviour that called `ui::fill`**, wherever it lives (a panel on the player that fills a slot of the city screen needs no relay in the screen's controller). A `fill`
  from a system or a `coro` has no owner: only the controller hears it.
* **Finding and leaving.** `ui::find(id)` and `ui::find_in(root, id)` give the widget with that id; when there is none they give an entity for
  which `e.is_alive()` is false (the language's host signatures have no `Option`). `ui::despawn(root)` takes a document away with its controller.
* **A loading screen.** `ui::is_drawn()` turns true once the UI is on screen: open a window that starts hidden with `app::show_window()`
  and begin the heavy loading then. `ui::compiling()` is how many shaders are still being compiled: keep the screen until it is 0.
* **Hot reload.** Save the `.ui.ron` (or a prefab or style sheet it uses) while the game runs: the widgets under the root are replaced and the
  controller **keeps its state** (it never left the root). Reload the controller's script: the state is kept as for any behaviour, and the
  `@node` fields are filled again.

### The builder

`ui::panel column row stack grid scroll (props, kids)`, `ui::text(content, props)`, `ui::image(path, props)`, `ui::button(label, props)`,
`ui::slider(props)`, `ui::toggle(label, props)`, `ui::progress(props)`, `ui::list(items, props)`, `ui::text_input(props)`. Gobo has no
trailing-block syntax, so the style props of the brief's `column(gap: 8) { .. }` are the first argument: a string of `key: value` pairs
separated by `;`. The keys are the style props below plus `id`, `class`, `on_click`, `on_change`, `name` and, per kind, `value`, `min`, `max`,
`step`, `on`, `placeholder`. A widget with no `id` is called `w1`, `w2`, .. in the order of the tree.

### Style props

`width height min_width .. padding margin border gap direction wrap grow shrink align justify align_self position left right top bottom display
columns overflow radius background color border_color font_size font text_align z hover pressed disabled`. A number is pixels, `"50%"`,
`"auto"`, `"10vw"` are sizes, colours are `"#rrggbb[aa]"`, `"white"` or `"$token"`. `hover`, `pressed` and `disabled` take
`(background: .., color: .., border_color: ..)` and are drawn while the widget is in that state.

`font` is a path, or a **fallback chain** `font: ["fonts/m6x11.ttf", "fonts/NotoSans.ttf"]` (Bevy's `FontSource::List`): a
glyph the first font lacks (`Ã`, `ç`, `é`, `·` in a pixel font) is drawn from the next font that has it, instead of a box.
(The readable font, Shift over a panel, replaces the whole chain while it is shown.)

Text that names no font is drawn in Bevy's own, which has **only the letters of English**: `ç`, `ã` and `é` are boxes. A token called
`font` in the game's style sheet takes its place everywhere, also in what a package or Rust code writes:
`tokens: { "font": "fonts/FiraSans-Regular.ttf" }` (of a chain, the last one).

## Controllers and typed ids

* **The controller** is the behaviour whose stable name (`hud::Hud`) is an entry of the root, like any behaviour of a scene.
* **`@node("id")`** is an attribute of a `var` field of type `Entity` (`use ui::@node`; the modifier comes first: `var @node("play") play: Entity`).
  `bevy_gobo_ui` scans the documents under the asset root, writes one `@module("ui") enum <controller>__nodes { id, .. }` per document with a
  controller into the `.goboi` (like `write_interface` does for components; the plugin writes it when the ids change) and the checker looks the id
  up: **an id the document does not have is `E0273`** with a did-you-mean (the language server shows it in the editor, a hot reload rejects the
  script), **a controller with no document is `E0272`**. A dotted id (`hp.label`) is `hp__label` in the enum. An id that starts with `_` is decoration (`_flame_3`): it is not in the enum (an enum has at most 255 variants; `ui::find("_flame_3")` still finds it). Deviation from the brief's example
  `var play: Button`: the field is an `Entity`, typed refs per widget kind are a follow-up.
* **Events, two forms.** (1) The widget **names a method**: `on_click: "pause"`, `on_change: "volume_changed"` call `fn pause(var self)` of the
  controller (only `self`; read the widget with `ui::value_of(node)`, `ui::is_on(node)`, `ui::text_of(node)`). A name the controller does not
  have is a warning when the document is wired and in `bevy_gobo_ui::check_methods`. (2) **Every click and change is an event** sent to the
  controller: `@on(event) fn clicked(var self, e: Clicked)` with `Clicked { node: Entity }` and `Changed { node: Entity, value: float }`
  (`use ui::{Clicked, Changed}`). This is the closest fit to the language's `@on` syntax without new syntax (`@on(click(play))` is a possible lowering, a follow-up).
  A click is a press and a release over the button; a toggle clicks and changes; a slider changes while it is dragged.
* **Bindings.** A `Text` that has `{name}` or `{name:0.0}` is bound to the controller's field `name` (`{player.hp}` follows struct fields; format specs are the
  language's). Each frame the controller is read once per document and a text is rewritten **only when a value it shows changed**: a frame with no
  change writes no text (a test counts the writes). Write a literal brace as `\{` in code (`ui::text("Score: \{score}", "")`).

## Widgets

| Kind | Components | What happens |
|---|---|---|
| `Panel`, `Scroll` | `Node` | `Scroll` moves its content with the wheel (`overflow: scroll`) |
| `Text` | `Text` | bound when it has `{name}` |
| `Button` | `Node`, a child `Text` | click = press and release over it; hover and pressed colours from `UiStates` |
| `Image` | `ImageNode` | |
| `Slider` | `UiSlider { min, max, value, step }` | drag along the track; fill child |
| `Toggle` | `UiToggle { on }` | a click flips it; a mark child shows `on` |
| `Progress` | `UiProgress { value }` | a fill child of `value` of the width |
| `List` | `UiList { items }` | one text child per item; `ui::set_items` |
| `TextInput` | `UiTextInput { text, placeholder }` | click to focus, type, Backspace, Enter or Escape to leave |

Functions: `ui::set_text text_of set_visible set_enabled set_value value_of set_on is_on set_items`. A disabled widget ignores the pointer and shows
its `disabled` style.

## Style sheets

A `.style.ron` has **tokens** and **classes**:

```
( tokens: { "accent": "#ff8800", "pad": 8.0 },
  classes: {
      "card": ( background: "$accent", padding: "$pad" ),
      "primary": ( extends: ["card"], hover: ( background: "#ffaa33" ) ),
  } )
```

A widget gets the class of its kind (`button`, `text`, ..) first, then the names in its `class:` (space separated), then its own values, which win.
`GoboUiPlugin::new(assets).style("ui/theme.style.ron")` gives every document a sheet; a document adds its own with
`settings: ( styles: ["ui/menu.style.ron"] )`. Styles are applied to the flat scene before it is spawned, so changing a class (or a token) in the file **restyles
every widget that uses it, while the game runs**: the documents that read the sheet are reloaded.

## Setup

```rust
app.add_plugins((
    GoboPlugin,
    GoboUiPlugin::new("assets")
        .style("ui/theme.style.ron")
        .write_interface("scripts/host.goboi"),   // the same path as GoboScriptsPlugin::write_interface
    GoboScriptsPlugin::new("scripts").watch().write_interface("scripts/host.goboi"),
));
```

`GoboUiPlugin` goes before `GoboScriptsPlugin` (the ids are in the interface the scripts compile against). `bevy_gobo_ui::GoboUi` is the
resource (`roots()`, `node(root, id)`, `path_of(root)`, counters `spawns` and `reloads`); `spawn_document(world, path)` spawns from Rust.

## Readable text

Pixel fonts are hard to read in a dense panel. The UI layer has one standard for it, so a game does not work around it screen by screen.

- Every UI text may be shown in a clear font: **hold Shift over it** (or the key of an input action named `readable`, when the game's input map has one, so a player can rebind it; the whole panel it sits on changes while the pointer is on it; a keyboard
  focus counts as hover), or turn on `ui::set_readable_always(true)` (`ui::readable_always()` and `ui::readable_now()` read it) for a settings toggle.
- The game gives the font: `GoboUiPlugin::new(..).readable_font("fonts/Clear.ttf")`. Without it nothing changes. The letters are snapped to the font's pixel grid
  (`Readable.grid`, 25 px for VT323) with smoothing off, so a pixel font stays crisp; the originals come back when the pointer leaves.
- A text that sits on the bare world gets a dark plate while it is readable, so it reads on any ground.
- **Opt out for the world's own writing** (a letter, a sign, a page, a seal): `UiWidget { diegetic: true }` (`diegetic: true` in a `.ui.ron` or in a style
  class; children inherit it) or the `Diegetic` marker component. `readable_on_shift: false` opts out of the swap only. Both default to
  the swap on, `diegetic` off. Writing that is not a `Text` node (a sheet or a texture, a 3D label) is never touched.
- For text drawn into a low-resolution image or sheet, which cannot change its font in place, a game draws the same words as UI above it:
  `Readable::runs(key, z, [TextRun])` (text at a point) and `Readable::card(key, CardSpec)` (a paper card with rows; `card_rects` gives the
  boxes back for hit-testing). Ask `wants()`/`reading_over(rect)` to know when.
- `ui::fill` leaves a slot alone when the tree is the same as last time, so a panel a script rebuilds every frame keeps its widgets (and the swap).
- A scroll box (`ui::scroll`) keeps its place with `ui::scroll_of(box)` and `ui::set_scroll(box, y)`: a panel that is filled again reads the place first and puts it back after, for a few frames (the new tree has no height until the frame after, and the layout would cut the place to the top).
- `ui::click(node)` clicks a button (flips a toggle) at the next frame as the mouse would, for hands-free tests: the method it names and `ui::Clicked` follow.

## Focus: keyboard and gamepad

A menu answers to the arrows, WASD, a D-pad or an analog stick, and to confirm, as well as to the mouse. The game declares the actions in a `menu` context of its input map
(`menu_up`, `menu_down`, `menu_left`, `menu_right`, `menu_confirm`, `menu_hold`, and `menu_stick`, a Vec2 that counts past half way) and switches the context on with the screen. Back is the game's to read.

- `ui::focus_scope(root)` says which document is up for the keys (`ui::clear_focus_scope()` ends it); `ui::focus(node)` puts the focus on a widget as soon as it is drawn;
  `ui::focused()` and `ui::is_focused(node)` read it. The widget with the focus is styled like one under the pointer (the style's `hover`; its texts follow), and the pointer takes the focus when it
  moves onto another widget, so only one is lit.
- Up, down, left and right move to the nearest widget that way on the screen. A slider takes left and right as a step, a toggle as off and on, and a button with an `on_change` method as a step of
  it (`ui::nav_step()` is -1 or 1 inside: a `< value >` row). Held, they repeat. Confirm clicks the button or flips the toggle.
- `ui::set_hold(node, seconds)` makes a widget confirm only after the `menu_hold` action is held that long (a melt, a reset); `ui::hold_progress()` says how far it is.
- Each step of the focus sends the message `UiFocusMoved`, for the sound of a step (a game plays its own).

## Glide and calm

`ui::glide(node, "left" | "top" | "width" | "height" | "opacity", from, to, seconds, steps)` moves a number over time (`steps` of 0 is smooth, a whole number is that many jumps: a pixel game's way of
moving); `ui::glide_color(node, "background" | "color" | "border_color", from, to, seconds, steps)` does the same for a colour; `ui::gliding(node)` says if it is still moving. A new glide of the same
property replaces the running one. `ui::set_calm(true)` ("Calm menus" in a settings screen) makes every glide jump to its end at once.

## What is not there yet

Typed `Button`/`Slider` node refs, a visual editor (U2), validating `on_click` names and the ids of `.ui.ron` files in the language server (the runtime
warns), `@on(click(id))` sugar, bindings of non-text props, a grid/list polish, and `Interaction` (Bevy 0.20 deprecated it for picking): the widgets will move to `Hovered` and `Pressed`.
