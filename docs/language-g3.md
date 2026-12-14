# G3 + U1: UI documents, the `ui` module, controllers and styles

*Goal of the G-series: Volley at full scope, written in 100% Gobo plus Prism Studio, with Rust holding only types.* G3 is the UI
half. Reference: [guide/ui.md](guide/ui.md). Studio side: `prism-studio/docs/ui-and-gobo-modules.md`.

## What was built

| Piece | Where |
|---|---|
| `.ui.ron` and `.style.ron` formats, widget kinds, the builder, style sheets, text templates | `prism-studio/crates/prism_scene/src/ui.rs` (pure Rust, no Bevy) |
| The widget components (`UiWidget`, `UiSlider`, ..) | `prism_scene::ui_components` (reflected; the Studio registers them too) |
| `bevy_gobo_ui`: plugin, `ui` module, spawn, controllers, events, bindings, hot reload | `gobo/bevy/bevy_gobo_ui` |
| `@node("id")` and the `ui` host-module table | `gobo-core` (`hostmod::UI`, `FieldAttrs::node`, `check_node`, E0272/E0273) |
| `GoboRuntime::call_method`, `has_method`, `set_interface_part`, `requeue_sources`, `generation` | `bevy_gobo` |

## Decisions

* **One path for files and code.** A document and a built tree both become a flat `prism_scene::Scene`, get their style classes applied and
  are spawned by the Studio's own `spawn_scene` under one holder node. The holder is the document's root: the root entity's components are
  merged into it (over the full-screen defaults) and the controller lives on it, so a reload replaces the widgets but not the controller.
  `lift_ui_roots` is gone from Volley.
* **No parser change for the builder.** Gobo has no trailing-block syntax, so `column(gap: 8) { .. }` is
  `ui::column("gap: 8", [..])`: style props are a string, children a list of `Widget` values (a `Widget` is a handle into an in-memory
  `Builder`). Values of `Widget` are host data (`@module("ui") struct Widget { h: int }`).
* **Typed ids as an interface part.** `bevy_gobo_ui` writes `@module("ui") enum hud__Hud__nodes { .. }` for each document with a controller
  (`GoboRuntime::set_interface_part`, merged into the `.goboi`); `@node("id")` on a `var .. : Entity` field is checked against that enum
  by the checker (so the language server and hot reload both see it). The field type is `Entity`, not `Button` (typed refs: follow-up).
* **Events.** `on_click`/`on_change` name a method (`fn m(var self)`, called by `call_method` in one VM entry) and every click/change is also
  an event `Clicked { node }` / `Changed { node, value }` that `@on(event)` handlers receive. A sugar `@on(click(play))` is possible in
  `gobo-syntax`'s lowering; not done.
* **Bindings by change detection.** A `Text` with `{name}` is rewritten only when a value it shows differs from the last render; one
  `behaviour_value` per controller per frame. A test counts `Changed<Text>`.
* **`ui` is a built-in host module of `gobo-core`** (like `state`), so the import gate, completion, hover, `gobo migrate` and the language
  server know it without linking Bevy. `Option` is not in a host signature, so `ui::find` gives a dead entity (`e.is_alive()`).
* **Pointer.** The widgets use Bevy 0.20's deprecated `Interaction` + `RelativeCursorPosition` (still updated by `ui_focus_system`); the move to
  `Hovered`/`Pressed` is a follow-up.

## Verification

`cargo test -p bevy_gobo_ui` (9 headless tests: same entities from file and builder, controller and `@node` fill, click, bindings, reload,
class change, E0273, slots, method check), `gobo-lsp` `g3` (4), `prism_scene` ui unit tests (5), Volley `cargo test` (6) and a headless autoplay run.

## Not done

Typed `Button`/`Slider` refs, `@on(click(id))`, LSP validation of `.ui.ron` files (method names, ids), non-text bindings, keyboard/gamepad focus,
a richer `List`/`Grid`, `Interaction` -> `Hovered`/`Pressed`, the visual UI editor (U2).
