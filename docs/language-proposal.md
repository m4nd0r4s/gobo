# Proposal: Gobo, the scripting language of Prism Studio

> Status: **proposal**, waiting for the author's decision (2026-12-06). This is **Ferrule v3**: the Ferrule language work ([v0.1](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-proposta.md), the [10-experiment review](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-review-v1.md) and [v2](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-proposta-v2.md), in Portuguese) reviewed **exclusively as the language of Prism Studio**, renamed and reshaped around what the editor needs. Baseline: Prism v0.7.1, Bevy 0.20.1. Nothing here changes Rust code.
> **L0 (risk spike) is done:** verdicts and measurements in [language-spikes.md](language-spikes.md); what it changed is in *Deviations (L0)* at the end of this document.
> **L1 ("Gobo Lite") is done in part:** report in [language-l1.md](language-l1.md); what it changed is in *Deviations (L1)* at the end of this document.
> **L1b finishes it:** report in [language-l1b.md](language-l1b.md) (enums, `match`, `Result`, tuples, closures, `Map`/`Set`, generics, traits, host binding, the formatter and `gobo test`); what it changed is in *Deviations (L1b)* at the end of this document.
> **L2 (behaviours, ECS, hot reload, the decision gate) is done:** report and the gate verdict in [language-l2.md](language-l2.md), guide in [guide/behaviours.md](guide/behaviours.md); what it changed is in *Deviations (L2)* at the end of this document.
> **L4a (editor intelligence) is done:** report in [language-l4a.md](language-l4a.md), guide in [guide/editor.md](guide/editor.md) (the language server, the VS Code extension, the task view); what it changed is in *Deviations (L4a)* at the end of this document.
> **L4b (`use asset`, the debugger, the REPL, the test runner) is done:** report and the Studio-minimum verdict in [language-l4b.md](language-l4b.md); what it changed is in *Deviations (L4b)* at the end of this document.
> **L4c (logging) is done:** report in [language-l4c.md](language-l4c.md), guide in [guide/logging.md](guide/logging.md); what it changed is in *Deviations (L4c)* at the end of this document.
> **L4d (several files: file = module, with `use`) is done:** report in [language-l4d.md](language-l4d.md), guide in [guide/modules.md](guide/modules.md); what it changed is in *Deviations (L4d)* at the end of this document.
> Companion: [**Prism Studio**](../../prism-studio/docs/studio-proposal.md) (the editor, the project, asset and instance model). §18 cross-checks the two documents in both directions.
> The mockup of the language inside the editor: [`script_editor.html`](mockups/script_editor.html) ([render](mockups/script_editor.png)).
> Sources are cited as [L1]… and listed at the end, with a note on what was checked and what is prior knowledge.

## 0. Summary and design goals

**Gobo** is a statically typed, embeddable scripting language with value semantics, a stackless VM with coroutines, exact fuel, serializable state and a capability sandbox (all from Ferrule v2), **reshaped so that an editor can understand it**: its fields are introspectable (so the Details panel is generated from the code), its state serializes into scenes and instances, its hot reload keeps what the designer cares about, its debugger understands coroutines, and its ECS vocabulary (`behaviour`, `component`, `system`, `event`) maps onto Bevy without a binding layer. It is **generic at the core** (no Bevy, no Prism) and **opinionated at the edge** (`bevy_gobo`, `prism_gobo`, the Studio integration).

### 0.1 What the Studio demands, as requirements

Each requirement comes from a Studio feature and names where this proposal answers it.

| # | Requirement | Studio feature behind it | Answered in |
|---|---|---|---|
| R1 | **Introspectable types**: fields with ranges, units, tooltips, groups, enums, asset filters, extractable *without running code* | Details generated from a script; the exported-fields preview | §3.9 |
| R2 | **Serialization of exported state** into scenes and instances, sparse, with a fixed value grammar | scene files, overrides, prefab variants, data assets | §3.9, §3.10 |
| R3 | **Schema evolution** that does not lose scene data when a script changes | edit a script, keep the level | §8.3 |
| R4 | **Live editing** that keeps state and says what it did | hot reload during play | §8 |
| R5 | **Debuggability**: breakpoints, stepping, locals, watch, and **inside coroutines** | the debugger in the script editor | §11.3 |
| R6 | **An ECS vocabulary**: queries, systems, events, resources, behaviours that attach to entities and die with them | scripts as gameplay on Bevy | §6 |
| R7 | **Prism integration**: per-instance material params, `Vfx` params and GPU events, compute readback | the whole point of Prism | §7 |
| R8 | **Editor extensions, tools and validators** with edit transactions | the extension model, data validation | §3.6, §3.7, §9 |
| R9 | **Determinism** for replays, checks and (later) netcode | tests, goldens, replays | §10 |
| R10 | **Safety**: untrusted mods, runaway scripts must never hang or crash the editor or the game | mods; an editor that stays alive | §9 |
| R11 | **Tooling in-process**: LSP, formatter, REPL, test runner, usable by the Studio and by VS Code | the script editor, console | §11 |
| R12 | **Agnostic core**: usable without Bevy and without Prism | the author's wish; the long game | §12 |
| R13 | **Fast enough** for 10,000 behaviours and coroutine-heavy cutscenes on a laptop | Halflight, jams | §13 |

### 0.2 Non-goals

- Not a replacement for Rust: no lifetimes, no borrow checker, no `unsafe`, no macros, no compile-time metaprogramming in the first versions.
- Not a general-purpose language with its own package registry: the host (Prism, a game) is the ecosystem; packages are directories with a manifest.
- No threads inside a script: parallelism is several VMs (a VM is a thread).
- No `nightly` Rust requirement.
- Not a visual scripting system. The graph is Prism's `.pgraph` for shaders; behaviour is code (principle "code first, data second, graph third").

## 1. The name

### 1.1 Candidates

The name should fit the Prism, light and optics theme, be short enough for a CLI and a file extension, and not collide with an existing language, a well-known crate, or something in the game engine world. Collisions were checked on 2026-12-06 against crates.io (through its API) and by web search.

| Candidate | Theme fit | What collides | Crate family free? | Verdict |
|---|---|---|---|---|
| **Facet** | a face of a prism: excellent | the `facet` crate, an active and very popular Rust reflection crate (881k downloads, an RC in August 2026) [L1]: the same ecosystem, a related concern | no | **rejected**: it would sit beside reflection in one dependency tree and in every search |
| **Lumen** | light: excellent | Unreal's *Lumen* global illumination (a daily word in game development); also Lumen, DockYard's Erlang and Elixir compiler to WebAssembly [L2] | `lumen` taken (a CLI) | **rejected**: Unreal's feature owns the name in this field |
| **Refract** | what a prism does | the `refract` crate, an active web framework updated days ago [L1] | no | rejected (a collision in the same registry) |
| **Quartz** | crystal, optics | *Quartz*, an imperative synchronous language from Kaiserslautern [L3]; the Quartz scheduler crate; Apple's Quartz | no | rejected |
| **Hue** | colour | Philips Hue (the first thing anyone searches); Cloudera's Hue SQL editor | `hue` taken (a 2015 client) | rejected |
| **Spectra** | the spectrum: the Prism site already calls its palette *Spectrum* | *Spectra*, a specification language for reactive systems from Tel Aviv University [L4]; the `spectra` crate (a dormant 2018 demoscene framework); and `spectra-core` and `spectra-cli`, both taken in November 2026 by an unrelated, active project | no (`spectra`, `spectra-core`, `spectra-cli`, `spectra_core` taken) | **runner-up**: best theme, worst hygiene |
| **Dichroic** | a dichroic prism splits light by wavelength: accurate | nothing found | yes | rejected on ergonomics: long, awkward to say and spell |
| **Snell** | Snell's law of refraction | nothing found | yes | rejected: a surname first, and says nothing about scripts |
| **Gobo** | the stencil placed in front of a stage light to shape its beam | *Gobo Eiffel*, a toolkit of tools and libraries for the Eiffel language (active, release 26.03) [L5]; an npm package for Go board rendering | **yes** (`gobo`, `gobo-lang`, `gobo-core`, `gobo-cli`, `gobo-vm`, `gobo-lsp`, `bevy_gobo`, `prism_gobo` all free) | **recommended** |

### 1.2 Recommendation: **Gobo**

- **Theme.** A *gobo* is the small cut-out you slide in front of a light to decide the shape it throws: the beam is the engine, the gobo gives it a form. A Gobo script does exactly that to Prism: small pieces of logic placed in front of the engine to shape what it does with light, motion and rules. It is stage-lighting optics, so it sits with *Prism*, *Spectrum* and the pillar colours; technical artists know the word from light cookies and projectors.
- **Hygiene.** Every crate name we need is free, there is no programming language called Gobo, the one collision (Gobo Eiffel) lives in a different community and is not a language, and `gobo` is short enough to type 200 times a day.
- **Feel.** Two syllables, friendly, easy to say in a sentence: *"write it in Gobo"*, *"a Gobo behaviour"*, *"`gobo test`"*.

| Item | Value |
|---|---|
| Language | **Gobo** |
| File extension | **`.gobo`** (`.gb` is Game Boy ROMs; `.gobo` is unclaimed) |
| CLI | `gobo` (`run`, `check`, `fmt`, `test`, `repl`, `schema`, `doc`) |
| Rust crates | `gobo-syntax`, `gobo-core`, `gobo-std`, `gobo-host`, `gobo-analysis`, `gobo-lsp`, `gobo-fmt`, `gobo-dap`, `gobo-cli`, `gobo-jit`; `bevy_gobo`; `prism_gobo`; `prism_studio_script` |
| Interface files | `.goboi` (the Ferrule `.fei`: generated host interfaces) |
| Manifest | `gobo.toml` (packages and capability requests) |

The decision is cheap to revisit before the first publication, and open question 1 asks for it. The cost of switching later (a rename of crates, an extension and a CLI) grows with every published example, so the choice should be made before L1.

## 2. What survives from Ferrule v2

Ferrule v2 is the result of ten stress tests and it was right about the hard parts. Gobo keeps, without reopening them:

| Kept | Why it survives the Studio's lens |
|---|---|
| Static typing with local bidirectional inference; `pub` signatures annotated | the editor needs types for completion, inline errors and the type table |
| Value semantics with copy-on-write and refcounting, **no tracing GC**; the acyclic marking; the iterative `DropQueue` | no pauses in an editor or a game; deterministic destruction |
| The **stackless register VM** with contiguous `u64` slots split into `prim` and `rc` ranges and layout-shape monomorphization | exact fuel, serializable state, coroutines for free, `Vec4` and `Quat` without allocation |
| One `int` (`i64`) and one `float` (`f64`), with `Vec*`, `Quat` and `Color` stored as `f32` | simple for designers; compatible with `glam` and the GPU |
| `Option<T>` and `Result<T, E>` for expected errors; traps for bugs and limits that never panic the host | an editor that cannot be crashed by a script |
| Four ways to cross into Rust: `value`, `data`, `handle` (`Copy` IDs), `resource` (drop queue) | `Entity` is a `handle`; `Vec3` a `value`; a data asset a `data` |
| The borrowed host context per call (`&mut Ctx`), no hidden `RefCell`; `CallCtx` for re-entrancy | the VM runs inside a Bevy exclusive system with `&mut World` |
| `may_yield` effect inferred locally; `pub coro fn` at the boundary; the JIT only for `!may_yield` | a designer cannot put a `wait` in `on update`; the JIT stays compatible with coroutines |
| Hot reload with `state {}` and slot stability; atomic compile-then-swap | the heart of S4 |
| Capability sandbox: nothing is ambient; modules not granted do not exist | mods and extensions |
| Deterministic mode, `libm`, ordered maps, `snapshot()` with an epoch undo log | tests, replays |
| Tiered execution: interpreter first, Cranelift for `!may_yield` later, AOT later still | no JIT on iOS, consoles or the web |
| The risk discipline: a Phase 0 spike with a go/no-go on `fib(30)` and call cost | still the right first step |

What changes, and why, is collected in §17.

## 3. The language, by Studio example

The tour is written as the scripts a Studio user actually writes. Syntax decisions are explained where they first appear. The conventions are Ferrule's: no semicolons, `let` and `var`, `fn`, named arguments, `{}` interpolation, `?` and `??`, `match`, closures `|x| x + 1`, attributes with `@`, `///` documentation comments.

### 3.1 A door that opens (a behaviour with exported fields)

```gobo
use math
// assets/scripts/door.gobo
use game::audio::play_sound

/// A hinged door. It swings open when something sends it `Interacted`.
behaviour Door {
    @group("Motion") @range(0, 180) @unit("deg") @tooltip("How far the leaf swings")
    export open_angle: float = 90.0

    @group("Motion") @range(0.1, 10) @unit("1/s")
    export speed: float = 2.0

    @group("Access") export locked: bool = false
    @group("Access") @asset_filter("audio") export open_sound: Asset<Audio>? = none

    var openness: float = 0.0       // runtime state: 0 closed, 1 open; kept across hot reloads, not saved in scenes
    var target: float = 0.0

    on update(dt: float) {
        openness = math::approach(openness, target, speed * dt)
        self.entity.rotation = Quat::from_axis_angle(Vec3::Y, math::radians(open_angle * openness))
    }

    on event(e: Interacted) {
        if locked {
            play_sound("click_locked", at: self.entity.pos)
            return
        }
        target = if target == 0.0 { 1.0 } else { 0.0 }
        if let sound = open_sound { play_sound(sound, at: self.entity.pos) }
    }
}
```

What this shows, and the decisions behind it:

| Construct | Meaning | Decision |
|---|---|---|
| `behaviour Door { … }` | a declaration of a **behaviour**: a struct that Bevy attaches to an entity as a component, with hooks | replaces v2's `@export struct` plus an `impl` of conventionally named functions plus an explicit `entity` parameter on each hook; the keyword makes the editor, the type table and the ECS mapping explicit |
| `export name: T = default` | a field that is **serialized in scenes, shown in Details and overridable per instance** | a modifier, not an attribute: it changes semantics, so it is a keyword |
| `var name: T = default` | **runtime state**: not shown, not saved in scenes, **preserved across hot reload**, included in `snapshot()` | v2's `state {}` is now per behaviour (`state {}` remains for module-level singletons) |
| `@group`, `@range`, `@unit`, `@tooltip`, `@asset_filter` | **metadata** for the editor; they never change runtime behaviour except `@range`, which clamps on write from the editor | the introspection vocabulary (§3.9) |
| `on update(dt: float)` | a **hook**: the host declares which hooks exist and their signatures; the compiler checks the script against them | hooks are `!may_yield` by construction; a `wait` inside is a compile error |
| `on event(e: Interacted)` | an **event handler**, typed by the event | maps to a Bevy observer on this entity (§6) |
| `self.entity` | the entity this behaviour is attached to; `self` is the behaviour | no more threading `entity` through every call |
| `Asset<Audio>?` | a typed reference to an asset, optional; becomes an asset picker filtered by type | `Asset<T>` is a `handle` (one `prim` slot) |
| `none` | the `Option` empty literal | |
| `Quat::from_axis_angle`, `approach`, `radians` | `gobo::math` | |

### 3.2 Syntax principles, as amended

Carried from v2 (see §2) and amended where the Studio asked:

- **`var` at the call site** for free functions with `inout` parameters is kept (`apply_damage(var stats, 12.5)`). Methods use `var self` and **no** marker at the call site; the LSP shows an inlay hint where a call mutates. *Reason: designers read these scripts, and `grid.push(3)` must read like a method call. v2's open question 3 is closed this way.*
- **Statements end at newlines**, with v2's continuation rules; `;` is accepted and formatted away.
- **Everything is an expression**; `return` has type `!`; `x ?? return` works.
- **Named arguments are mandatory** for parameters declared `named` in the host (`play_sound("click", at: pos)`), so game APIs read as sentences.
- **Literals**: `1.5`, `2`, `0xFF`, `1_000`, `"hp: {hp:0.0}"` (a format spec after `:`), `#a78bfa` and `#a78bfa80` colour literals (linear conversion by the type, §3.3), `[1, 2]`, `{ "a": 1 }` (a `Map`), `(1, "x")`.
- **Ranges** `0..10`, `0..=10`; `for i in 0..n`, `for (i, x) in xs.enumerate()`.
- **Pattern matching** with `match`, `if let`, `while let`, `let … else`.

### 3.3 Types (as v2, plus what the Studio needs)

| Category | Types | Representation |
|---|---|---|
| Primitives | `bool`, `int` (`i64`), `float` (`f64`), `char`, `string` | 1 `prim` slot (`string`: 1 `rc` slot) |
| Math | `Vec2`, `Vec3`, `Vec4`, `Quat`, `Mat4`, `Rect` | 1 to 2 `prim` slots, `f32` inside, `float` in the API |
| **Colour** | `Color` | linear RGBA, `f32`, **HDR allowed** (values above 1): emissive and VFX need it. Constructors `Color::srgb(r, g, b)`, `Color::linear(…)`, `Color::hex("#6B9B3A")`, the literal `#6B9B3A`; `.with_alpha(a)`, `.lerp(other, t)`. The editor shows an HSV picker with an HDR intensity and a linear/sRGB toggle (the v0.8 colour field). |
| **Curves and gradients** | `Curve`, `Gradient` | value types that mirror Prism's `ParticleCurve` and `ParticleGradient`: `curve.sample(t)`, `gradient.sample(t)`. An `export curve: Curve` opens the curve editor in Details, and can reference a shared `.curve.ron`. |
| Collections | `[T]`, `Map<K, V>`, `Set<T>`, tuples | `[T]` for a `prim`-shaped `T` is stored **unboxed and contiguous** (required for the 10k-entity budget), others as `rc` COW |
| Optionals and errors | `T?`, `Result<T, E>` | inline, no allocation (v2's niche encoding) |
| User types | `struct` (value), `enum` (sum), `trait`, `impl` | as v2; `class` is **deferred to L6** (§17) |
| **ECS items** | `behaviour`, `component`, `event`, `message`, `resource`, `data`, `system` | §3.1, §3.7, §6 |
| **Host handles** | `Entity`, `Asset<T>`, `Task` | `Entity` is Bevy's 64-bit `Entity` in one `prim` slot (index plus generation, so a dead handle is detected, not dangling) |
| Functions | `fn`, `coro fn`, closures | as v2 |
| Escape hatch | `Data` (a typed JSON-like enum: `Null`, `Bool`, `Int`, `Float`, `String`, `List`, `Map`) | **replaces v2's `any`** in `@migrate` and `json::parse`: a closed type the editor can display and the compiler can match on |

**Units are metadata, not types.** `@unit("deg")` documents and displays, and the editor converts radians for display when asked (the `radians_as_degrees` hint of GDScript's `@export_range` [L6]). A unit-typed arithmetic (`Meters`, `Seconds`) is tempting and is **not** proposed: it taxes every API for a gain the type table already gives the designer. Open question 12.

### 3.4 Memory and values (as v2)

Value semantics, copy-on-write when the refcount is above one, in-place mutation when it is one, l-value path lowering for `grid[0].push(99)`, closures capturing `let` by value and escaping `var` by cell, acyclic types marked statically, the iterative drop queue. See Ferrule v2 §3.4 and §4; they do not change.

The one addition is the **non-escaping inout alias** that ECS access needs (§6.3): a `var` pattern in a `for` over a query, and the `update` closure of `entity.update<T>(…)`, bind a name that **aliases the component's storage** (so there is no copy and no write-back cost) under a rule the compiler checks: *the alias cannot be stored, returned, captured by an escaping closure, or live across a `yield`*. It is Swift's `inout` and Rust's `&mut`, restricted to one expression's lifetime so that no lifetimes are exposed.

### 3.5 Errors and traps (as v2)

Expected failure is `Option` and `Result`; bugs and limits are **traps** that unwind the VM's frames and return a `ScriptError` with a backtrace to the host; **no script error ever panics the host**. The Studio adds one thing: a trap in a behaviour's hook marks *that behaviour* `faulted` (it stops running, its entity gets a warning badge in the hierarchy, the error goes to the console with file and line and a *Resume* action) instead of crashing the frame or silently retrying every frame. The rest of the game keeps running.

### 3.6 An editor tool: an extension

Extensions are scripts that run **in the Studio** and edit the **document model** (the scene as text), never the live world.

```gobo
// extensions/ground.gobo
extension "Ground tools" {
    /// Drop the selected entities onto whatever is below them.
    @menu("Edit/Drop to ground") @shortcut("cmd+shift+g")
    command drop_to_ground(sel: Selection) -> Result<(), string> {
        if sel.is_empty() { return Err("Select at least one entity") }
        studio::edit("Drop to ground") {            // one undo group on the project stack
            for e in sel.entities {
                let hit = scene::raycast(from: e.pos + Vec3::Y * 50.0, dir: -Vec3::Y) ?? continue
                e.set_pos(hit.point + Vec3::Y * e.bounds().half_height())
            }
        }
        Ok(())
    }

    /// A validator the Problems panel runs on every scene save.
    validator no_unnamed_lights(scene: SceneDoc) -> [Problem] {
        scene.entities()
             .filter(|e| e.has("PointLight") and e.name().is_empty())
             .map(|e| Problem::warn("Light without a name", at: e))
             .collect()
    }
}
```

| Construct | Meaning |
|---|---|
| `extension "Title" { … }` | a container of editor contributions; reloads live like any script |
| `command`, `@menu`, `@shortcut` | a command registered in the Studio's `CommandRegistry`, so it appears in the menu, the palette (`Cmd+K`), with its shortcut and in *Go to anything* |
| `studio::edit("label") { … }` | a **transaction**: every document change inside is one undo group (the project stack); an `Err` or a trap inside **rolls the whole block back** (the document is text, so rollback is restoring it) |
| `validator` | a function that returns `[Problem]`; run on save and by `prism check` |
| `Selection`, `SceneDoc` | **host types of the `studio` module**: handles into the document model |
| capabilities | an extension gets the `studio::*` and `scene::*` modules, **not** the filesystem or the network (§9) |

Panels (a declarative UI) come after commands and validators (§15, Later).

### 3.7 Data assets and validation

```gobo
// assets/scripts/game/types.gobo
/// Balance numbers for one weapon. Instances are `data/weapons/*.data.ron`.
data WeaponStats {
    @group("Damage") @range(1, 500)             export damage: float = 10.0
    @group("Damage") @range(0.05, 5) @unit("s") export cooldown: float = 0.8
    @group("Damage") @asset_filter("vfx")       export projectile: Asset<Vfx>
    @group("Ammo")   @range(0, 100)             export mana_cost: int = 5
    @group("Ammo")   @range(1, 12)              export burst: int = 1
}

/// Run by the Studio on save (Problems panel) and by `prism check` in CI.
validate WeaponStats(self) -> [Problem] {
    var out = []
    if self.damage / self.cooldown > 400.0 {
        out.push(Problem::warn("DPS above 400: is this the final boss?", at: "damage"))
    }
    if self.burst > 1 and self.cooldown < 0.2 {
        out.push(Problem::error("A burst with a cooldown under 0.2 s cannot be balanced", at: "cooldown"))
    }
    out
}
```

A `data` type is a struct whose instances live in `.data.ron` files and that the Studio edits with Details exactly like a behaviour (the same attributes, the same type table). `validate T(self)` attaches a validation function to a type: it is pure (no host access beyond `Problem`), runs under fuel, and its `Problem`s carry a field path so the Studio can underline the field in Details. Data types are `!may_yield` and **deterministic by construction**, which is what makes them safe to run on every keystroke.

### 3.8 An enemy with a coroutine brain

```gobo
use rand
use time
// assets/scripts/ai/shade.gobo
use game::{nearest_player, can_see}
use gobo::{time, rand}

enum Mood { Idle, Chasing(target: Entity), Searching { last_seen: Vec3 } }

behaviour Shade {
    @group("Senses") @range(1, 40) @unit("m") export sight: float = 12.0
    @group("Senses") @range(0, 20)  @unit("s") export memory: float = 4.0
    @group("Patrol") export patrol: [Vec3] = []             // a path gizmo in the viewport edits it
    @group("Stats")  export stats: Asset<ShadeStats>        // a data asset

    var mood: Mood = Mood::Idle

    /// The brain. One coroutine per shade, started on spawn. On hot reload it **restarts at the top**
    /// (the default for `run`; see §8.2): `mood` survives, locals do not.
    coro run() {
        loop {
            race {                                          // the first branch to finish cancels the others
                patrol_forever()
                wait_until(|| spot_player().is_some())
            }
            if let Some(p) = spot_player() { chase(p) }
        }
    }

    coro patrol_forever() {
        loop {
            for p in patrol {
                walk_to(p)
                wait(rand::range(0.5, 2.0))
            }
            yield_frame()                                   // an empty patrol must not spin the VM
        }
    }

    coro chase(target: Entity) {
        mood = Mood::Chasing(target)
        var unseen = 0.0
        while unseen < memory and target.is_alive() {
            if distance(self.entity.pos, target.pos) < stats.reach {
                target.trigger(Damaged { amount: stats.damage, source: self.entity })
                wait(stats.cooldown)
            } else {
                self.entity.move_towards(target.pos, stats.speed * time::dt())
            }
            unseen = if can_see(self.entity, target, sight) { 0.0 } else { unseen + time::dt() }
            yield_frame()
        }
        mood = Mood::Idle
    }

    fn spot_player() -> Entity? { nearest_player(self.entity.pos, within: sight).filter(|p| can_see(self.entity, p, sight)) }
}
```

| Construct | Meaning |
|---|---|
| `coro run()` | a coroutine **owned by the behaviour**: started when the behaviour is, **cancelled when the entity despawns or the behaviour is disabled** (so there are no zombie tasks); a trap in it faults the behaviour |
| `race { a; b }`, `all { a; b }` | **structured concurrency**: each statement is a branch task; `race` completes with the first branch and cancels the others, `all` waits for every branch; cancellation runs `defer` cleanups and is deterministic (§4.3) |
| `spawn(task_fn)` and `Task` | start an independent child task; `task.cancel()`, `task.is_done()`; a `Task` is cancelled with its owner |
| `wait(seconds)`, `yield_frame()`, `wait_until(pred)` | suspension points; `wait_until` is written in Gobo over `yield_frame` (v2) |
| `self.entity.move_towards(…)`, `target.pos` | host getters and methods on `Entity` (`handle`) |
| `Damaged { … }` and `trigger` | an `event` sent to an entity (§6.4) |
| a private `fn` calling a `coro fn` | a helper becomes `may_yield` by inference, with **no** `async` colouring; only `pub` entry points declare `coro` |

### 3.9 Introspection: the type table

The Details panel, the exported-fields preview, the scene serializer, the migration engine and the LSP all read one artifact: the **type table**, produced **by the compiler from declarations, never by running script code**.

```ron
// `gobo schema assets/scripts/door.gobo` (the Studio calls the same function in-process)
(
    module: "door",
    types: [
        Behaviour(
            name: "Door",
            doc: "A hinged door. It swings open when something sends it `Interacted`.",
            fields: [
                ( name: "open_angle", ty: Float, default: 90.0, export: true,
                  attrs: ( group: "Motion", range: (0.0, 180.0), unit: "deg", tooltip: "How far the leaf swings" ) ),
                ( name: "speed",      ty: Float, default: 2.0, export: true,
                  attrs: ( group: "Motion", range: (0.1, 10.0), unit: "1/s" ) ),
                ( name: "locked",     ty: Bool,  default: false, export: true, attrs: ( group: "Access" ) ),
                ( name: "open_sound", ty: Option(Asset("Audio")), default: None, export: true,
                  attrs: ( group: "Access", asset_filter: "audio" ) ),
                ( name: "openness",   ty: Float, default: 0.0, export: false ),   // runtime state: listed for the debugger only
            ],
            hooks: [ Update, Event("Interacted") ],
            tool: false,
        ),
    ],
)
```

**The attribute vocabulary** (the contract between the language and the Details panel, and a superset of what GDScript's `@export_*` offers [L6]):

| Attribute | Applies to | Effect in the editor |
|---|---|---|
| `@range(min, max[, step])` | numeric, vectors | slider limits and snapping; `or_less` / `or_greater` soft limits |
| `@unit("deg")` | numeric | suffix; `rad` shown as degrees on request |
| `@tooltip("…")` or a `///` comment | any export | tooltip and the docs column |
| `@group("Name")`, `@subgroup("Name")`, `@header("Text")`, `@spacer` | any export | categories, as the v0.8 Details categories |
| `@readonly`, `@hidden`, `@advanced` | any export | display control (`@advanced` lives behind *More*) |
| `@visible_if(expr)`, `@enabled_if(expr)` | any export | the v0.8 **edit conditions**; `expr` is a pure expression over other exports, **compiled to a small condition tree and evaluated by the editor with no VM** |
| `@asset_filter("kind")` | `Asset<T>` | narrows the picker by asset kind or tag |
| `@color(hdr)` / `@color(srgb)` | `Color` | HDR intensity row; the picker's space |
| `@multiline`, `@file("ext")`, `@enum_names(…)` | string, int | the matching control |
| `@sealed` | any export | **instances cannot override it** (Studio §1.4) |
| `@was("old_name")` | any export | a rename for the migration engine (§8.3) |
| `@on_edit(fn)` | any export | a pure function the editor calls to normalize an edited value (a clamp, a snap); never to run side effects |

`export` accepts only **serializable types** (the exported value grammar below); anything else is a compile error with a quick-fix. `@range` clamps values written by the editor and by scene loading, **not** values the script assigns (a script may need to leave the range, and a clamp there would be a hidden side effect).

### 3.10 The exported value grammar

Every exportable type has one fixed mapping to RON. It matches what Prism's `.mat.ron` already writes (`Rgba(0.6, 0.55, 0.5, 1.0)`, tuples for vectors), so a scene, a material and a data asset look the same.

| Gobo type | RON in a scene | Notes |
|---|---|---|
| `bool`, `int`, `float` | `true`, `42`, `1.5` | `float` always writes a decimal point |
| `string` | `"text"` | |
| `Vec2/3/4` | `(1.0, 2.0, 3.0)` | |
| `Quat` | `Euler(-0.9, 0.4, 0.0)` or `(x, y, z, w)` | the editor shows Euler; storage is Euler for readability when exact, else the tuple |
| `Color` | `Rgba(r, g, b, a)` (linear, HDR allowed) | `Srgb(r, g, b, a)` accepted on read, canonicalized to `Rgba` on write |
| `enum` | `Variant`, `Variant(1.0)`, `Variant(field: 1.0)` | RON enum syntax |
| `[T]` | `[ … ]` | one element per line when long |
| `Map<string, T>` | `{ "k": … }` | sorted by key on write |
| `T?` | `None`, `Some(…)` or the bare value in a sparse field | |
| `struct` / `data` | `( field: …, … )` | only fields that differ from the default |
| `Curve`, `Gradient` | `Curve(keys: […])`, `Gradient(stops: […])` or a path to a shared `.curve.ron` | |
| `Asset<T>` | `"textures/moss.png"` | a path, validated against the kind |
| `Entity` | `Ref("door.hinge")` | an **entity reference within the scene**: the id path of the target, resolved when the scene is instantiated; in a prefab it resolves **inside the instance** |

Storage is **sparse**: a field equal to its default is omitted, so an instance's `fields: ( open_angle: 110.0 )` records only the override, and changing a default in the script changes every instance that did not override it. That is what makes the patch algebra of the Studio (§1.4) apply to scripts at no extra cost.

## 4. The VM, coroutines and tasks

### 4.1 Execution (as v2)

A stackless register VM: instructions of 32 bits, one contiguous `Vec<u64>` of slots per VM split per function into a `prim` range and an `rc` range (the `rc` range zeroed on entry, swept on exit or trap, no per-PC bitmaps), frames in a separate `Vec<CallFrame>`, typed opcodes (`ADD_I`, `ADD_F`, `ADD_V3`) plus superinstructions chosen from profiles, fuel decremented per basic block and per host call, a ~250-line bytecode verifier at load. The interpreter is the only tier of L1 to L5; Cranelift (for `!may_yield` functions only) is L6.

**Dispatch is decided by measurement, not by argument** (v2's open risk 1). L0 builds both a `loop { match }` and a function-pointer tail-call dispatch on stable Rust and keeps the faster one on `fib(30)` and `nbody`; the go/no-go is v2's (at most 2× Lua 5.4 and a call under 80 ns).

### 4.2 What the Studio adds to the VM

| Addition | Why |
|---|---|
| **Debug info**: line tables, local names and slot types per function, behind a flag (always on in the Studio, stripped in cooked builds) | the debugger's locals and watch (§11.3), the profiler's per-line costs |
| **Safe points**: every `yield` and every loop back-edge is a *safe point* where the VM may pause for a breakpoint, a hot reload or a snapshot | pausing is "do not continue the loop" (v2's observation about stackless VMs), made explicit |
| **Instance arena**: behaviour instances of one type live in a dense per-type array (their `export` and `var` slots side by side) owned by the VM, addressed by `(type, index, generation)` | cache-friendly iteration for 10,000 behaviours; `export`s are **authoritative in the VM**, so the editor reads and writes them through the type table without a shadow copy in the ECS |
| **Bulk hook dispatch**: the host resolves a hook table once at load (`HookTable { update: FnId, … }`) and calls `vm.call_hook_batch(hook, instances, ctx)`, which runs the whole dense array in one VM entry | avoids per-call lookup and per-call setup; the interpreter loop stays hot (§13 target B1) |
| **Per-behaviour fuel accounting** | the profiler shows *which behaviour* spent the frame's fuel; a runaway is blamed precisely |

### 4.3 Coroutines, tasks and structured concurrency

Coroutines are **stackless frames in a task** (v2). Gobo adds a task model so that cutscenes and AI compose without leaks:

- **Every task has an owner**: a behaviour, a system, or the VM root. A task is cancelled when its owner is destroyed or disabled, so *an entity's despawn cancels its coroutines deterministically*.
- **`race { … }` and `all { … }`** create child tasks of the current task and wait for them; `spawn` creates a child that outlives the statement but not the owner.
- **Cancellation** unwinds the task's frames running `defer { … }` blocks in reverse order (a `defer` is the only addition to the statement set), and is *never* delivered inside a host call: it happens at the next safe point, so the order is deterministic.
- **Scheduling order** is fixed: tasks resume in creation order within a frame, after `on update` hooks, so a replay is exact (§10).
- A **suspension** is typed (`Suspend<Reason, Resume>`, v2): `wait(1.5)` yields `Seconds`, a UI choice yields a request and resumes with the chosen `int`, a compute readback yields a request and resumes with the data.

The verbs are Verse's (`race`, structured cancellation) in a smaller form: Verse also has `sync`, `rush` and `branch` and failure-based control flow with transactional rollback [L7]; Gobo takes the concurrency that cutscenes and AI need and leaves the speculative-execution machinery out (its cost is a transactional heap, which would fight value semantics and determinism).

## 5. Host binding

### 5.1 The four ways to cross the boundary (as v2)

| Attribute | Semantics | Representation | Used for |
|---|---|---|---|
| `#[script(value)]` | bitwise copy of a small `Copy` type | 1 to 3 `prim` slots | `Vec3`, `Color`, `Rect` |
| `#[script(data)]` | structural conversion to and from a Gobo `struct` | a COW struct | `Config`, events, data assets |
| `#[script(handle)]` | an opaque `Copy + Eq` ID | **1 `prim` slot, no allocation** | `Entity`, `Asset<T>`, `Task` |
| `#[script(resource)]` | an owned resource with a drop queue drained with `&mut Ctx` | 1 `rc` slot | a sound instance, a temporary file |

The Rust side keeps v2's API: `#[derive(Script)]`, `#[gobo::module(name = "game", ctx = World)]`, `Engine<Ctx>`, explicit `&mut Vm`, `CallCtx` for re-entrancy, and `Suspend<Reason, Resume>` for typed suspension. The context for Bevy is `&mut World` (§6.1).

### 5.2 Two sources of host types: derive (fast) and schema (free)

Bevy is reflective at runtime, and the Studio already has a schema of every registered type (Studio §4.2). Gobo uses both:

| Source | How the type reaches Gobo | Speed | When |
|---|---|---|---|
| **`#[derive(Script)]`** | generated field offsets and a typed accessor | fast: a direct load, no reflection | hot components (`Transform`, `Velocity`, your `Health`) |
| **The schema** (from `bevy_reflect`) | the Studio and `gobo schema` generate **`.goboi`** interface files for every reflected type: fields, types, docs | reflective: tens to hundreds of nanoseconds per access, fine outside inner loops | everything else, **with no derive and no Rust change** |

Because the LSP reads `.goboi` files, **completion and type errors work for your Rust components the moment they are registered**, with no code in the editor and no binding to write; this is the thing the existing Bevy scripting crates solve with generated bindings pinned to an exact Bevy patch [L8], delivered here as data the Studio already has. A hot path graduates from the schema to the derive by adding one line.

### 5.3 `.goboi` interfaces (as v2's `.fei`)

```gobo
// game.goboi: generated, not edited
module game
handle Entity {
    pos: Vec3 { get, set }
    rotation: Quat { get, set }
    fn move_towards(target: Vec3, step: float)
    fn is_alive() -> bool
    fn trigger<E: Event>(e: E)
}
pub fn play_sound(name: string | Asset<Audio>, named at: Vec3?)
hook update(dt: float)                      // the hooks a `behaviour` may declare
hook start()
hook destroy()
```

The `hook` lines are how a host defines which `on …` handlers exist and their signatures; the compiler checks every `behaviour` against them, and a `!may_yield` flag is part of the declaration.

## 6. The Bevy ECS mapping

### 6.1 The VM in a Bevy app

A `GoboPlugin` adds a `GoboRuntime` resource (the engine, one VM for gameplay) and a **script stage**: an *exclusive system* per schedule slot that receives `&mut World` and runs, in order, the pending reloads, the `start` hooks of newly added behaviours, the script **systems**, the behaviours' `on update` hooks (in bulk), the tasks that are due, and the `destroy` hooks and drops of removed behaviours.

| Choice | Decision | Why and cost |
|---|---|---|
| **Exclusive system with `&mut World`** | host calls are applied immediately, with deterministic order | simple and exact; the cost is that the script stage serialises with other systems that frame. *Target: the stage for 10,000 behaviours fits in 1.5 ms (§13).* Parallel read-only script systems are a later option (`@parallel`), not a first-version promise |
| **One VM for gameplay, one for the editor, one per mod** | a VM is single-threaded; isolation is per VM | v2's rule: per plugin a VM, per game one |
| **Script systems at defined points** | `ScriptSet::{First, PreUpdate, Update, PostUpdate}` and `FixedUpdate`, ordered relative to Rust systems by set | a Rust system can run `.before(ScriptSet::Update)` |

### 6.2 The mapping table

| Gobo | Bevy | Notes |
|---|---|---|
| `behaviour` | a component `Behaviour<T> { instance: InstanceHandle }` pointing into the VM's instance arena; several per entity; the `Behaviour` component's `on_add` and `on_remove` hooks start and destroy the instance | the exported values live in the arena (§4.2) |
| `component C { … }` | a **dynamic component** registered from a `ComponentDescriptor`, with a Gobo-defined layout, also registered in the type registry so Rust, the inspector and scenes see it | **plain data only** (numbers, vectors, colours, enums without payload, `Entity`, `Asset<T>`): no `string`, no lists, no `rc`. Rust systems can query it; the alias in a Gobo query is a direct pointer into the table. *Relaxing this needs drop glue tied to VM lifetime and is a later question.* |
| `resource R { … }` | a dynamic resource, same restriction | `res<R>()` is an inout alias |
| `event E { … }` | an observer event: `entity.trigger(E { … })` and `on event(e: E)` in a behaviour | the entity-targeted, immediate mechanism |
| `message M { … }` | a buffered message: `send(M { … })` and `for m in messages<M>()` in a system | the batched, next-read mechanism |
| `system name(args) { … }` | a script-scheduled system with `@schedule(…)`, `@before(…)`, `@after(…)`, `@run_if(…)` | runs in the script stage |
| `on change(c: C, of: ref)` | a change-detection hook (`Changed<C>` on the entity named by an exported `Entity`) | used for UI bindings (§6.6) |
| `Entity` | `Entity` | 64-bit, generational |
| `Asset<T>` | `Handle<T>` | strong, with the dependency recorded for the Studio's index |
| `time::dt()`, `time::elapsed()` | `Res<Time>` (virtual time, honouring pause and time scale) | |
| `commands`-like operations (`spawn`, `despawn`) | applied **immediately** inside the script stage (the world is `&mut`) | observable ordering, no deferred surprises |

Bevy's two notification mechanisms are used as Bevy uses them: observer **events** for "this happened to this entity" and buffered **messages** for "a batch of things happened"; the names are as of Bevy 0.20 and the mapping is re-verified at each Bevy bump (decision D1) by the `bevy_gobo` compat layer.

### 6.3 Queries and systems

```gobo
use math
// assets/scripts/game/regen.gobo
component Health { max: float = 100.0, current: float = 100.0 }
component Regen  { per_second: float = 2.0 }
component Dead

/// Runs once per frame for every entity with Health and Regen, in one VM entry.
@schedule(Update)
system regenerate(dt: float) {
    for (var health, regen) in query<mut Health, Regen>(without: Dead) {
        health.current = math::min(health.max, health.current + regen.per_second * dt)
    }
}

@schedule(Update) @after(regenerate)
system reap(dt: float) {
    for (e, health) in query<Entity, Health>(without: Dead) {
        if health.current <= 0.0 {
            e.insert(Dead)
            e.trigger(Died {})
        }
    }
}
```

`query<…>` takes component types (`mut` for write access, `Entity` for the handle, `Option<C>` for optional) and `with:` / `without:` / `changed:` filters; it compiles to a Bevy dynamic `QueryBuilder` resolved once at load. `var health` is the non-escaping inout alias of §3.4.

**Guidance, as a table**:

| Use | When |
|---|---|
| a `system` | the same logic for many entities (regeneration, crowd steering, timers): one VM entry, a tight loop, aliasing storage directly |
| a `behaviour` | individual logic with its own fields and its own coroutines (a door, a shade, a boss), edited per instance in Details |
| a Rust system | the hottest 5%: physics-like math over thousands of entities |

### 6.4 Events and resources in use

```gobo
event Damaged { amount: float, source: Entity? }
event Died {}
resource Score { value: int = 0 }

behaviour Crate {
    export loot: Asset<Prefab>? = none
    on event(e: Damaged) {
        let hp = self.entity.get<Health>() ?? return
        self.entity.set(Health { current: hp.current - e.amount, ..hp })
    }
    on event(e: Died) {
        if let p = loot { spawn(p, at: self.entity.pos) }
        var score = res<Score>()           // inout alias
        score.value += 10
        self.entity.despawn()
    }
}
```

`entity.get<C>()` returns a **copy** (value semantics); `entity.set(c)` replaces; `entity.edit<C>(|var c| …)` mutates in place with the alias rule; `..hp` is struct update syntax.

### 6.5 How a behaviour attaches to an entity or an instance

The full flow is in the Studio proposal (§1.6). From the language side:

1. The Studio (or a Rust `commands.spawn`) puts `Behaviour<Door>` on the entity with a field blob from the scene.
2. `on_add` allocates a `Door` in the arena, writes the scene's values over the script's defaults (**sparse**: fields not in the blob keep their defaults), resolves `Entity` references (`Ref("door.hinge")`) through the instance's id map, and queues `on start`.
3. Each frame the script stage calls `on update` for all `Door`s in bulk.
4. `on_remove` queues `on destroy`, **cancels the behaviour's tasks**, and drops the instance through the drop queue.

On a **prefab instance**, the same blob is the *resolved* value of the chain (prefab, variant, instance patch): the language never sees the layers, only the effective exports, and the Studio's overrides address `crystal:Pulse.period` (Studio §1.4).

### 6.6 A UI binding

```gobo
use math
// assets/scripts/ui/health_bar.gobo
use asset "ui/hud.scene.ron" as hud

behaviour HealthBar {
    export owner: Entity                      // a scene-local reference to the entity whose Health is shown
    export fill: Entity
    export label: Entity
    @range(0, 1) export smoothing: float = 0.15
    var shown: float = 1.0

    /// Runs when `Health` on `owner` changes (Bevy change detection), not every frame.
    on change(h: Health, of: owner) {
        label.text = "{h.current:0} / {h.max:0}"
        label.color = if h.current < h.max * 0.25 { #f87171 } else { Color::WHITE }
    }

    on update(dt: float) {
        let h = owner.get<Health>() ?? return
        shown = math::lerp(shown, h.current / h.max, 1.0 - pow(smoothing, dt * 60.0))
        fill.ui.width = Percent(shown * 100.0)
    }
}
```

`label.text`, `label.color` and `fill.ui.width` are host setters of the `ui` module over Bevy UI components (and Feathers widgets once UI authoring exists). Binding is deliberately **ordinary code plus change detection**; a reactive `bind` syntax is not proposed (open question 15): it would be a second way to do one thing.

### 6.7 Composition, never inheritance

A design principle, confirmed by the author (2026-12-07): **behaviours do not inherit**, and Gobo will not grow `behaviour Boss extends Enemy`. Reuse comes from small pieces combined on an entity: **components** for shared data, **`requires`** for what a behaviour needs from its entity, **`data` assets** for balance numbers, and **small behaviours** that each do one thing (an entity has several). A boss is an entity with `Health`, `Regen`, `Flicker` and `BossBrain`, not a subclass. This keeps the ECS mapping honest (an entity's behaviours are its components), keeps hot reload simple (no virtual tables to migrate), keeps Details readable (one panel per piece) and keeps the Studio's *Add Behaviour* able to show and insert exactly what each piece requires. `requires A, B` maps to Required Components on the behaviour's component (inserted with their defaults when it is added), each requirement is a typed, non-optional field (`self.transform`), and `self.entity.pos` compiles only when `Transform` is required (§3.1 and *Deviations (L2)*).

## 7. Prism integration

The `prism_gobo` crate adds the `prism` host module and, more importantly, **asset-derived types**.

### 7.1 Asset-derived types: `use asset`

```gobo
use asset "materials/crystal.mat.ron"   as crystal      // crystal::Params, crystal::Instance
use asset "vfx/beam_hit.vfx.ron"        as beam_hit     // beam_hit::Params, beam_hit::Hit (a typed GPU event)
use asset "materials/dissolve.mat.ron"  as dissolve
```

`use asset "path" as name` makes the **schema of a project asset into types of the script**, checked when the script loads: `crystal::Instance` has exactly the fields of the material's `instances:` (or its `#[instance]` struct): `glow: float`, `tint: Color`; `beam_hit::Params` has the VFX's named parameters; `beam_hit::Hit` is the typed event its particles write. A typo is a compile error with a "did you mean"; a renamed parameter shows up as an error at the next reload with the asset's path, and the Studio's *rename* refactor can update the scripts. This is the "typed against the host when a script loads" principle of Ferrule extended to the project's own assets, and the thing no general-purpose language gives a Prism user.

The dependency is recorded (the asset browser shows *Used by: ai/shade.gobo*); a script that names an asset that does not exist fails to compile, not at runtime.

### 7.2 Driving material parameters and `#[instance]` fields

```gobo
use asset "materials/crystal.mat.ron"  as crystal
use asset "materials/dissolve.mat.ron" as dissolve

behaviour Pulse {
    @group("Look") @unit("s") @range(0.2, 8.0) export period: float = 2.0
    @group("Look") export curve: Curve = Curve::ease_in_out()
    @group("Look") @color(hdr) export tint: Color = #a78bfa
    var t: float = 0.0

    on update(dt: float) {
        t = (t + dt / period) % 1.0
        let k = curve.sample(t)
        // a per-instance field: written to this entity's slot in the material's instance array,
        // so every crystal that shares the material and the mesh is still ONE draw
        var inst = self.entity.instance<crystal>()
        inst.glow = k * 4.0
        inst.tint = tint
    }
}

behaviour Burn {
    @unit("s") export duration: float = 3.4
    coro run() {
        let e = self.entity
        animate(duration, ease::in_out_cubic, |k| { e.instance<dissolve>().threshold = k })
        e.despawn()
    }
}
```

| Rule | Detail |
|---|---|
| `entity.instance<M>()` | an inout alias to the entity's per-instance record (`DynamicInstance` for a dynamic material, the `#[instance]` struct for a typed one); a write marks the instance dirty and the host uploads the array **once per frame** |
| shared (non-instance) params | `material::param(handle, "name")` exists and the **compiler lints it**: *"changes the material for every entity that uses it; consider an `instances:` field"*; the Studio's *Make unique* is the matching tool |
| `animate(duration, ease, closure)` | a `coro fn` of `gobo::tween`; its closure is `!may_yield` |

### 7.3 `VfxPlayer`, parameters and GPU events

```gobo
use math
use asset "vfx/beam_hit.vfx.ron" as beam_hit
use prism::vfx

/// A crystal that charges while a beam hits it, then lights the room.
behaviour BeamTarget {
    @group("Charge") @unit("s") export needs: float = 1.5
    @color(hdr) export color: Color = #7dd3fc
    var charge: float = 0.0

    /// A typed GPU event written by the beam's particles and delivered one or two frames later.
    on vfx_event(hit: beam_hit::Hit) {
        charge += hit.energy
    }

    on update(dt: float) {
        charge = math::max(0.0, charge - dt * 0.4)               // it cools
        if charge >= needs {
            vfx::play(beam_hit, at: self.entity.pos, params: beam_hit::Params { tint: color, intensity: 3.0 })
            self.entity.trigger(Charged {})
            charge = 0.0
        }
    }
}
```

| Prism feature | In Gobo |
|---|---|
| `VfxPlayer`, `Handle<Vfx>` | `vfx::play(asset, at:, params:)` (one-shot, like `play_vfx`), `entity.vfx` for an attached looping player with `.set_param("intensity", 2.0)`, `.stop()`, `.seek(t)` |
| the four per-instance `vec4`s (`in.instance.params`) | exposed as the asset's **named parameters**; Gobo never sees raw `vec4`s |
| typed GPU events (a particle writes a hit; Prism reads it back) | `on vfx_event(e: asset::EventType)` on a behaviour attached to the player's entity, or `vfx::events<T>()` in a system; **latency is what Prism's readback has (one to two frames)** and is documented in the hook's doc comment |
| `MaterialGlobals` (the `Wind` of `storm_coast`) | `prism::globals<Wind>()` returns an inout alias; one buffer upload at the end of the stage |
| compute results (`CpuMirror`, readback) | `let n = gpu::read(mirror)` is a **suspension** (a `coro fn`): it resumes with the typed data when the readback completes, and requires the `gpu.read` capability |
| render layers, `NotShadowCaster`, `RenderLayers` on `GpuInstances` | ordinary components through the schema |

```gobo
use time
@schedule(Update)
system gusts(dt: float) {
    var wind = prism::globals<Wind>()
    wind.strength = 0.6 + 0.4 * sin(time::elapsed() * 0.7)
    wind.direction = Vec2::from_angle(time::elapsed() * 0.05)
}
```

**What is not exposed:** pipeline and shader management, kernel dispatch, GPU buffer writes. A Gobo script *reads* compute results and *drives parameters*; it does not author GPU work (that is WESL and `.pgraph`). This keeps the sandbox meaningful and the determinism story simple.

## 8. Hot reload with state

### 8.1 The flow (extends v2 §6)

`vm.reload(&mut ctx, &new_module)`:

1. **Compile and verify atomically.** On failure the old version keeps running, the diagnostics go to the Studio, and nothing else happens (the same promise as Prism's shader gate).
2. **Match the schema.** `export` and `var` fields with the same name and type keep their values; renamed fields (`@was`), widened types (`int` to `float`) and new fields are handled by §8.3; a removed or retyped field falls to `@migrate` or a default, with a warning.
3. **Revalidate host handles.** `ScriptFn`, `ScriptMethod` and hook tables carry `(module_id, export_id, sig_hash)` and fail with `ReloadMismatch` rather than dispatching wrongly (v2).
4. **Handle live tasks** by the policy of §8.2.
5. **Produce the reload report** and send it to the editor.

**The reload report** is a typed value the Studio shows as a toast and in the status bar (*"door.gobo reloaded · 3 behaviours · 1 task restarted · 0 aborted · 0 fields migrated · 18 ms"*) and as a list on click:

```ron
( module: "ai::shade", ms: 18,
  instances: 41, fields_migrated: [], defaults_applied: ["sight"],
  tasks: ( kept: 0, restarted: 41, aborted: [], finished_on_old_code: 0 ),
  warnings: [] )
```

### 8.2 Coroutines across a reload (the gap in v2)

v2 said a live coroutine finishes on the **old** bytecode, or is aborted if it touches an incompatible slot. For an *endless* AI loop (`loop { … wait(…) }`) that means **the designer edits the wait time and nothing ever changes**. Gobo makes the policy explicit and per coroutine:

| Policy | Meaning | Default for |
|---|---|---|
| `@reload(restart)` | at the task's **next safe point**, discard its frames and start the (new) function again from its entry; the behaviour's fields (`var`s) are kept, locals are lost | a behaviour's **`run`** (the endless brain) |
| `@reload(finish)` | the task runs to completion on the old code (v2's behaviour) | every other coroutine, and all `spawn`ed tasks: a cutscene must not jump back to its start |
| `@reload(abort)` | cancel the task, running its `defer`s | opt-in |

*Edits to the old code of a `finish` task do not take effect until it ends*, which the editor says: the reload report lists them as `finished_on_old_code`. A task whose old code touches a removed or retyped slot is aborted (v2's rule), and the report names it.

### 8.3 Schema evolution: `@was`, defaults and `@migrate`

Scenes store exported values *by name*. When a script's exports change, the Studio patches the open scenes and the files that reference the script:

| Change | Handling |
|---|---|
| A field added | nothing to write: sparse storage means it takes its default |
| A field removed | its stored values are dropped, with a Problems entry listing the scenes (reversible via the document's undo) |
| A field renamed | `@was("old_name") export new_name: T`: the migration engine rewrites stored values from `old_name` to `new_name` in every scene and data asset, **as one undoable project-stack group**; the `@was` stays until the Studio's *clean up* removes it once no stored data uses the old name |
| `int` to `float`, `T` to `T?`, `float` to `Vec3` splat | automatic widening (a table of safe conversions) |
| An enum variant renamed | `@was` on the variant |
| Anything else | `@migrate(from: N) fn migrate(old: Data) -> Self`, where `Data` is the closed typed enum of §3.3 (replaces v2's `any`), run per stored instance, pure and fuelled |

Each behaviour type has a **schema hash** stored with its instances in a scene's header, so the Studio knows which instances predate a change without comparing values. A schema it cannot reconcile is shown as a Problem with a diff, never applied silently.

### 8.4 Limits, stated

| Cannot hot reload | What happens |
|---|---|
| A changed *host* API signature | `ReloadMismatch` on the first use, the Problems list names the call |
| A behaviour changed to a component or the reverse | rejected with an explanation (it changes the ECS layout); needs a restart of the play session |
| A script component's layout change while entities exist | the Studio migrates stored scenes, and the running game offers *Restart* (a Bevy table layout cannot change under live entities) |
| Rust code | needs a rebuild; Gobo's reload is for Gobo |

## 9. Sandboxing, capabilities and trust tiers

The capability model is v2's: **nothing is ambient**, a module that was not granted **does not exist** at compile time, limits are exact, and a script can neither panic the host nor exhaust it. Gobo's addition is that **three tiers of trust exist side by side in the Studio**, with different grants:

| Tier | Where | Grants (modules) | Limits (defaults, all configurable) |
|---|---|---|---|
| **Project** | `assets/scripts/` | `game`, `prism`, `gobo::*`, the project's own modules | fuel 2M per frame for the whole VM and a per-hook budget; heap 128 MiB; call depth 256 |
| **Extension** | `extensions/` and packages | `studio`, `scene`, `gobo::*` (no filesystem, no network, no game world) | fuel 200k per hook (the UI must stay at 60 fps); heap 32 MiB |
| **Mod / third party** (later) | a package with a `gobo.toml` that **requests** capabilities | only what the package requests **and the user grants** (`game.spawn`, `game.ui`…) | fuel 100k per hook; heap 16 MiB; one VM per mod |

| Vector | Defence |
|---|---|
| API access | module grants; `use` of an ungranted module fails to compile |
| Runaway CPU | fuel per basic block and host call; a per-hook cap; a watchdog `InterruptHandle` from another thread; **exhaustion traps and faults the behaviour**, with the profile of what spent the fuel |
| Memory | one accounted allocator for **everything** (lists, maps, strings, JSON, frames) |
| Host stack | a stackless VM plus the iterative drop queue |
| Compiler DoS | limits on source size, nesting and inference fuel |
| Bytecode | untrusted code always enters as text; cached bytecode is verified |
| Panics | a trap unwinds VM frames only; the host never panics |

**What it does not do** (v2's threat model, unchanged): it does not mitigate microarchitectural side channels. For hostile code, run the VM in `wasm32` or a separate process; for the Studio's extension tier the realistic threat is a buggy script, not an attacker, and the limits above are sized for that.

## 10. Determinism, snapshots and tool mode

### 10.1 Deterministic mode (as v2, with the Studio's uses)

`Engine::builder().deterministic(true)`, `@deterministic` on a module, or `deterministic = ["game::sim"]` in `Prism.toml`: maps and sets iterate in insertion order; transcendental functions use software `libm`; the JIT runs without FMA; `f64` to `f32` is strict IEEE; host functions marked `#[nondeterministic]` are a **compile error** in a deterministic module; `rand` takes an explicit seed and `time` is simulation time. `vm.snapshot()` and `vm.restore()` are O(1) for COW data, with the epoch undo log for `class` and escaped closures (v2 §8).

**What the Studio does with it:**

| Use | How |
|---|---|
| **Checks and goldens** | a check runs the same scene to the same frames on every machine; a pixel diff means a real change |
| **Replay tests** | record inputs and the RNG seed, replay, assert on final state (Studio §2.7) |
| **Time travel in the debugger (later)** | snapshots at a ring of recent frames let the debugger step *back* to a previous frame's state |
| **Rollback netcode (much later)** | the original v2 motivation; no new work in the language |

A data asset's `validate` and a `@visible_if` expression are deterministic by construction.

### 10.2 `@tool`: scripts that run in the editor

Behaviours do not run in the Edit World by default (Studio §2.2). A behaviour marked `@tool` does, in the **editor VM** under the *Extension* tier's limits and with `Entity` handles into the Edit World. Examples: a path gizmo that draws a patrol path from `export patrol: [Vec3]`, a procedural fence that places posts along a spline while you edit it. `@tool` code must be deterministic and must not call host functions marked `#[runtime_only]` (audio, input, physics), which is a compile error. A tool behaviour that faults stops and shows a badge; it never stalls the editor.

## 11. Tooling

Tooling is not an add-on in Gobo: the Studio is the language's primary home, so the analysis engine is built **first** and the editor, the CLI and VS Code are all clients of it. v2 deferred the lossless syntax tree and incremental queries until the LSP needed them; **the Studio needs them from L1** (a formatter, rename, inline errors on every keystroke, and writing an export's default back into the source from the Details panel all need a tree that keeps every byte), so Gobo is built on a lossless concrete syntax tree from the start (§17).

### 11.1 The analysis engine and the LSP

`gobo-analysis` is a library: parse, resolve, type-check and answer queries **in process**. The Studio links it directly (no JSON-RPC, no second process, microsecond round trips); `gobo-lsp` is a thin wrapper that speaks the Language Server Protocol [L9] for VS Code, Zed and others, so the same engine serves both.

| Feature | Notes |
|---|---|
| Diagnostics as you type | parse errors with recovery (the tree is always produced), type errors, `may_yield` errors (*"`wait` in a hook that cannot suspend"*), capability errors (*"`studio` is not granted to project scripts"*), unused and shadowing lints; each has a code (`G0xxx`), a span, and where possible a **quick fix** |
| Completion | project symbols, host API from `.goboi`, **asset paths** inside `use asset "…"` and `Asset<T>` defaults, attribute names and their arguments, struct-literal fields, enum variants, query component types |
| Hover and signature help | types, `///` docs, units, and for an `export` the line *"Shown in Details as a slider 0 to 180 deg, group Motion"* |
| Go to definition, find usages, rename | across modules, `.goboi` files and (for `use asset`) the asset file; **rename an export** offers to add `@was` and patch scenes |
| Inlay hints | inferred types, parameter names, **`var` marks where a method call mutates** (§3.2), the `may_yield` effect of a call |
| Semantic tokens | incremental, using the protocol's result ids and deltas [L9]; colours match the Studio's design tokens |
| Code actions | add `export`, add `@range`, add `@was`, wrap in `race`, implement a trait, convert a `let` to `var` |
| Document symbols and folding | |
| The **type table** and the **schema** | `gobo schema file.gobo` and the in-process equivalent (§3.9) |

Incrementality: a query-based database per module with a content-hash cache (a `salsa`-style design is the default choice; the L1 spike decides whether a hand-rolled version is smaller). *Target: keystroke to diagnostics in 50 ms for a 2,000-line file.*

### 11.2 The formatter

`gobo fmt` has **no configuration** (one style, as `gofmt` and `rustfmt`'s defaults), works on the lossless tree (comments and blank lines are preserved), is **idempotent**, and is what the Studio runs on save. The Studio also uses the formatter's *edit* machinery to change a script from the Details panel (set an export's default, add `@was`) so the rest of the file does not move.

### 11.3 The debugger

The debugger speaks the **Debug Adapter Protocol** [L10] so the Studio's UI and VS Code are both clients. The VM lives in the **game process**, which makes the pause cheap and safe: a breakpoint freezes *the game's frame loop*, and the Studio, a separate process, stays responsive (Studio §2.2).

| Feature | How |
|---|---|
| Breakpoints (line, conditional, hit count, log points) | a breakpoint is a flag on a bytecode safe point; conditions are Gobo expressions compiled and run under fuel |
| Stepping: in, over, out | over a call that **suspends** (`wait`) steps to the line after it *when the task resumes*, not to the next frame's unrelated code |
| **Coroutines as threads** | each live task is a DAP *thread*: its name is `Shade.run` plus the entity; the **Threads** list shows the tasks of the selected behaviour, running or suspended, with *why* (`wait 1.2 s`, `wait_until`, `race: 2 branches`) |
| Call stack | frames of the task, with `race`/`all` parents shown as frames |
| Locals, watch and hover | from the debug info (§4.2): values formatted by type (`Vec3`, `Color` with a swatch, entities with their name); **watch expressions are evaluated in the paused VM under fuel** and cannot mutate (a mutating expression is refused) |
| Pause on trap | a trap pauses at the faulting instruction with the backtrace; *Resume behaviour* clears the fault |
| Data breakpoints on an `export` or `var` (later) | the VM's write barrier, only while a data breakpoint exists |
| Time travel (later) | with deterministic snapshots (§10.1) |

**Caveats stated plainly.** A breakpoint pauses the game process's *whole* frame loop (rendering and other systems included), as in any in-process debugger; Luau's native code generation shows the same trade (native execution is disabled for functions with breakpoints) [L11], and the Gobo JIT has the same rule: **a function with a breakpoint runs in the interpreter**. Hot reload while paused is refused (it would invalidate the paused frames); *edit-and-continue* is not proposed.

### 11.4 The REPL in the Studio console

The console is a REPL bound to a **VM you choose** (the Edit World's editor VM, or the running game's VM through `prism.script.eval`). Input is Gobo statements and expressions with the project's modules in scope; the result is printed with the debugger's value formatter.

```
gobo> entity("door_hall").get<Door>().locked
true
gobo> entity("door_hall").edit<Door>(|var d| d.locked = false)
gobo> :reload scripts/door.gobo
reloaded door.gobo · 3 behaviours · 0 tasks restarted · 4 ms
gobo> :query Shade where mood is Chasing
12 entities  [shade_3, shade_7, …]
```

Rules: evaluated under fuel and the VM's capability set (the REPL in a game VM has *project* tier; in the editor VM, *extension* tier); a REPL write to a running game is a **live patch** with the same *Keep* and *Discard* as any play-mode change (Studio §1.9); `:` commands are a small fixed set.

### 11.5 The test runner

```gobo
@test fn door_toggles() {
    let w = test::world()
    let door = w.spawn(Door { locked: false })
    door.trigger(Interacted {})
    w.step(1.0)                           // advance one second of simulation time
    assert(door.get<Door>().openness > 0.9, "the door should be open after a second")
}

@test fn locked_door_stays_shut() { … }
```

`gobo test` runs `@test` functions against a **mock host** (`test::world()`: an in-memory world with the ECS mapping, deterministic time, no GPU) and `prism test` (Studio §2.7) runs *checks* against the real headless game. Output: a table, a `--junit` file, a diff on failure. `@test` functions are `!may_yield` unless declared `@test coro`, which can `wait` in simulated time.

### 11.6 Other commands

`gobo check` (type-check a tree, no run), `gobo run` (a standalone script with a stub host, for the language's own use), `gobo doc` (HTML from `///`), `gobo schema`, `gobo fmt --check`, a profiler hook (a sampling callback per N fuel units, feeding the Studio profiler's flame view and `tracing`).

## 12. Agnostic layering and the crate layout

The rule: **the language core knows nothing about Bevy, Prism, or the Studio.** A CI check (`cargo tree` must show no `bevy*` or `prism*` in the core crates' dependency closure) enforces it. The layers add up like this:

```
 ┌─ Gobo (generic, usable by anyone) ───────────────────────────────────────────────────────────┐
 │ gobo-syntax    lexer · parser · lossless CST · spans · recovery                             │
 │ gobo-core      HIR · types · may_yield · IR · bytecode · verifier · VM · VmHeap · DropQueue │
 │ gobo-std       core · math · time · rand · json · log · text · tween/ease · test            │
 │ gobo-host      #[derive(Script)] · #[gobo::module] · Engine<Ctx> · CallCtx · Suspend · .goboi│
 │ gobo-analysis  queries · diagnostics · completion · type table · schema · rename · edit ops │
 │ gobo-lsp · gobo-fmt · gobo-dap · gobo-cli · gobo-jit (L6)                                    │
 └──────────────────────────────────────────────────────────────────────────────────────────────┘
        ▲  adds an opinion about Bevy                         ▲  adds an opinion about Prism
 ┌── bevy_gobo ─────────────────────────────┐        ┌── prism_gobo ─────────────────────────────┐
 │ GoboPlugin · GoboRuntime · script stage  │        │ host module `prism`: vfx, instances,      │
 │ Behaviour<T> · dynamic components ·      │        │ globals, gpu::read · `use asset` resolver │
 │ queries/systems · events/messages ·      │        │ over .mat.ron/.vfx.ron/.pgraph schemas ·  │
 │ resources · reflection bridge (.goboi) · │        │ the typed GPU event hook                  │
 │ `.gobo` asset loader · hot reload driver │        └───────────────────────────────────────────┘
 └──────────────────────────────────────────┘
        ▲  adds an opinion about the editor
 ┌── prism_studio_script (Studio-only) ─────────────────────────────────────────────────────────┐
 │ type table → Details · extension host (`studio`, `scene`, `command`, `validator`) · DAP       │
 │ client UI · REPL panel · test panel · reload-report toasts · `@tool` runner (editor VM)       │
 └──────────────────────────────────────────────────────────────────────────────────────────────┘
```

| Crate | Depends on | Published | Notes |
|---|---|---|---|
| `gobo-syntax` | nothing (a lossless-tree library) | yes | the one place a tree crate (`rowan` or hand-rolled) is chosen |
| `gobo-core` | `gobo-syntax` | yes | `#![forbid(unsafe_code)]` outside the VM's audited hot paths |
| `gobo-std` | `gobo-core` | yes | no `fs`, `net`, `env`, `process`, ever |
| `gobo-host` | `gobo-core`, `gobo-std` | yes | the Rust embedding API; usable in any Rust app |
| `gobo-analysis`, `gobo-lsp`, `gobo-fmt`, `gobo-dap`, `gobo-cli` | the above | yes | what makes the language pleasant everywhere, including without Bevy |
| `bevy_gobo` | `gobo-host`, `bevy` | with Prism | version-locked to a Bevy minor (decision D1) |
| `prism_gobo` | `bevy_gobo`, Prism runtime crates | with Prism | |
| `prism_studio_script` | the above, `prism_studio_core` | no | |

**Where it lives.** A `lang/gobo/` Cargo workspace inside the Prism repository (path dependencies, one set of beads, one gate), designed to be moved to its own repository without edits: the dependency rule above is what keeps that true. Publishing waits for L4 (Open question 16).

## 13. Performance targets

**These are targets, not measurements.** Nothing exists yet; L0 turns the first rows into numbers, and the harness (`script-bench-rs` for the classic benchmarks, a Prism-specific suite for the scenarios) runs in CI from L0, compared with Lua 5.4, Luau, Rhai, Rune and Roto as v2 planned.

| # | Scenario | Target | Why it should be reachable |
|---|---|---|---|
| B0 | `fib(30)`, `nbody`, `binary-trees` in the interpreter | at most 1.5× Lua 5.4 (go/no-go at 2×); `binary-trees` at most 1.3× | v2's split `prim` and `rc` slots, a contiguous stack, no per-call allocation, superinstructions |
| B1 | **10,000 behaviours** each running a small `on update` (move, a timer, one component read) | the whole script stage ≤ **1.0 ms** per frame on an M4-class laptop in the interpreter (1.5 ms with a mix of systems); ≤ 100 ns per behaviour | bulk dispatch over a dense arena; no per-call lookup; direct-pointer aliases for components |
| B2 | **A coroutine-heavy cutscene**: 5,000 live tasks, each `wait`ing and resuming a few times a second, with `race` and `all` nesting three deep | resume ≤ 150 ns; ≤ 256 bytes per suspended task plus its frames; a frame with 2,000 resumes ≤ 0.5 ms | stackless tasks are a small frame vector; a timer wheel for `wait` |
| B3 | **Hot reload** of a 5,000-line project with 1,000 live instances | ≤ 50 ms end to end, no dropped frame beyond one | compile at ≥ 200k lines/s (v2); slot-stable migration is a memcpy |
| B4 | host call and hook call overhead | `vm.call` with `value`/`handle` args ≤ 40 ns, no allocation; script to host ≤ 20 ns plus the function | v2 |
| B5 | empty VM; one extra behaviour instance | ≤ 32 KiB; ≤ 64 to 256 bytes per instance | v2 |
| B6 | **type-table extraction** for a 500-line script | ≤ 1 ms, no VM involved | it reads declarations |
| B7 | **LSP**: keystroke to diagnostics, 2,000 lines | ≤ 50 ms | incremental queries on a lossless tree |
| B8 | `snapshot()` and `restore()` of 10,000 behaviours | O(1) snapshot; restore proportional to what changed | COW plus the epoch log |
| B9 | **Studio load**: schema, type tables and `.goboi` for a 300-script project | ≤ 300 ms cold, ≤ 30 ms warm | a content-hash cache |
| B10 | the reflection bridge | ≤ 300 ns per reflective field access; derive path ≤ 15 ns | `bevy_reflect` is dynamic; the derive removes it from hot paths |

The risk is B1 under an **exclusive system**: if it misses, the answers are (in order) more work in `system`s instead of `behaviour`s, the `derive` fast path for hot components, a `@parallel` read-only system class, and only then the JIT (L6).

## 14. Comparison

A fair comparison, honest about maturity: the others exist and Gobo is a proposal. Cells say what each language *does* in the dimensions the Studio cares about; facts come from the sources at the end where cited, and from prior knowledge where not (flagged with †).

| | **Gobo** (proposal) | **GDScript** | **Luau** | **Verse** | **Rhai** | **Rune** | **Mun** |
|---|---|---|---|---|---|---|---|
| Typing | static, local inference; `pub` annotated | optional static types over a dynamic base [L6] | gradual: `nocheck`, `nonstrict`, `strict` modes [L12] | static, with an **effect system** (`transacts`, `decides`, …) [L7] | dynamic | dynamic | static |
| Execution | stackless register VM; Cranelift for `!may_yield` later | bytecode VM inside Godot † | bytecode VM plus optional **native codegen** [L11] | the Verse VM (Epic's) | AST interpreter | stack VM | **LLVM-compiled**, hot-swapped [L13] |
| Coroutines and concurrency | stackless tasks, **`race`/`all`/`spawn`**, owner-cancelled | `await` on signals and coroutines † | stackful coroutines | structured: `sync`, `race`, `rush`, `branch` † ; failure contexts with rollback [L7] | none native | generators and async | none |
| Hot reload | **state-preserving**, `@was`, a typed report, per-coroutine policy | scripts reload keeping exports † | not a language feature; Studio live-edits scripts | edit and republish in UEFN † | recompile the AST | recompile | **the design goal**; struct memory migrated [L13] |
| Editor introspection of fields | **a compiled type table** with ranges, units, groups, conditions, asset filters | `@export*` annotations, groups, ranges, suffix, enums, flags [L6] | Roblox *Attributes* and instance properties (an engine feature, not language) † | `@editable` in UEFN's Details † | none (dynamic) | none | none |
| Debugger | **DAP, coroutines as threads**, watch under fuel | in-editor debugger † | Roblox Studio breakpoints; native code off for functions with breakpoints [L11] | in UEFN † | basic hooks | none standard | none standard |
| Determinism and snapshots | deterministic mode, O(1) COW snapshots | no | no | transactional memory *rolls back* effects [L7]; not a replay story | no | no | no |
| Sandbox | capabilities as modules, exact fuel, accounted heap, trust tiers | none (trusted code) | built in, "not formally proven" [L11] | per UEFN | ops, depth, size limits | partial | none |
| Rust embedding | `derive`, `#[gobo::module]`, **schema-generated bindings from Bevy reflection** | n/a (Godot) | via `mlua` (a C++ dependency) † | n/a (Epic only) | excellent, `register_fn` | good, macros | via a runtime crate |
| ECS fit | **first-class**: `behaviour`, `system`, `event`, queries | node-and-signal | instance tree (Roblox) | Fortnite's own | none | none | none |
| Maturity | **a proposal** | mature | very mature | young, closed | mature | mature | stalled: no activity found after mid-2025 [L13] |

**What the table says.** Gobo's claim is *not* raw speed or breadth; it is that **no existing embeddable language is designed around an editor**: introspectable exports, state-preserving reload, coroutine-aware debugging and a schema that comes from Bevy's own reflection. Roto is the closest in spirit on the Rust side (static, compiled, typed against the host) and has no coroutines and no editor story [L14]; Koto and Rhai are pleasant and dynamic [L15]. If the Studio did not exist, Gobo would not be worth building (Ferrule v0.1's own honest question 4). **If the author decides the language is too much scope, the fallback is Rhai or Luau (mlua) for behaviours and the type table done by hand as attribute comments**, at a real cost in editor fidelity (§16 question 17).

## 15. Roadmap

Sessions **L0 to L6**, sized like the Studio's (S = a day, M = two to three, L = four to six), run by one agent at a time with a gate, as in Prism. The ordering is driven by **what the Studio can use first**.

| Session | Content | Gate | Depends on | Size |
|---|---|---|---|---|
| **L0 Risk spike** | v2's Phase 0 plus the Studio's questions: a parser and checker for a subset (`int`, `float`, `bool`, `Vec3`, `struct`, `if`, `while`, `fn`), the split-slot (`prim` and `rc`) VM with a verifier, both dispatch strategies, `#[gobo::module]` minimal; **the lossless-tree decision** (a prototype of `rowan` against a hand-rolled one); **a Bevy spike**: 10,000 behaviours in a dense arena called in bulk from an exclusive system; the reflection bridge's per-access cost | `fib(30)` and `nbody` ≤ 2× Lua 5.4, host call < 80 ns, B1 and B10 measured; every spike GO, GO-with-changes or NO-GO in `docs/language-spikes.md` | none (parallel to Studio S0) | L |
| **L1 "Gobo Lite"** (the smallest useful core) | the full expression language and type system (structs, enums, `match`, `Option`, `Result`, closures, collections with COW, shape-monomorphized generics, traits); **`export` plus the attribute vocabulary and the type table**; **`data` and `validate` and `Problem`**; the exported value grammar with RON read and write; fuel, limits, traps; `gobo-host` with the four crossing modes; the lossless CST and the formatter; `gobo check`, `schema`, `fmt`, `repl` | the Studio's **S9 can define a `data` type in Gobo and see Details**; validators run on save; the console hosts a REPL | L0 | L |
| **L2 Behaviours, ECS, hot reload** | `behaviour` with hooks, the instance arena and bulk dispatch, `component`, `system`, `event`, `message`, `resource`, `bevy_gobo` (script stage, dynamic components, `.goboi` from the schema, the `.gobo` asset loader), sparse serialization to scenes with `Entity` references, **hot reload with state, `@was`, `@migrate`, the reload report**, `use asset` and `entity.instance<M>()` from `prism_gobo` | B1 ≤ 1.0 ms for 10,000; a door behaviour edited live while a scene plays; a rename migrates a scene | L1, Studio S8 | L |
| **L3 Coroutines and tasks** | `coro fn`, `may_yield` inference, `Suspend<Reason, Resume>`, tasks with owners, `race`/`all`/`spawn`/`defer`, cancellation, the `@reload` policies, `wait`/`yield_frame`/`wait_until`, `gobo::tween`, `vfx_event` and `gpu::read` suspension from `prism_gobo` | B2; the `Shade` of §3.8 runs and survives a reload; despawn cancels its tasks | L2 | L |
| **L4a Editor intelligence** | `gobo-analysis` queries, `gobo-lsp`, completion from `.goboi` and assets, rename with `@was`, code actions, inlay hints, incremental semantic tokens | B7; Studio S11's script editor works | L1, L2 | M |
| **L4b Debugger, REPL, tests** | `gobo-dap` (breakpoints, stepping, **coroutines as threads**, locals, watch under fuel, pause on trap), the REPL against a running VM, `@test` and the mock host, `gobo test` | a breakpoint inside `Shade.chase` shows the suspended tasks and locals | L3, L4a | L |
| **L5 Determinism, snapshots, tools, extensions** | the deterministic mode with `libm`, `snapshot`/`restore` with the epoch log, `@tool`, trust tiers and the capability grants, the extension host's language side (`extension`, `command`, `validator`, `studio::edit` transactions) | a check reproduces a golden bit-for-bit across two machines; an extension edits a scene with one undo step | L3 | M |
| **L6 Performance and reach** (as needed) | Cranelift JIT for `!may_yield` functions with differential testing, `class` and `weak` with the cycle detector, AOT to Rust, wasm packaging for mods, `@parallel` read-only systems, publication of the crates | B0 at 0.3 to 0.6× Lua with the JIT; `cargo-fuzz` clean | L5 | L (each) |

**The Studio meets Gobo at three points**: L1 serves the Studio **before** it has behaviours (data assets with Gobo schemas, validators, the console REPL, the first extensions), so the Studio MVP (S0 to S7) does not wait for the language; L2 and L4a serve **S11**; L3 and L4b serve **S12**. The language track can pause after L1 without stopping the Studio, and the Studio can pause without stopping the language: the two are coupled through the type table and `bevy_gobo`, nothing else.

**Cut order**, last first: L6, then L5's trust tiers (keep determinism), L4b's data breakpoints and time travel, L3's `@reload(abort)`. **Never cut:** L0, L1, L2, the type table, `@was`.

## 16. Open questions for the author

1. **Name: Gobo or Spectra?** **Recommended:** **Gobo**. Spectra fits the theme slightly better (the Prism site already says *Spectrum*), but `spectra`, `spectra-core` and `spectra-cli` are taken, one by an active unrelated project, and an academic language of that name exists; Gobo's whole crate family is free and the one collision is a niche Eiffel toolkit. Decide before L1: the cost of renaming grows with every published example.
2. **File extension `.gobo`?** **Recommended:** yes. `.gb` collides with Game Boy ROMs and `.go` with Go. The Studio registers the association.
3. **Lossless syntax tree from L1, and which?** **Recommended:** yes (the formatter, the LSP, rename and Details-to-source writes all need it), using `rowan` unless L0's prototype shows a hand-rolled green tree is clearly smaller; `salsa` only if L4a profiling asks for it.
4. **`behaviour` as a keyword, or v2's `@export struct` plus `impl`?** **Recommended:** the keyword. It names the concept the Studio is built on, makes `self.entity` implicit, and lets the compiler check hooks. `struct` and `impl` remain for plain data and methods.
5. **Hook syntax: `on update(dt)` or `fn on_update(…)`?** **Recommended:** `on update(dt)`. It reads as a declaration of *when*, the host defines the available hooks and their `!may_yield` flags in `.goboi`, and the LSP completes them.
6. **Should script `component`s be plain-data only?** **Recommended:** yes for L2 to L5 (numbers, vectors, colours, payload-free enums, `Entity`, `Asset<T>`): it lets Rust systems query them, makes the inout alias a direct pointer, and avoids drop glue tied to the VM's lifetime. Strings and lists live in behaviours. Relax in L6 if Halflight needs it.
7. **Where do exports live: in the VM's arena or mirrored in ECS components?** **Recommended:** the arena (authoritative). One copy, cache-friendly bulk dispatch, the editor reads and writes through the type table. A Rust system that needs the data uses a `component`.
8. **Run script systems in an exclusive system?** **Recommended:** yes for the first versions: simple, deterministic and exact; B1's budget is the check, with `@parallel` read-only systems as the next step.
9. **Ship `use asset` (asset-derived types) in L2?** **Recommended:** yes. It is the feature that makes Gobo worth using with Prism (typed `instance`, `Params` and events), it is cheap given the Studio's asset schemas, and it records dependencies for free.
10. **Reflection bridge, derive, or both?** **Recommended:** both: the schema bridge so every reflected type works with no Rust change, the derive as the explicit fast path for hot components (§5.2).
11. **What happens to endless coroutines on hot reload?** **Recommended:** `@reload(restart)` is the default for a behaviour's `run`, `@reload(finish)` for everything else, `abort` opt-in, with the policy in the reload report (§8.2). Otherwise an AI loop cannot be edited live.
12. **Typed units (`Meters`, `Seconds`) or `@unit` metadata?** **Recommended:** metadata only. Typed units tax every API and bridge for a gain the type table already delivers to the designer.
13. **Keep `var` at the call site for `inout` free functions (v2's open question 3)?** **Recommended:** yes, for free functions only; methods use `var self` with an LSP inlay hint instead of a call-site marker.
14. **When does `class` (reference types with `weak`) arrive?** **Recommended:** L6, only if Halflight needs shared mutable identity that entities, handles and `state` cannot express. v2 estimated that 95% of scripts never need it.
15. **A reactive `bind` syntax for UI?** **Recommended:** no. `on change(…)` plus ordinary code (§6.6) is one way to do it and uses Bevy change detection; a second mechanism would have to be taught, debugged and kept deterministic.
16. **Where does the language live, and when is it published?** **Recommended:** `lang/gobo/` in the Prism repository with the zero-dependency rule enforced by CI, extractable without edits, published after L4 together with `bevy_gobo` and `prism_gobo`.
17. **Is the language worth its scope, or should behaviours use Rhai or Luau?** **Recommended:** build L0 and L1 (about two sessions of risk and a small core with real Studio uses) and decide at the L2 gate with measurements in hand: if B1 and the type-table work are not clearly better than `mlua` plus attribute comments, stop and adopt the fallback. This is Ferrule v0.1's own honest question, asked at the point where the answer is cheap.
18. **JIT: when and whether?** **Recommended:** after L5 and only if B1 or B2 miss their targets in the interpreter; Cranelift on desktop for `!may_yield` functions only, so the interpreter stays the portable and debuggable tier.
19. **Mods: hostile code?** **Recommended:** no promise inside the VM beyond v2's threat model; hostile mods run as `wasm32` or in a separate process. The Studio's extension tier is sized for buggy scripts, not attackers.
20. **A package manager?** **Recommended:** none. `gobo.toml` declares capabilities and path or git dependencies; the host is the ecosystem (v2 non-goal kept).
21. **Standard library scope?** **Recommended:** `core`, `math`, `time`, `rand`, `json`, `log`, `text`, `tween` and `ease`, `test`; **never** `fs`, `net`, `env`, `process`. A host that wants them writes the module and decides the policy (v2).
22. **Localization and `tr("key")`?** **Recommended:** later, with the Studio's localization editor. Nothing in the core blocks it.
23. **License?** **Recommended:** MIT OR Apache-2.0, as Prism (D7), so the language can be embedded by anyone.
24. **Integer overflow and division by zero: trap or wrap?** **Recommended:** trap (v2's decision), with explicit `wrapping_add` for hashes; a silent wrap is a worse bug for designers than a clear trap with a line number.

## 17. What changed from Ferrule v2, and why

| Change | v2 | Gobo | Why (the Studio's reason) |
|---|---|---|---|
| **Name** | Ferrule (`.fe`) | **Gobo** (`.gobo`) | theme; Ferrule is a metalwork word that says nothing about light |
| **Lossless CST from the start** | AST first; `rowan` and `salsa` deferred until the LSP needs them | CST from L1 | formatter, rename, inline errors and Details-to-source writes are core Studio features, not later add-ons |
| **`behaviour`, `component`, `system`, `event`, `message`, `resource`, `data`, `extension`, `validate`** | `@export struct` plus `impl` with conventional function names, an explicit `entity` parameter on every hook, no ECS vocabulary | first-class items with host-declared hooks | the Studio attaches behaviours and generates UI from them; ECS mapping was missing |
| **The type table and the attribute vocabulary** | `.fei` for *host API* only | a compiled table of every exported field with ranges, units, groups, conditions, asset filters | Details is generated from it |
| **The exported value grammar and sparse storage** | unspecified | a fixed RON mapping; only non-default fields stored | scenes, overrides and prefab variants all depend on it |
| **Schema evolution** | `@migrate` over `any` | `@was`, automatic widening, `@migrate` over a typed `Data` enum, a schema hash per stored instance | a script edit must not lose a level; `any` was too loose for an editor |
| **Coroutines across reload** | finish on old code, or abort | explicit `@reload(restart)`, `@reload(finish)` or `@reload(abort)` per coroutine, `restart` the default for `run`, a typed **reload report** | an endless AI loop could not be edited live |
| **Task ownership and structured concurrency** | tasks with `Suspend`; no ownership | owners, `race`/`all`/`spawn`/`defer`, cancellation at safe points, despawn cancels | no zombie tasks; cutscenes and AI compose |
| **Behaviour lifecycle tied to ECS** | silent on despawn | `on_remove` drops instances and cancels tasks | deterministic cleanup |
| **Inout aliases for query and resource access; POD-only script components** | `var` parameters only | non-escaping `var` aliases over component storage | zero-copy ECS access without exposing lifetimes |
| **Exports authoritative in a VM arena; bulk hook dispatch; per-behaviour fuel** | one `vm.call` per instance | dense arenas and `call_hook_batch` | the 10,000-behaviour budget; precise blame in the profiler |
| **Host types from reflection** | derive-generated `.fei` only | `.goboi` from the schema **plus** the derive fast path | the Studio already has the schema; Rust components work in the LSP with no Rust change |
| **`use asset`** | none | asset-derived types checked at load | typed `#[instance]`, VFX params and GPU events |
| **`Color`, `Curve`, `Gradient`, `animate`/`ease`** | `Color` listed, no HDR rule, no curves | linear HDR `Color`, `Curve`, `Gradient`, `gobo::tween` | Prism's materials, VFX and the Details control set |
| **Trust tiers and `@tool`** | one capability model | project, extension and mod tiers; tool behaviours in the editor VM | the Studio runs three kinds of script side by side |
| **Debugger specified** | "DAP, later" | DAP with coroutines as threads, watch under fuel, pause freezing the game process only | the Studio's debugger is the language's face |
| **Process model assumed** | not discussed | the VM lives in the game process; a second VM lives in the Studio | the Studio's separate-process play model |
| **v2's open items closed** | dispatch strategy, `var` at call sites, `class` timing, the JIT order | L0 measures dispatch; `var` kept for free functions only; `class` at L6; the JIT after L5 and only if B1 or B2 miss | v2 §11 |
| **Scope order** | Phase 0, v1, v1.5, v2 | L0 to L6 with the smallest useful core (L1) first | the Studio MVP can use L1 and must not wait for L2 to L5 |

Kept unchanged: everything in §2.

## 18. Cross-check with the Studio proposal

### 18.1 Every Studio concept the language serves

| Studio concept ([studio-proposal.md](../../prism-studio/docs/studio-proposal.md)) | Gobo's answer | § |
|---|---|---|
| Behaviour attaches to an entity (§1.6) | the `behaviour` item, `Behaviour<T>` component, `on_add`/`on_remove` lifecycle | 3.1, 6.2, 6.5 |
| Details generated from a script; the exported-fields preview (§3.10, mockup) | the type table and the attribute vocabulary | 3.9 |
| Instances override exported fields; patches address `Behaviour.field` (§1.4) | `export` values are plain, named, sparse; `@sealed` | 3.9, 3.10 |
| Scene files store exported state (§1.5) | the exported value grammar | 3.10 |
| Prefab-instance entity references | `Entity` exports as `Ref("path")`, resolved inside the instance | 3.10, 6.5 |
| A script edit must not lose scene data | `@was`, widening, `@migrate` on `Data`, schema hash | 8.3 |
| Hot reload while playing (§2.1) | state-preserving reload, the reload report | 8.1 |
| Edit an endless AI loop live | `@reload(restart)` default for `run` | 8.2 |
| Play in a separate process (§2.2) | the VM in the game process, a second VM in the Studio | 6.1, 11.3, 12 |
| Editor ↔ game protocol: `prism.script.reload`, `prism.script.eval` (§2.3) | the reload API, the REPL | 8.1, 11.4 |
| Debugger with a breakpoint inside a coroutine (§3.10) | DAP, coroutines as threads, debug info | 11.3, 4.2 |
| Editor extensions, commands, validators (§4.4) | `extension`, `command`, `validator`, `studio::edit` | 3.6, 9 |
| Data assets with validation (§1.7) | `data` types and `validate` | 3.7 |
| Instance params map to `#[instance]` and `GpuInstances` (§1.4.1) | `use asset`, `entity.instance<M>()` | 7.1, 7.2 |
| Prism: `Vfx` params, GPU events, compute readback, globals | the `prism` module | 7.3 |
| Tests, checks, goldens, replays (§2.7) | `@test`, the mock host, deterministic mode | 10.1, 11.5 |
| A safe mod story; an editor that stays alive (§4.5, §0 S8) | capabilities, trust tiers, fuel, traps that fault one behaviour | 9, 3.5 |
| Script systems and Rust systems together | the script stage and `ScriptSet` ordering | 6.1 |
| Undo across assets (§2.4) | `studio::edit` rolls back on `Err` | 3.6 |

### 18.2 Every Gobo feature, and the Studio need behind it

A feature with no Studio consumer would be a candidate to cut; the table finds none, and marks the ones whose consumer is *later*.

| Gobo feature | Studio consumer |
|---|---|
| `export`, attributes, the type table | Details, preview, overrides |
| `var` state preserved across reload | live editing |
| `data`, `validate` | data assets, Problems, CI |
| `behaviour`, hooks, bulk dispatch | gameplay scripts, B1 |
| `component`, `system`, `query` | crowd logic, Rust interop |
| `event`, `message`, `resource` | gameplay messaging; Bevy fit |
| coroutines, `race`/`all`/`spawn`/`defer` | AI, cutscenes (Halflight's boss intro) |
| `use asset`, `instance<M>()`, `vfx::play`, `vfx_event`, `gpu::read` | Prism integration |
| `Color`, `Curve`, `Gradient` | Details controls, materials, VFX |
| `extension`, `command`, `validator`, `studio::edit` | the extension API |
| `@tool` | path gizmos, procedural editing (later) |
| deterministic mode, `snapshot` | checks, goldens, replays; netcode (much later) |
| capabilities, trust tiers | extensions, mods |
| DAP, REPL, `@test`, `gobo fmt`, the LSP | the script editor, console, Test panel |
| `class`, JIT, AOT (L6) | **only if** B1 or B2 or Halflight demand them: the explicitly conditional items |

## Research notes and sources

**How this was researched.** Pages were read through web search on 2026-12-06 (summaries, not always full-page reads); crates.io names were checked through its API the same day. Where a claim is **not** backed by a source below it is marked † in the comparison table or described as prior knowledge. Ferrule facts come from the three Ferrule documents; Prism facts from the repository.

- **[L1]** crates.io: `facet` (reflection for Rust, 0.50.0-rc.7, August 2026), `refract`, `lumen`, `quartz`, `hue`, `spectra`, `spectra-core`, `spectra-cli`, `gobo*`, `bevy_gobo` and the other names of §1, queried through <https://crates.io/api/v1/crates/NAME> on 2026-12-06.
- **[L2]** Lumen, the Erlang and Elixir compiler to WebAssembly (DockYard), and its successor Firefly. <https://github.com/bitwalker/lumen>
- **[L3]** Quartz, an imperative synchronous language (Schneider, Kaiserslautern). <https://liacs.leidenuniv.nl/~stefanovtp/courses/ES/papers/Ch2_Quartz.pdf>
- **[L4]** Spectra, a specification language for reactive systems (Maoz and Ringert). <https://link.springer.com/article/10.1007/s10270-021-00868-z>
- **[L5]** Gobo Eiffel, tools and libraries for Eiffel (release 26.03). <https://gobo-eiffel.github.io/gobo/>
- **[L6]** GDScript exported properties: `@export`, `@export_range` (step, `or_less`, `suffix`, `radians_as_degrees`), `@export_group`, `@export_subgroup`, `@export_category`, `@export_enum`, `@export_flags`, `@export_multiline`, `@export_file`, `@export_custom`. <https://docs.godotengine.org/en/4.6/tutorials/scripting/gdscript/gdscript_exports.html>
- **[L7]** Verse: failure contexts, speculative execution and rollback, effect specifiers (`transacts`); Verse's transactional memory semantics and AutoRTFM. <https://dev.epicgames.com/documentation/en-us/uefn/failure-in-verse> · <https://www.unrealengine.com/tech-blog/bringing-verse-transactional-memory-semantics-to-c>
- **[L8]** `bevy_mod_scripting` (Lua and Rhai, bindings generated per Bevy release and pinned to the patch) and `bevy_scriptum`. <https://github.com/makspll/bevy_mod_scripting> · <https://docs.rs/crate/bevy_scriptum/0.11.0/source/README.md>
- **[L9]** The Language Server Protocol 3.17, including incremental semantic tokens. <https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/>
- **[L10]** The Debug Adapter Protocol. <https://microsoft.github.io/debug-adapter-protocol/> (prior knowledge of the specification; not re-fetched in this session)
- **[L11]** Luau: native code generation (breakpoints disable native execution for a function; `@native`), and the sandbox page ("not formally proven"). <https://create.roblox.com/docs/luau/native-code-gen> · <https://luau.org/sandbox>
- **[L12]** Luau type checking modes. <https://create.roblox.com/docs/luau/type-checking>
- **[L13]** Mun: a Rust-hosted language built around hot reloading; the repository shows no activity found after May 2025 (latest `mun_runtime` 0.4.0, March 2025). <https://github.com/mun-lang/mun>
- **[L14]** Roto (NLnet Labs): statically typed, JIT-compiled, embedded in Rust; "One year of Roto" (May 2026, v0.11.0); v0.12.0 followed. <https://blog.nlnetlabs.nl/one-year-of-roto-the-compiled-scripting-language-for-rust>
- **[L15]** Koto: a Rust-native embeddable language (0.16.1). <https://github.com/koto-lang/koto>
- Ferrule: [v0.1](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-proposta.md), [the review](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-review-v1.md), [v2](file:///Users/diogoleite/.t3/scratch/2026-12-02-eu-queria-pensar-em-uma-0ee118b3/ferrule-proposta-v2.md). Also from prior knowledge, not re-verified: Rhai, Rune, Wren, Squirrel, AngelScript, Piccolo, Gleam and Inko (ideas only), UnrealScript, Verse's `sync`/`rush`/`branch`, GDScript's `await`, Roblox Attributes, UEFN's `@editable`.

## Deviations (L0)

Findings of the L0 risk spike ([language-spikes.md](language-spikes.md), 2026-12-06) that change or sharpen this document. Nothing is NO-GO; the roadmap, the requirements R1 to R13 and the performance targets stand.

| Where | The proposal said | L0 found, and the design now is | Why (measured) |
|---|---|---|---|
| §4.1, Ferrule v2 §4.1 | one contiguous `Vec<u64>` of slots, each frame split into a `prim` range and an `rc` range | **two parallel stacks**: a prim stack and an rc stack, a frame owns a range of each; prim arguments are built in place at the top of the caller's prim frame, rc arguments go to a small outgoing area that is the callee's rc frame start; **every rc slot outside a live frame is zero** | a callee's `prim_end` is unknown when the caller is compiled, so a single `[prim\|rc]` frame cannot receive rc arguments in place. Kept: numeric functions never touch the rc stack (no zeroing, no sweep), the verifier keeps the two files apart. Consequence for §4.3 (L3): a task owns a *pair* of stack segments |
| §4.1, §13 B5 | stacks "grow on demand" (v2) but a fixed region is implied | stacks **start small (4.5 KiB) and double up to limits**; the first prototype `calloc`ed 8 MiB and idle VMs measured 7.8 MiB resident each on macOS | B5 (<= 32 KiB) is met only with growth: **6.6 KiB** per idle VM. Cached stack pointers must be refreshed after a call that grows a stack |
| §4.1 "Dispatch is decided by measurement" | build both, keep the faster | **keep both**: function-pointer tail-call (threaded) dispatch is the release default, `loop { match }` the fallback and portable reference; selecting threaded in a debug build falls back to match | threaded is 17 to 29% faster on calls and numeric loops (`fib(30)` 17.4 ms against 22.0 ms; Lua 5.4 22.1 ms). It relies on LLVM sibling calls (not guaranteed): a release test runs 50 M iterations, and **x86_64 must be measured in L1's CI**. `become` replaces the reliance when it stabilizes. Closure-compilation dispatch was not tried |
| §4.1 fuel | "fuel decremented per basic block and per host call" | fuel is charged **per call and per backward jump**; straight-line code is free | enough to bound every loop and recursion; cheap (one decrement on taken back-edges). It is an *approximate* time measure: the profiler and per-behaviour blame (§4.2) need per-loop weights, an L2 task |
| §11, §12, open question 3, §17 | a lossless CST from L1, **`rowan` unless a hand-rolled tree is clearly smaller** | **hand-roll a flat lossless tree** (one preorder array of entries, `Copy` cursors, text sliced from the owned source) behind an event-based parser and a `TreeSink`; keep a `rowan` sink in a spike or test crate for differential testing and as a one-day fallback. `gobo-syntax` stays dependency-free | against rowan 0.16: parse+build 2.2 to 2.7x faster, walks 16 to 18x, point queries 60 to 240x, no dependency, `Send + Sync`; **but 2x the memory** (21 against 10.5 B per source byte, fixable) and no cheap edit (a re-parse of 2,000 lines is 0.24 ms against a 6 µs rowan splice; both are far under B7's 50 ms, and edits are text edits followed by a re-parse). The criterion that decides is capability, not size; revisit only if L4a needs persistent or mutable trees |
| §12 crate layout | `gobo-core` (HIR, types, IR, bytecode, VM), `gobo-host` with `#[gobo::module]` | L0 has `gobo-syntax`, `gobo-core` (checker, HIR, bytecode, compiler, verifier, VM), `gobo-host-macros`, `gobo-host`; the macro is **`#[gobo_host::module]`** until the `gobo` facade crate exists; the VM core is non-generic over the context (`*mut ()` at the boundary, typed `Engine<C>`/`Runtime<C>` above it) | keeps the dispatch tables static and the core free of generics; the safe typed API is where the context type is enforced |
| §5.1, §5.3 | `#[gobo::module(name = "game", ...)]` with namespaces | L0 records `name` but every host function is a global name; fallible host functions (`Result<T, _>`) trap with `Trap::Host` and **no payload** | L1 needs module namespaces, `use`, an error channel and string/`data` crossing |
| §3.4, §6.3 | `var` aliases over component storage | L0 implements `var` parameters as **copy-in/copy-out**, only for functions returning `()`; `call_batch` copies each behaviour instance into the frame and back | the floor is 3.6 ns per instance at 6 slots, linear in size; fine for B1 (5.7 ns measured against 100 ns), but L2 should evaluate running hooks in place on the arena slot before behaviours get large |
| §4.2 bulk hook dispatch | `call_batch` avoids per-call setup | bulk saves 3 to 4 ns per behaviour over one VM entry each (5.7 against 8.9 ns) | the entry is cheap; the API stays (it also fixes the order and the fuel accounting), but it is not what makes B1 pass |
| §3.2 syntax | statements end at newlines, continuation after an operator | made precise: an operator or `.` at the **end** of a line continues the expression; at the **start** of the next line it does not; `else` may begin the next line; a trailing `;` discards a block's value; `if` without `else` and `while` bodies must have type `()`; no implicit `int` to `float` except for integer **literals** where a `float` is expected | what the parser and checker needed to be unambiguous and what error messages teach |

**Not changed, now measured:** B0 (`fib` 0.79 to 1.02x Lua 5.4, `nbody` 0.20 to 0.72x; `binary-trees` still unmeasured), B1 (5.7 ns and 0.057 ms per 10,000 behaviours in the VM; 0.073 to 0.211 ms in a Bevy 0.20.1 exclusive system including host calls into the `World`), B4 (10 ns Rust to Gobo, a few ns Gobo to Rust), B10 (5.9 ns prepared reflective read, 1.9 ns derive path), B7 and B6 as proxies. The risks still open after L0 are heap objects and `binary-trees` (L1), coroutines and B2 (L3), and the Luau/Rhai comparison before the L2 decision gate.

## Deviations (L1)

Findings of the L1 session ([language-l1.md](language-l1.md), 2026-12-06) that change or sharpen this document. The gate (`binary-trees` at most 1.3x Lua 5.4) is **met at 0.60 to 0.63x**; the roadmap, R1 to R13 and the targets stand.

| Where | The proposal said | L1 found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §2, §4.1, Ferrule v2 §4.1 | "layout-shape monomorphization": shapes by (prim, rc) counts, `NonNull<ObjHeader>` in a mixed frame | **Three shapes only**: `Prim(n)`, `Rc` (one pointer) and `Unit`; a type is never both, so a register is a prim register or an rc register. A struct with an rc field, or in a cycle through `T?` or `[T]`, is a **heap object** (one rc slot); every other struct is flat. `T?` of an rc type is the pointer itself (null is `none`); `T?` of a prim type is a tag slot plus the payload | keeps the two-stack design and the small verifier; `binary-trees` 0.60 to 0.63x Lua with one 32-byte allocation per node |
| §3.4, §4 `DropQueue` | an iterative drop queue | an **intrusive worklist through the object header's `link` word** (header 16 bytes: count, kind and layout, link), no queue allocation | dropping 1,000,000 nodes on a 512 KiB native stack (test); the link word costs nothing because the allocator rounds a two-pointer node to 32 bytes anyway |
| §3.4 l-value paths | "l-value path lowering for `grid[0].push(99)`" | **take/put chains**: make the container unique, move the child out of its slot, mutate, move it back; every step is an explicit op (`RcUnique`, `ObjTake`, `ListTake`, `ObjSet*`, `ListSet*`, `ObjPut`, `ListPutR`). Heap ops validate kind, null and index at run time | counts stay at one along the path, nothing is copied twice, and a bytecode bug is `Trap::BadObject`, not undefined behaviour |
| §3.3 collections | `[T]` unboxed for prim-shaped `T` | lists carry a **stride** in the header: `[int]` is one word per element, `[Vec3]` and lists of flat structs are `stride` words per element, `[T]` of an rc type is a list of pointers | `[Vec3]` is the patrol path of the proposal's own example |
| §3.3 `string` | 1 rc slot | confirmed: an immutable refcounted object, literals in a per-VM pool, `+`, `==`, `len()` and `"{interpolation}"` | |
| §3.9 type table | produced by the compiler from declarations | `schema::type_table` checks **declarations only** (bodies skipped) and returns plain Rust structs plus RON and JSON text, versioned (`FORMAT_VERSION = 1`); attributes of functions (`@menu`, `@shortcut`, `@test`) are listed in the same table | the table survives a half-written function (test) |
| §3.9 attributes | the full vocabulary | implemented and checked: `range`, `unit`, `tooltip`, `group`, `subgroup`, `header`, `spacer`, `readonly`, `hidden`, `advanced`, `asset_filter`, `color`, `multiline`, `file`, `sealed`, `was`; **`visible_if`, `enabled_if`, `on_edit`, `enum_names` are kept as source text** (the condition tree is open) | scope: bead `.29` |
| §3.10 value grammar | a fixed RON mapping, sparse | implemented for `bool`, `int`, `float`, `string`, `Vec2/3/4`, `Quat` (tuple form), `Color` (`Rgba`, `Srgb` on read), `[T]`, `T?`, structs, data, `Asset<K>` (a path); `@range` clamps on **load**; **not** `Map`, `enum`, `Entity`, `Curve`, `Gradient`, the Euler form of `Quat` | `.25` and `.29` |
| §3.1, §3.7 `Problem` and `validate` | `Problem::warn("..", at: "x")`, named arguments, `Type::fn` paths | `validate T(self) -> [Problem]`, with `Problem { severity, message, at }`, `warn(message, at)` and `error(message, at)` as **prelude functions** (no named arguments or `::` paths yet) | the prelude is Gobo source compiled with every module; its names are reserved |
| §3.3 `Vec2`, `Vec4`, `Quat`, `Color` | packed `f32` value types | **prelude structs of floats** (reported to the editor as builtin types); the packed representation is open | `.29` |
| §3.3 `export` on `struct` | `export` is a field modifier | **`export` is only allowed in `data` types** (`E0160`); `struct` and `data` fields may have constant defaults, and a struct literal may omit fields that have defaults | `data` is the Studio's edited type; plain structs are values |
| §5 host binding | four crossing modes, strings and `data` | **whole values cross script calls** (`Vm::call_values`: structs, strings, lists, options, `data`); host functions still take and return prim values only; namespaces, handle/resource modes, error payloads and `CallCtx` are open | bead `.28` |
| §3.2 evaluation order | not stated | **operands are evaluated left to right**: `x + { x = 5; x }` reads the old `x`; the compiler copies a local used as the left operand when the right operand may change it | found by the L0 follow-up; test `operands_are_evaluated_left_to_right...` |
| §9 compiler DoS | limits on nesting | nesting limit **128 to 64** (parser `MAX_DEPTH`), also applied to types and `?` chains (16); source files are limited to 4 MiB; debug builds hold the limit on 8 MiB, release on 1 MiB | five fuzz findings, language-l1.md §7 |
| §11, §12, Deviations (L0) lossless tree | hand-rolled flat tree, a rowan sink in a spike | **kept and promoted**: 12-byte entries (8.5 B per source byte including the source), exact-capacity builder, `TextEdit`, a trivia policy (own-line comments lead the next item, same-line comments trail theirs), the typed layer for the Details write-back, and a **rowan differential test** over a corpus including broken files | the swap seam is exercised on every `cargo test` in `spikes/lossless-tree` |
| §12 crate layout | `gobo-analysis` owns the type table | the type table lives in **`gobo-core::schema`** for now; `gobo-cli` (`check`, `schema`, `run`, `validate`, `repl`) is a new crate; the prelude and the REPL engine are in `gobo-core` | split when `gobo-analysis` exists (L4a) |
| §13 B0 | `binary-trees` at most 1.3x | **0.60 to 0.63x** (threaded), 0.68 to 0.71x (match) at n = 12, 14, 16 | language-l1.md §3 |
| §4.1 dispatch | threaded is the release default | **kept**: the tail-call guard passes on x86_64 (Rosetta); `fib` under `match` is 11% slower than in L0 after the rc ops grew, threaded is 6% faster | language-l1.md §3 and §7 |
| §15 L1 row | the full expression language, formatter, the four crossing modes | **delivered**: heap values, `Option`, strings, `for`, `if let`, `??`, attributes, `data`, `validate`, the table, RON read and write, REPL, CLI. **Deferred**: enums with payloads, `match`, `Result`, closures, `Map`/`Set`, generics, traits (`.25`, `.26`), the formatter (`.27`), the host gaps (`.28`) | scope; the order of risk was heap first |

## Deviations (L1b)

Findings of the L1b session ([language-l1b.md](language-l1b.md), 2026-12-07) that change or sharpen this document. Every gate still holds (`binary-trees` 0.61 to 0.63x Lua, `fib` 0.79 to 0.83x threaded, `nbody` 0.25x and 0.54x, B1 under 0.13 ms, host calls under 5 ns); the roadmap and R1 to R13 stand.

| Where | The proposal said | L1b found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §3.3 `enum`, tuples | sum types, tuples "as v2" | an enum **without payloads is one prim slot** (the variant number); an enum **with payloads is a heap object** of the existing struct kind (tag in prim word 0); a tuple is an **anonymous struct** (fields `0`, `1`) | no new VM machinery: COW, the iterative drop, places and host crossing all apply; `enum Expr` builds and frees deep trees |
| §3.3 `Result<T, E>` | "inline, no allocation (v2's niche encoding)" | `Result` is a built-in enum instance: **one allocation per value**. `?` desugars in the checker to a `match`; the error type must be the same (no implicit conversion) | the niche encoding needs prim-only `T` and `E` and a second layout; deferred until a hot hook returns `Result` (§9 of the report) |
| §3.2 patterns | `match`, `if let`, `while let`, `let .. else` | `match` and `if let` with any pattern, guards, `A \| B`, ranges, struct and variant patterns; exhaustiveness and **unreachable arms are errors** (E0180, E0181) that name the missing case. **`while let` and `let .. else` are not delivered** (nor `break`/`continue`/`loop`/destructuring `let`) | scope; the order of the Studio's need was `match` first |
| §3.3, §3.4 closures | capture `let` by value, escaping `var` by cell | closures capture **by value only**; assigning to a captured `var` is an error (E0199); a closure is an object (function id plus captures) called through a **run-time signature-checked** `CallClosure` | covers every closure in the proposal's examples; the cell is a semantic decision (follow-up) |
| §2, §3.3 generics, traits | "shape-monomorphized generics, traits" | **monomorphized per list of type arguments in the checker** (not per layout shape; a generic call is an ordinary call); traits are named method sets with **static bounds** checked at the call site (`T: Show`), default methods copied into each impl, `Eq`/`Ord`/`Hash`/`Num` built in; **generic functions only** (no generic structs or enums yet); methods only on module structs and enums, plus method syntax over free and generic functions | the std and the Studio need generic functions; AOT rule: no vtables |
| §3.3 `Map<K, V>`, `Set<T>` | collections with COW | **insertion-ordered** with a hash index, copy-on-write, keys `int`/`bool`/`string`/payload-free enum/`Entity`/`Asset`; map literal `{ k: v }`, `m[k]`, `for (k, v) in m`; values wider than a slot are **boxed**; removal is O(n) | determinism: iteration never depends on a hash |
| §3.9 type table | enums, conditions, hooks | **format version 2**: `enums` (variants, docs, `@was`, named or positional fields), `TypeRef` adds `Enum`, `Tuple`, `Map`, `Set`, `Entity`, `Curve`, `Gradient`; `@visible_if` / `@enabled_if` are **compiled condition trees** (`Cond`) evaluated with no VM (`TypeTable::eval_cond`); `@enum_names` and `@on_edit(fn)` are checked and reported (the hook must be `fn(T) -> T`) | the Details panel can build dropdowns and conditions from the table alone |
| §3.10 value grammar | enum RON, `Map<string, T>` sorted by key, `Entity`, `Curve`, `Gradient` | implemented as written (`Variant`, `Variant(1.0)`, `Variant(field: 1.0)`, `{ "k": v }` sorted on write, `Ref("path")`, `Curve(keys: [..])`, `Gradient(stops: [..])`); a renamed variant loads through its `@was` name; sets are lists | |
| §5.1 to §5.3 host binding | four crossing modes, namespaces, `.goboi` with `handle` and `hook` | **two paths**: a function of prim types (`i64`, `f64`, `bool`, `Vec3`, `()`) keeps the raw trampoline (0.5 to 4.8 ns); any other signature crosses as `Value`s (strings, lists, options, structs, `data`, enums). The host API is **`.goboi` text**: a `module` header, body-less `fn`s and shared types, generated by the macro (`#[gobo(sig = "..")]` for `Value` parameters). Names are `module::fn`, bare when unique or imported with `use` (E0211 when ambiguous). `Err(e)` of a value-mode function **traps with its message**. **Handle and resource modes, `CallCtx`, `Suspend`, the `gobo` facade crate and `hook` declarations are not done** | the value path serves what the Studio exchanges; the rest belongs with `bevy_gobo` (L2) and coroutines (L3) |
| §11.2 formatter | lossless, idempotent, no configuration, `;` formatted away | `gobo fmt` on the tree: **whitespace only**, a checked guarantee that tokens and comments are unchanged, a fixed point (corpus, prelude, fuzz target), `--check`. **`;` is kept** (it changes a block's value) | |
| §11.5 test runner | `@test fn` against a mock host world | `test "name" { }` blocks and `@test fn`, `assert`/`assert_eq`/`assert_ne`/`fail` (trap with a message), a fresh VM per test, JUnit and exit codes. **The mock world (`test::world()`) is L4b** | |
| §9, §13 heap limit | a per-VM memory limit | `Limits.heap_bytes` (approximate bytes of objects, list words, string bytes, map entries; default 256 MiB): `OutOfMemory` on overflow; bytes a call leaves behind (a reference cycle: hand-written bytecode only) are charged against the VM's later calls | a leaking program runs out of budget instead of the process |
| §9 compiler DoS | limits on nesting | nesting limit **64 to 256** with **segmented stacks** (a fresh stack every 24 levels in the parser, lowering, checker and compiler); the passes are still recursive (`.31` stays open) | programs nested up to the limit compile on a 256 KiB stack |
| §4.2 `rc` locals | free at last use | a block releases the heap values of its `let`s **at block exit**; liveness-based release at the last use is not done (`.32`) | contained and safe |
| §4.1 dispatch | `match` as the portable fallback | `fib` under `match` is 25.3 ms (1.17x Lua; L0: 22.0 ms): the bytecode is identical to L0's and outlining the rc ops did not help (`language-l1b.md` §5); the release default (threaded) is 0.83x Lua | needs a profiler |
| §15 L1 row | the full expression language, formatter, four crossing modes | **delivered** with the deferrals above; `gobo-i2v.2` is closed | |

## Deviations (L2)

Findings of the L2 session ([language-l2.md](language-l2.md), 2026-12-07) that change or sharpen this document. B1 is met (0.26 ms for 10,000 behaviours); the decision gate's verdict is *continue, for the editor's sake, not for speed* (language-l2.md §5); the roadmap and R1 to R13 stand, with the limits below.

| Where | The proposal said | L2 found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §3.1, §3.3 behaviour state | `export` and `var` of any serializable type, `Asset<Audio>?`, `[Vec3]` | a behaviour's and a component's fields are **plain data** (every field prim-shaped: numbers, `bool`, `Vec3`, math structs, `Entity`, `Asset<T>`, payload-free enums, options of those, `Timer`); a `string`, list, map, `Curve` or payload enum is `E0226` | the arena is a run of slots copied in and out of the VM; `var` parameters of heap type have no write-back. This also means the take/put hole of L1b cannot occur in an instance. Reference-counted fields are a follow-up |
| §3.1 `self.entity.pos`; §3.2 | `self.entity.pos` always available | **only with `requires Transform`** (`E0221`, with the fix-it *add `requires Transform`*); it is sugar for `self.transform.translation`, `.rotation` and `.scale` | not every entity has a `Transform` (bead `.23`) |
| §3.1 `requires` | (new) | `requires A, B` makes each required component a typed non-optional field named in snake case (`self.transform`, `input`), copied in before a hook and back after it **only if the script changed it**; the behaviour's `on_add` inserts the missing ones with their defaults | the mirror costs no host call and gives exact `Changed` semantics; it is also what makes B1 a single VM entry |
| §6.2 Required Components | Bevy Required Components on the behaviour's component | the **semantics** (inserted if absent, from the default), implemented in the behaviour component's `on_add` through a command | Bevy registers requirements for static types (`register_required_components_with::<T, R>`), and a behaviour or a script component is known only at run time |
| §6.2 `behaviour` | `Behaviour<T> { instance }`, several per entity, arena in the VM | **one dynamic component per behaviour type** (a descriptor with a generational `Handle { slot, gen }`), at most one per type per entity, the dense arena in the runtime; handles name slots, so a swap-remove touches no component | queries and tooling see a real component per type; swap-remove repair is runtime-side |
| §6.2 `component C { .. }` | a dynamic component with a Gobo layout, plain data | as proposed: a dynamic component whose bytes are the VM's slots (a copy to read or write); its fields are exports (scenes store them) | `ScriptCodec` |
| §6.1 script stage | an exclusive system, `ScriptSet::{First, PreUpdate, Update, PostUpdate}`, `FixedUpdate` | **three exclusive systems**: the script stage in `Update`, `fixed_update` + `FixedUpdate` systems in `FixedUpdate`, `late_update` + `PostUpdate`/`Last` systems in `PostUpdate` after transform propagation; `ScriptSet::{Update, FixedUpdate, PostUpdate}`; systems scheduled in `First` or `PreUpdate` run at the start of the `Update` stage | enough for the examples; finer slots are a follow-up |
| §6.1 order | reloads, `on start`, systems, `on update`, due tasks, `on destroy` | reloads, `on enable`/`on start`, systems (schedule rank, then `@before`/`@after`), **`on change`**, `on update` (one batch per type, types in `@before`/`@after` order), **events and messages**, then the stage's despawns, then `on destroy`; due tasks come with L3 | `on destroy` must run after a despawn the stage asked for |
| §6.3 queries | `var health` aliases the component's storage | a query is **two host calls**: the host fills a list of flat rows, the loop runs over the list inside the VM with the loop names standing for the cells (`$q[$i].fK`), and the **changed cells** are written back; `Option<C>` is `C?`; filters `with`, `without`, `changed`, `added`, `any_of`; `removed<C>()` | the alias is a place on a row, not a pointer into a table: no lifetimes, no escape hatch to check |
| §6.3 change ticks | `Changed<C>` | `changed:` and `added:` mean **since this system last ran** (Bevy's tick rule: a system does not see its own writes from its previous run); a `mut` cell is written only if it differs, so an unchanged value never marks `Changed`; `a ?= b` is `if a != b { a = b }` | tests in `bevy/bevy_gobo/tests/ecs.rs` |
| §6.3 bulk lever | bulk iteration over component columns is the main lever on the VM-vs-native gap | **measured, and smaller than expected**: 26 ns per behaviour with gather/scatter against 16 ns with two raw per-entity host calls, 42 ns through a row query, 0.7 ns native; bulk pays against slow host calls (reflection, value-mode, dynamic-language bindings), not against raw typed ones | language-l2.md §3.1. The remaining lever is Bevy's per-item dynamic access, not the bytecode |
| §6.4 events and commands | `entity.trigger(Damaged { .. })`, `entity.get<C>()`, `set`, `edit`, `res<R>()`, `spawn`, `despawn` | `trigger(e, Ev { .. })` / `e.trigger(Ev { .. })`, `send(Msg { .. })`, `insert(e, C { .. })`, `remove(e, C)` on **typed literals** (one host declaration per type), plus `despawn(e)`, `is_alive(e)`, `time::dt()`, `time::elapsed()`, `log::info(..)`; script events are delivered **after the hook batch** (a hook cannot call a hook), in a fixed order, a few rounds; `despawn` takes effect after the stage; Rust sends events with `GoboRuntime::send_event` or an entity event registered with `register_gobo_event::<E>()`; `get`, `set`, `edit`, `res<R>()` and `spawn` are **not done** | no re-entrancy in the VM yet; generic events need `.36` |
| §6.5 attaching | `on_add` allocates, writes the blob over the defaults, resolves references, queues `on start` | as proposed; `add_behaviour(e, name, ron)` stashes the blob; `on_remove` moves the instance to a graveyard and `on destroy` runs after the despawns | |
| §3.5 traps | a trap marks the behaviour `faulted` | **only that instance**: its state is exactly as before the hook (the instance is not written back), a `Problem` is reported **once**, the rest of the type keeps running in the same batch; a reload or `resume_behaviour` clears it; the same for a system | `call_batch_isolated`; `bevy_gobo/tests/ecs.rs` |
| §3.1 `Timer` | a Bevy-compatible `Timer` in the std | `Timer` in the prelude (Gobo source): `once`, `repeating`, `tick`, `finished`, `just_finished`, `reset`, `fraction`, `remaining`; its fields have defaults so `Timer { duration: 0.5, repeating: true }` is a constant default | the guide's default form is `on update` + `Timer` |
| §3.8 / bead `.24` | `coro run()` and phases | **not in L2** (L3); the guide introduces `coro` as the next step after `on update` + `Timer`: it compiles to the same state machine of resume points and timers, same cost, different expression | the hook ABI (instance and arguments in the frame) leaves room for a task to be the same frame kept alive |
| §3.1 hooks `on edit`, `@editor on update`, behaviour `validate` | run in the Studio | **compiled, checked and listed** in the type table; `on edit(field: int)` takes the index of the export; `bevy_gobo` runs play-mode hooks only | the Studio's Edit World is not built |
| §3.2 syntax | `while let`, `let .. else`, `break`/`continue` listed | **delivered**: `loop`, `break`, `continue`, `while let`, `let .. else`, `let (a, b) = ..`; new keywords `loop`, `break`, `continue`; contextual words `behaviour`, `component`, `event`, `message`, `resource`, `system`, `on`, `requires`, `query`, `removed`; token `?=` | `.35` |
| §5, §12 crates | `gobo-host` with `#[gobo::module]`, a `gobo` facade | the **`gobo` facade crate** re-exports `gobo-core` and `gobo-host`; the host macros emit `::gobo::` paths; **`#[derive(GoboData)]`** (numbers, `bool`, `#[gobo(vec3, quat, entity, nested, skip)]`, `#[gobo(component, name)]`) gives `to_words`, `apply_words` and the `.goboi` declaration; row-mode host functions (`HostEntry::RowsOut/RowsIn`) | the derive is the fast path of §5.2 |
| §5.2 reflection | the schema bridge for every reflected type | `register_gobo_reflected::<T>()` (any `#[reflect(Component, Default)]` struct of numbers and math types, field indices resolved once: 65 ns per entity of three fields against 42 ns for the derive) and `goboi_from_registry(world)`, which writes the `.goboi` and says why it left a type out | language-l2.md §3.4 |
| §8.1 reload | `vm.reload`, the report | `world.gobo_load(src)` and `GoboRuntime::queue_reload` (applied first in the next stage); **`ReloadReport`** with `fields_migrated`, `defaults_applied`, `renamed`, `dropped`, `removed_behaviours`, `reload_hooks`, `tasks` (zeros until L3), `rejected`, `warnings`, a `Display` for the toast and `to_ron()`; `@migrate` and the schema hash are **not done** | §8.3's table is implemented for `@was`, widening (`int` to `float`, `T` to `T?`), defaults and drops |
| §8.4 limits | a behaviour/component swap is rejected; a component layout change offers *Restart* | both are **rejected with an explanation** and change nothing | `reload.rs` |
| §3.10 `Entity` in scenes | `Ref("path")` | resolved through `GoboRuntime::set_scene_ids` on load and written back as `Ref("path")`; `add_behaviour(e, name, ron)` / `behaviour_ron(e, name)` / `insert_script_component` | |
| §13 B1, B3, B10 | targets | **B1 0.257 ms** (26 ns each) for 10,000 behaviours; B3 **2.5 ms** for 1,080 lines, 60 types, 1,000 instances (not yet measured at 5,000 lines); B10 65 ns per entity (reflection), 42 ns (derive) | language-l2.md §3 |
| §14, §16 question 17 | decide at the L2 gate | **decided: continue with Gobo**, on editor fidelity (load-time errors, introspection without running code, state-preserving reload), with tripwires for L3 and L4a; speed over Luau is moderate (3.7x on B1) and the native gap is 35 to 60x | language-l2.md §5 |
| §15 L2 row | `use asset`, `entity.instance<M>()`, `prism_gobo`, the `.gobo` asset loader, `@migrate` | **not done** (Prism is not touched; the loader is `queue_reload`) | language-l2.md §6 |

## Deviations (L3)

Findings of the L3 session ([language-l3.md](language-l3.md), 2026-12-07) that change or sharpen this document. B2 is met in the interpreter (28 to 30 ns per resume in the VM, 90 ns with the world, 224 to 256 bytes per suspended task including its frames, 0.18 ms for 2,000 resumes in a frame); the native gap of B1 is **not** closed by column access (24 ns against 1); the L2 decision stands, on the editor and not on speed, and the speed case is narrower than L2 said (Luau's native code generation matches Gobo on numeric code and beats it on allocation).

| Where | The proposal said | L3 found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §4.3, §13 B2 tasks | "stackless frames in a task", a coroutine "compiled into the same state machine" (an enum of resume points plus timers) | a task is the **machine state of a suspended call as data**: the live part of the prim and rc stacks, the frames as `(function, return pc, bases)`, the resume pc and a `Wait`. The resume point is the **saved pc**, not an enum the compiler writes; suspension points are explicit and static (`Suspend` in the bytecode, `Concurrent` in the typed HIR), which is what an AOT needs to lower a `coro` to a Rust `enum State { .. }` and `resume()` | rewriting every function with a `wait` into a state switch would add code and bytecode to the interpreter and not make it faster; the Turret test (the same turret as `on update` + `Timer` and as `coro`, equal at each of 140 frames) is the evidence of equivalence |
| §4.3 spawning and cleanup | `spawn(task_fn)`, `Task`, `defer` | **not in L3**: `race` and `all` are the structured concurrency; a cancelled task releases what its saved stacks hold and runs no cleanup code | not in the brief; no example needs it; follow-up |
| §3.8 `run` and disable | `coro run()` is cancelled when the behaviour is disabled | **paused**: a disabled behaviour's tasks do not run and their **timers stop** (the time left is kept), `enable` continues; removal and despawn **cancel** | bead `.24` said "paused", the proposal said "cancelled": paused keeps a cutscene's place, and `on enable` can restart explicitly |
| §4.3 scheduling | tasks resume in creation order after `on update` | as proposed: **one pass per stage, after every `on update`, before events and messages**, in creation order (a slab with a creation-ordered index); a task a join makes ready runs at once in the same pass; the fixed-step stage runs no tasks | determinism of replays |
| §3.8 time | `wait(seconds)` | **drift free**: a wait right after a wait counts from when the previous one was due; a wait that follows no wait counts from the **start of the current frame** | a loop of `wait(0.5)` then ticks exactly like a repeating `Timer` of 0.5 s ticked in `on update`; tested frame by frame |
| §3.8 `yield_frame()` | `yield_frame()` | `yield_frame()` is `()`; **`next_frame()` is the same suspension returning the frame's `dt`**; `wait_frames(n)` added | a `while` body ending in `yield_frame()` must be unit; `tween` and `animate` need the `dt` |
| §3.8 `wait_until(pred)` | "written in Gobo over `yield_frame`" | a prelude coroutine for a function value, and **a closure literal is rewritten in place** into `while not (cond) { yield_frame() }` | a closure captures by value (bead `.37`): `|| alarm` inside a behaviour would read the instance as it was when the closure was created |
| §3.8 `race`, `all` | each statement is a branch task | as proposed; a branch is a **closure of no parameters that becomes a child task**, and **inside a behaviour it gets its own `var self`** instead of a captured copy, so it reads and writes the live instance; assigning a captured local is `E0199` (use the behaviour's fields) | the task refreshes `self` from the arena on every resume and writes it back on suspension; capture by cell is `.37` |
| §3.5 `may_yield` | `may_yield` inferred locally; a designer cannot put a `wait` in `on update` | **inferred over the call graph** (a plain `fn` that waits is a coroutine, no `async`), and `E0230` for hooks, `system`s, `validate`, `@test` (unless `@test coro`) and closures, **with the call that gets there**; the verifier checks it again on the bytecode | `crates/gobo-core/src/coro.rs`; the verifier rejects `Suspend` and `Spawn` in a function that cannot yield |
| §8.2 `@reload` | `restart` (default for `run`), `finish`, `abort` per coroutine; the report fills `kept`, `restarted`, `aborted`, `finished_on_old_code` | as proposed for the **root** task of a behaviour (only `run` is started by the runtime; what it calls runs inside its task): `restart` cancels and starts the **new** function with the same owner, `abort` cancels, **`finish` keeps the task on the old VM** (retired while it has tasks) **if the behaviour's layout is unchanged**, otherwise aborts it and the report says so; `kept` is always 0 | a suspended frame is bytecode of the version it started on and nothing patches it; `bevy_gobo/tests/coro.rs` |
| §3.8 debugger metadata | each task knows its resume point | `TaskInfo` / `GoboRuntime::tasks()`: owner entity, behaviour, the stack of functions with the **source line of each resume point**, what it waits for, paused, branch | the L4b debugger reads it |
| §7.2 `tween`, `animate` | `animate(duration, ease, closure)`; `tween(entity, .field, from:, to:, secs, ease)` | `animate(secs, ease, |k| ..)` as proposed (the closure is plain code); **`tween(place, to, secs, ease)` and `tween_from(place, from, to, secs, ease)` on any assignable `float` or `Vec3` place** (`width`, `self.entity.pos`); `gobo::ease` is the prelude's **`Ease` enum** (ten curves; `ease::in_out_cubic` is written `Ease::InOutCubic`) and a plain enum is a valid `export` | the language has no named arguments and no field-path literals; a typed place is checked by the compiler |
| §6.4 `entity.get<C>()`, `res<R>()` | `get`, `set`, `edit`, `res<R>()`, `spawn` | `e.get<C>() -> C?`, `e.has<C>()`, `res<R>()` and `set_res(R { .. })` for **script** resources (kept by the runtime, surviving a reload with an unchanged layout); desugared into typed row host functions like queries; **`get_mut`, `set`, `edit` and `spawn` are not done** (write with `insert(e, C { .. })`) | `bevy_gobo/tests/coro.rs`; bead `.45` stays open |
| §6.3 queries in behaviours | a query anywhere | still **only in a `system`**; a hook or a coroutine reads other entities with `get<C>()` | L2 limit, not lifted |
| §3.1 `requires` defaults | a required component is inserted with its defaults | **fixed**: a required *script* component was inserted with zeros in L2; it now takes its declared defaults (refreshed on a reload) | found by the Boss example (`hp` read as 0) |
| §3.1 fields of reference-counted types (`.44`) | `export patrol: [Vec3]` | **done for behaviours**: `string`, lists, maps, sets, `Curve`, `Gradient` as `export` or `var` are **values the host keeps per instance** (`RcStore`), reached through `ecs$q::rc_get_*` / `rc_set_*` (a read copies the value into the VM, a write copies it out; a partial change is read-modify-write), not rc slots in the hook ABI; scenes, the type table, Details edits and reload (by name and type) follow. **Components, events and messages keep `E0226`** | the arena stays a flat array (B1 unchanged); `bevy_gobo/tests/coro.rs`; the Guard's `export route: [Vec3]` |
| §6.3 bulk lever, `.43` | column iteration is the lever on the VM-versus-native gap | **column access moved B1 by 1 ns (25 to 24)**; the row query went from 42 to 25 to 28 ns because the **compiler read the whole row for every cell** (now fixed: a field of a list element reads its own words); B1's floor is the instance copy-in/out (9), two locates (3.6), the codec (2.3), the snapshot (2.5), libc calls (5); **under 10 ns needs hooks that run in place** (`.16`, raised to P1) | language-l3.md §2 |
| §13 B2 | resume at most 150 ns; at most 256 bytes per task plus frames; 2,000 resumes in at most 0.5 ms | **28 to 30 ns** in the VM (90 ns in a world), **224 to 256 bytes** per task including saved registers and frames (168 for the record), **0.18 ms** for 2,000 resumes; 5,000 waiting tasks cost 0.041 ms a frame (a scan of about 4 ns a task, no timer wheel needed); Luau coroutines resume in 60 ns and take 1.3 KB | language-l3.md §3.1 |
| §13 B3 | 5,000 lines, 1,000 instances, at most 50 ms | **11.7 ms** (280 types), measured | language-l3.md §3.2 |
| §14 Luau | Luau compared as an interpreter | **Luau with native code generation** (`mlua`'s `luau-jit`) matches Gobo on `fib` (19.4 against 19.6 ms), **beats it on `binary-trees` (6.2 against 9.8 ms)**, and gains nothing on gameplay-shaped work (the host boundary is the cost); a bulk `buffer` integration halves Luau's per-entity cost and Gobo stays 2 to 4.5x ahead there | language-l3.md §3.2; the speed argument for Gobo is the host boundary and memory per task, not compute |
| §15 L3 row | `Suspend<Reason, Resume>`, `vfx_event` and `gpu::read` suspension from `prism_gobo` | `Suspend` is a fixed set of kinds (time, frames, next frame, join); the typed `Suspend<Reason, Resume>` and the `prism_gobo` suspensions are **not done** (Prism is not touched) | language-l3.md §7 |

## Deviations (L4a)

Findings of the L4a session ([language-l4a.md](language-l4a.md), 2026-12-07) that change or sharpen this document. Keystroke to diagnostics on a 2,040-line file is **3.6 ms median, 3.7 ms p95** (B7: 50 ms).

| Where | The proposal said | L4a found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §11.1, §12 `gobo-analysis` | a library crate the Studio links and `gobo-lsp` wraps | **no separate crate**: the analysis is `gobo_core::analysis` (the check that keeps going) plus the name index and the features in **`gobo-lsp`**, whose `Workspace` is the in-process API the Studio links and whose `Server::handle` is the same thing as protocol messages; `gobo-lsp` and `gobo lsp` run it over stdio | one crate fewer to keep in step; split when a second client needs the core without the protocol |
| §11.1 incrementality, §16 question 3 | a query-based database per module with a content-hash cache (`salsa`-style) | **incremental re-parse over the lossless tree** (`gobo_syntax::incremental::reparse`: the items an edit touches plus one unchanged item of context on each side are re-parsed and spliced into the flat array; any doubt falls back to a full parse, so the result **equals `parse_module`**, fuzzed on 126,000 edits), then the whole file is checked again | a full check of 2,000 lines costs 3 ms; the parse is not the bottleneck, which is why the splice is conservative |
| §11.1 diagnostics codes | each has a code `G0xxx` | the compiler keeps **`E0xxx`**, the editor's lints are **`W0xxx`** (`W0301` unused local, `W0302` unread export, `W0304` a coroutine that restarts on reload and says nothing); lints show only when the file compiles | codes already exist in tests, docs and the CLI |
| §11.1 diagnostics | "where possible a quick fix" | the **compiler produces the fixes** (`Diagnostic.fixes`, shown by every client): did you mean (names, types, attributes, variants, fields, functions), call a function used as a value, `as float` / `as int` / `2` -> `2.0`, the missing `match` arm, `requires Transform`, `let` -> `var`; related locations are the diagnostic's `labels` (`E0230` names the call chain, a mismatch names where the type was expected) | the Studio mockup's *Did you mean `time::dt()`?* |
| §11.1 diagnostics | capability errors, shadowing lint | **not done**: there is no capability model yet and a shadowing lint was not needed | L5 |
| §11.1 diagnostics on partial code | "parse errors with recovery (the tree is always produced)" | extended to the checker: **every stage runs on the recovered AST** and the **HIR and a type trace are returned even with errors**; the checker already ignored `Error` nodes. 80,000 mutated and random sources and 63,000 protocol edits found no panic | `gobo_core::analysis::analyze` |
| §3.9, §11.1 type table | the table "produced by the compiler from declarations"; a file with a syntax error has none | **`type_table_tolerant`**: the declarations that checked, the diagnostics for the rest (`.38`); packed `Vec2`/`Vec4`/`Quat`/`Color` were already builtin in every position; **new: the Euler form of `Quat`** (degrees, Bevy's `YXZ`, `Euler(0, 90, 0)` readable in `.data.ron`) | the Details panel edits a rotation as three numbers |
| §11.1 completion | project symbols, host API from `.goboi`, asset paths, attributes, struct-literal fields, enum variants, query component types | **delivered** (also members after `.` with the receiver's type from the checker, a placeholder when the file does not parse and a declared-types fallback when it still does not, `ease::`, `@reload(`, `on `, `get<`/`has<`/`res<`/`removed<`, `requires`); asset paths come from a **pluggable `AssetProvider`**; `Asset<T>` defaults are not completed | `use asset "..."` is **not accepted by the parser yet** (`.47`), so the path is completed textually |
| §11.1 hover | types, docs, units, and for an export the Details line | delivered; the line is computed from the attributes (*Shown in Details as a slider 0 to 40 m, group Senses*) | the mockup |
| §11.1 go to definition, usages, rename | across modules, `.goboi` files and assets; rename an export offers `@was` and patches scenes | within the file and **into `.goboi` files**; rename of an export, an enum variant or a `data` field **adds `@was("old")`** and refuses host and prelude names; **scenes are not patched** (the Studio owns them) | scripts do not import each other yet |
| §11.1 inlay hints | inferred types, parameter names, `var` marks, the `may_yield` effect | delivered; the `may_yield` mark is **off by default** (`hints.suspends`); a hint is not shown for a single-parameter call or when the argument has the parameter's name | noise |
| §11.1 semantic tokens | incremental, result ids and deltas | delivered (`full` and `full/delta`, one edit over the changed part); `coro` has the `async` modifier; colours are the client's theme (the Studio's design tokens are its own) | |
| §11.1 code actions | add `export`, `@range`, `@was`, wrap in `race`, implement a trait, `let` to `var` | `let` to `var`, add `@range`, add `@reload(finish)`, rename to `_x` and the compiler's fixes; *wrap in `race`*, *implement a trait* and *add `export`* are **not done** | follow-up |
| §11.1 document symbols and folding | document symbols and folding | **document symbols** (hierarchical, from the AST, `detail` = `tag · type` for the Studio's outline) and **workspace symbols**; folding is left to the client | |
| §3.8, §11.3 debugger metadata | each task knows its resume point | **`gobo/coroutines`** (static: every `coro`, its `@reload` policy, its suspension sites) and **`gobo/taskView`** (live: the tasks `GoboRuntime::tasks()` reports) as the contract between the runtime, the Studio and the L4b debugger; shown as inlay hints (*waiting at line N*) and code lenses | schema in guide/editor.md |
| §11 tooling in VS Code | "usable by the Studio and by VS Code" | an extension in `editors/vscode/` (TextMate grammar, language configuration, client launch, three commands), built by hand; **not run inside a VS Code window in this session** (VS Code is not installed here); the server was driven by `vscode-jsonrpc` over pipes and the `.vsix` packages | the first manual run is the check |
| §10.2 build profile | the release profile | the server must be built with **`--profile editor`** (`panic = "unwind"`): it catches a panic in one request; the release profile aborts | `Cargo.toml` |

## Deviations (L4b)

Findings of the L4b session ([language-l4b.md](language-l4b.md), 2026-12-07) that change or sharpen this document. With the debugger compiled in and **detached**, `fib(30)` (17 ms threaded) and B1 (0.052 ms per 10,000, VM only) are unchanged within noise; attached (the debug dispatcher, no breakpoint) the VM is about 1.3x slower than plain `match`.

| Where | The proposal said | L4b found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §7.1 `use asset` | asset-derived types checked at load; the dependency recorded | **done in the core**: `use asset "p" as a` makes the structs `a::Instance`, `a::Params` and one per typed event from a **host-supplied `AssetSchemaProvider`** (the core has no Prism); typed errors (`E0241` missing asset with a near miss, `E0242`, `E0243`, *the asset has no X* listing what it provides, did-you-mean on fields); `Program.asset_deps` + `assets::stale` for reload; `TestAssets` and `RonAssets` (`assets.schema.ron`) ship; the real provider is `prism_gobo`'s | `crates/gobo-core/tests/assets.rs`, `gobo-lsp/tests/assets.rs` |
| §7.2 `entity.instance<M>()`, §7.3 `vfx_event`, `vfx::play`, `gpu::read` | typed instance, VFX and GPU reads from `prism_gobo` | **not done**: they are host-side (`prism_gobo`) | `.47`, `.77` |
| §4.2 debug info | line tables, local names and slot types per function, behind a flag | `Function.locals` (name, type, register, scope range) for parameters, `let`s, `if let` and pattern bindings; **always emitted** (data only: the VM never reads it); a binding that opens in a `match` arm has no scope end of its own (it ends where another local takes its register) | `vm/debug.rs` |
| §4.2 safe points, §11.3 breakpoints | "a breakpoint is a flag on a bytecode safe point"; "a function with a breakpoint runs in the interpreter" | a breakpoint is a **flag on an instruction** (line start) read by a **separate instantiation of the `match` dispatcher** (`Dispatch::Debug`, `run_at::<DEBUG>`); while a session is attached **every** function runs there (about 1.3x), detached the VM runs the dispatchers it ran before | zero cost detached is a compile-time fact, not a branch |
| §11.3 stepping | over a call that suspends steps to the line after it when the task resumes | **as proposed**, per task (a step belongs to the task that asked for it); step out of a hook's top frame stops at the next line that runs | `crates/gobo-core/tests/debug.rs`, `gobo-dap/tests/dap.rs` |
| §11.3 coroutines as threads | each task a thread with *why* it waits | thread `2 + slot`, name `Shade.run  shade_7 · wait 0.8 s` / `race: 2 branches` / `paused`, its own stack and locals from the task's saved machine; thread 1 is the code hooks run. **`race`/`all` parents are not shown as frames** of a branch (a branch is its own thread) | `gobo-dap/src/session.rs` |
| §11.3 breakpoints, locals, watch | line, conditional, hit count, log points; locals, watch and hover; pause on trap | **delivered** (conditions and log messages are Gobo evaluated read-only under fuel; the scopes are *Locals*, *Self*, *Components*); *Resume behaviour* after a trap is **not** (the trap propagates to the host's fault handling); data breakpoints and time travel not done | `.73` |
| §11.3 transport | DAP, the VM in the game process; the Studio proxies a loopback port | `GoboDebugPlugin` opens a TCP port (`Content-Length` framing); a stop blocks the game thread **inside** the VM and that thread serves the editor's requests; between frames the host calls `poll` (requests wait for `Last`); one editor at a time; re-attaches after a hot reload | `bevy_gobo/tests/debug.rs` (real TCP) |
| §11.3 "a mutating expression is refused" | the watch cannot mutate | enforced twice: locals are **copies** (a parameter cannot be assigned) and a **scan of the compiled program** (every reachable function, closures included) refuses host calls the tier does not allow (`ecs$q::cmd_*`, `rc_set_*`, `entity::despawn` in a watch) | `bevy_gobo/tests/debug.rs` |
| §11.4 REPL | statements and expressions in the VM you choose; *project* tier in a game VM; `entity("door_hall")`, `:reload`, `:query` | **evaluate / `gobo/eval` over the same port**, expressions and statements, under fuel (5 M), two tiers (read-only, project); **`entity::named("door_hall")`** instead of `entity("..")`; `get<C>()`, `has<C>()`, `res<R>()` are now legal in **plain functions** (the REPL and watch are such functions); `:reload`, `:query`, `edit` and the Keep/Discard of a live patch are **not done** | `.74` |
| §11.5 tests | `@test fn` against `test::world()` (a mock world), `@test coro` waits in simulated time, a table, `--junit` | `gobo test --json` (**JSON lines**: `suite_start`, `test_start`, `test_result`, `suite_end`, `compile_error`) next to the text report and JUnit; **`@test coro fn` runs in simulated time** (1/64 s a frame); **world tests** run in a headless `bevy_gobo` app (`WorldTests`: a fresh app per test, a fixed `dt`, root tasks with no owner, asserts on components); **`test::world()` is not done**: a test cannot spawn behaviours (the runtime is out of the world while scripts run), the Rust side populates the world | `.75`; `crates/gobo-core/tests/testrunner.rs`, `bevy_gobo/tests/world_tests.rs` |
| §11.1 code lenses | run / debug test | *Run test \| Debug test* above every `test` and `@test` (`gobo.runTest`, `gobo.debugTest`); the VS Code extension launches `gobo dap` for *launch* (a function or a test under the debugger, a coroutine in simulated time) and connects to the game's port for *attach* | not run in a real VS Code window (`.65`) |
| §11 diagnostics | did-you-mean | the edit distance counts an **adjacent swap as one edit** (`glwo` for `glow`) | found while testing `use asset` |
| §15 L4b row | `gobo-dap`, the REPL, `@test`, the mock host | **delivered** with the deferrals above; `gobo-i2v.6` is closed | |

## Deviations (L4c)

Findings of the L4c session ([language-l4c.md](language-l4c.md), 2026-12-07) that change or sharpen this document. A script that never logs is unchanged (the hot ops got no check; `fib(30)` and B1 are within the noise of the machine, medians at most about 3% apart, see the report).

| Where | The proposal said | L4c found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §6.4 (L2 deviation), §14 q21 `gobo-std::log` | `log` in the standard library; the L2 host had a single `log::info(message)` that filled a `Vec` | **`print(message)` and `log::trace\|debug\|info\|warn\|error(message)` are builtins of the core**, declared by a built-in `.goboi` (`gobo_core::log::BUILTIN_INTERFACE`, with `///` docs) that every compile and the language server see, **compiled to two ops** (`LogGate`, `Log`) instead of host calls, so the VM owns the sink and every host (hostless `gobo run`, tests, the debugger) logs | the checker, hover, completion and signature help get them with no second table; no host has to bind them |
| §14 q21 (what a host may add) | `log` module | the sink is **pluggable** (`LogSink`, `Vm::set_log_sink`, `Engine::log_sink`); default `TerminalSink` (`print` to stdout, the rest to stderr as `[info file:line] msg`); `LogBuffer`, `FnSink`, `NullSink` provided; the host module `log` of `bevy_gobo` is **removed** | one place for the policy |
| (new) message cost | n/a | the level gate is **in front of the message's evaluation**: a filtered `log::debug("{expensive()}")` neither builds the string nor runs `expensive()` (a side effect in a log message happens only when the level is on, like `tracing`'s macros) | `crates/gobo-core/tests/logging.rs`: a message that traps when built does not trap when filtered, in both dispatchers |
| (new) record | n/a | `LogRecord { level, print, message, file, line, column, function, task }`; the position comes from the instruction's span table once the embedder gives the VM the source (`Vm::set_source`); the entity is not in it | `.84` |
| (new) `print` | n/a | unfiltered, stdout, no prefix; in a record `level: Info, print: true`; in `bevy_gobo` an `INFO` event on `gobo::print` | the script's own output stays clean in a pipe |
| (new) names | n/a | `log::*` is qualified or imported (`use log::info`); bare `info`, `debug`, `trace`, `warn`, `error` are **not** registered (the prelude already has `warn` and `error`); `print` is reserved like the prelude's names | `E0124` on a clash would break scripts that name a function `debug` |
| §11.5 `gobo test` | text, JUnit, `--json` | output captured **per test**, shown under failing tests, `--show-output`, `--nocapture`, `--log LEVEL`; in `--json` each `test_result` has an `output` array; JUnit has `<system-out>` | cargo's behaviour |
| §11.3 debugger | n/a | `print`/`log::*` are DAP `output` events with `source`, `line` and `column` (a clickable location), category `stdout` or `stderr` (`warn`, `error`); `"logLevel"` in the launch configuration; a REPL line's output shows on the console; the adapter never writes to stdout (it is the protocol) | `crates/gobo-dap/tests/standalone.rs`, `bevy_gobo/tests/debug.rs` |
| §10 `bevy_gobo` | n/a | scripts log through **`tracing`** (target `gobo`, `gobo::print`; fields `script`, `function`); the VM's gate follows what the subscriber enables for `gobo` when a script loads; `capture_log` / `take_log` / `take_log_records` for tests; `bevy_gobo` enables Bevy's `bevy_log` feature | `bevy_gobo/tests/logging.rs` |
| §15 Studio S11/S12 | the Studio shows script output | the **Console panel** (level filter, click to source, per-entity / per-behaviour filter) is the Studio's; the record is the contract | `gobo-i2v.83`, `.84` |

## Deviations (L4d)

Findings of the L4d session ([language-l4d.md](language-l4d.md), 2026-12-07): the proposal's "the project's own modules" (§9, §11) and `use` (L1b §1.4) now mean several script files. A script with no `gobo.toml` above it is unchanged (a lone script, bare names); nothing on the VM's hot path changed.

| Where | The proposal said | L4d found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §9 "the project's own modules", L1b §1.4 `use` | modules, and `use` for host modules | **a file is a module**: every `.gobo` under a script root (a directory with a `gobo.toml`) is named by its path (`enemies/formation.gobo` is `enemies::formation`); **one `use`** for host modules and script modules: `use a::X`, `use a::{X, Y}`, `use a::*`, `use a::b` (a module alias), and the qualified path `a::X` with no `use` | the user's decision (Rust-like); `use` stays one mechanism (the linker consumes the imports of project modules and leaves the host ones to the checker) |
| §3.1 `pub`, §3.4 "pub coro fn" | `pub` signatures annotated, `pub coro fn` at the boundary | **no `pub`: every top-level item is importable.** `pub` is not in the grammar yet (it was never needed: the host boundary is the `.goboi`); adding private-by-default later would break no valid file that does not import a private item | simplest that works; follow-up if a game wants encapsulation |
| (new) cycles | n/a | **files may import each other in cycles** (types and functions): every module is resolved against the item tables of all of them before any body is checked | no ordering problem exists in a whole-program check |
| (new) names | n/a | an import and a local item with the same name is `E0252` (both places labelled); two imports of one name from different modules `E0253`; a used name that two globs provide `E0254`; `use a::Typo` `E0251` with a did-you-mean; two files of one module `E0255`; a local variable or type parameter shadows everything; the prelude's and the host's names stay global and **cannot be redeclared** (the old "defined twice" error) | `crates/gobo-core/tests/project.rs` |
| §6 stable names (L2) | components, resources, events, behaviours registered by name | **module-qualified**: `bullets::Bullet`, `player::Shooter`, systems `player::fly`, tests `bullets::name`; what scenes, `add_behaviour` and `insert_script_component` take; a lone script keeps bare names | the flat program renames every item `module::Name` after resolving, so the checker, the ECS pass and the compiler needed no second namespace; the enum lookups (`Kind::Fast` of another file) were the only checker change |
| §7.1 `@was` | rename migration | still **per field and per variant**; a **type** that moves between files (or a file that is renamed) changes its stable name, so a behaviour's state is not carried over (`@was` on types does not exist, in one file or many): follow-up | found while checking the brief's migration question |
| (new) diagnostics | n/a | every span is an offset into the concatenation of the files (`SourceMap`); `file:line:col` in errors, traps, backtraces, log records, test failures and breakpoints; **a name another file declares gets "declared in module `bullets`: add `use bullets::Bullet`" and a quick fix**; an unknown component in `query<..>`, `get<..>`, `removed<..>` is now `E0122` "cannot find type" (it was `E0222` "a query item is `Entity`, a component..." for a name that is simply unknown) | the misleading message found by dogfooding Volley |
| §10 `bevy_gobo` | `gobo_load(src)` | `gobo_load_dir(dir)`, `gobo_load_project(&[ProjectSource])`, `GoboRuntime::queue_reload_project`, `GoboScriptsPlugin::new(dir).watch().write_interface(path)`; the single-string API is unchanged; **a reload re-checks the whole program** (per changed file the watcher queues one) and keeps state as before | `bevy_gobo/tests/project.rs` |
| §11.1 `.goboi` for a game | the host's interface exists | `world.gobo_write_interface(path)` writes the exact interface scripts compile against (host components, events, modules), only when the text changed; the language server reads every `.goboi` under the workspace | the editor showed `Transform` and the game's own `math` module as errors |
| §11.1 project awareness | go to definition, usages and rename "across modules" | **delivered**: diagnostics, completion **with auto-import** (`additionalTextEdits` adds `use a::X`), definition, references, rename (edits every file), the import quick fix, hover and hints without the module prefix; the other open files of a project are re-checked when the editor is quiet (120 ms), so a keystroke costs one analysis; the index resolves names **flat** (two modules with one item name can confuse go to definition from a third file that names it by path); renaming a file is not refactored | `gobo-lsp/tests/project.rs`, `tests/latency.rs` |
| §11.3 debugger | one script | breakpoints and stepping in any file of a project (`setBreakpoints` per source path, frames name their file); watch and REPL see the frame's locals and, through `use module::*` in a module of their own, its items | `gobo-dap/tests/standalone.rs` |
| §11.5 `gobo test` | one file | `gobo test|check|run|disasm DIR` (or a file under a `gobo.toml`); `run` accepts a bare function name when one module has it (`Program::resolve_fn`) | |



## Deviations (L4e)

Findings of the L4e session ([language-l4e.md](language-l4e.md), 2026-12-07), from the game Volley. Guides: [spawning](guide/spawning.md), [std](guide/std.md).

| Where | The proposal said | L4e found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §6.4 `spawn`, `despawn`, `commands`-like operations | `spawn`/`despawn` applied immediately | `spawn(A { .. }, B { .. }, Ship)` returns an `Entity`; the entity and its components exist **at once**; `despawn(e)` / `e.despawn()` after the stage (as since L2); a behaviour in `spawn`/`insert` attaches after the stage. `e.insert(C { .. })`, `insert(e, C { .. })`, `e.remove<C>()`, `remove(e, C)` | `bevy_gobo/tests/spawn.rs` |
| §6.4 `set`, `edit`, `res<R>()` | `e.set(..)`, `edit` | no `edit`: a resource is read as a copy and written with `set_res(x)`, which (like `send`, `insert(e, x)`, `trigger(e, x)`) takes **any expression** of the right kind of type; `e.get<C>() -> C?` works for marker components too | value semantics |
| §3.x struct literals | field list only | **update syntax** `Foo { x: 1.0, ..base }` | `tests/stdlib.rs` |
| §6.4 messages, §10 | script `message` types | Rust `Message` types registered with `register_gobo_message::<M>()` are `@message` in the `.goboi`; a script's `send` writes to `Messages<M>` too, and Rust's writes reach `on message` at the next stage | `tests/spawn.rs` |
| §7.1 hot reload, exports | a new field takes its default | an `export` whose **default changed** takes the new default on every instance still holding the old one; `ReloadReport::exports_updated` | `tests/spawn.rs` |
| §12 std ("minimal std") | `sqrt abs min max` bare; `clamp lerp` in the prelude | `math::{sin cos tan asin acos atan atan2 exp ln pow sqrt floor ceil round trunc fract abs min max clamp lerp approach sign radians degrees imin imax iabs iclamp PI TAU E}` and `rand::{float range int seed}` as **VM ops**; xoshiro256++ per VM | `tests/stdlib.rs`, fib(30) 17.2 ms |
| (new) std is namespaced | a flat prelude | **the std modules `math rand log time` need `use`** (`E0256`, quick fix), the numeric globals are gone with a "moved to" error. **The prelude is now:** the types `int float bool string Vec3 Vec2 Vec4 Quat Color Entity Option Result [T] Map Set Timer Ease Curve CurveKey Gradient GradientStop Problem`; the intrinsics `Some Ok Err none assert assert_eq assert_ne fail print Vec3 dot length wait wait_frames yield_frame next_frame wait_until animate race all`; the ECS intrinsics `query removed res get has remove spawn insert set_res send trigger despawn is_alive`; and, **still to move into modules** (follow-up), the list helpers `map filter fold any all contains index_of sum reversed range sort_by set first_where`, `warn error`, `ease_apply` | the user's decision; `tests/stdlib.rs::std_modules_need_a_use` |
| §11.5 `gobo check DIR` | one project, no host | reads the `.goboi` files under the project root | `gobo-cli` test |

## Deviations (L4f)

Findings of the L4f session ([language-l4f.md](language-l4f.md), 2026-12-07), a **big design change decided by the
user**: the language core must not know the ECS. *Why:* a scripting language that hard-codes `query`, `spawn`,
`component` and `behaviour` is a Bevy dialect; with those words coming from a host module the core is a statically typed
language with generics, traits, modules, attributes and coroutines, and ECS is one library (`ecs`) a host loads, the same
way `math` or `log` are. Guides: [host-modules](guide/host-modules.md), [behaviours](guide/behaviours.md),
[std](guide/std.md).

| Where | The proposal said | L4f found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §6 declarations | keywords `component`, `event`, `message`, `resource`, `system`, `behaviour`, blocks `on update(..) { }` | **attributes of the host module `ecs`** on plain items: `@component struct`, `@resource struct`, `@message struct`, `@event struct`, `@system(Update, after: [x]) fn` (schedule positional, `after:`/`before:` lists; no separate `@schedule/@after/@before`), `@behaviour(requires: [A, B]) struct` with an `impl` whose `@on(kind)` methods are the hooks; the keywords are `E0260` with a quick fix | `tests/hostmod.rs`, `bevy_gobo` tests migrated |
| §6.4 `spawn`, `query<..>`, `res<R>()`, `set_res`, `send`, `trigger`, `insert`, `remove`; `wait`, `yield_frame`, `wait_until`, `tween` | intrinsics of the language | **imported names**: `use ecs::{..}`, `use time::{..}` (`E0258` + quick fix when missing, `E0257` for a name the module lacks); the registry is data (`gobo_core::hostmod`) read by the gate, the migration and the LSP | `tests/hostmod.rs` |
| §6.2 behaviour body | fields and hooks in one block, hook parameters fixed per hook | the struct is the state, `impl` holds the hooks, `var self` first; the host **injects** hook parameters: `dt`, `e: Entity`, `var t: Transform` for a component in `requires`; a component that is not required is an error; `despawn` is the old `destroy`; `@on(run)` marks the main coroutine; bare field names still work in hooks (and `self.x`) | `tests/hostmod.rs`, `docs/guide/behaviours.md` |
| attributes | `@name(args)` | arguments may be labelled (`requires: [Transform]`) and a field's attributes may follow `export`/`var` | `gobo-syntax` corpus |
| (new) migration | | `gobo migrate [--check] [--rust] PATH...` rewrites L4e syntax losslessly and adds the `use` lines; idempotent | `tests/hostmod.rs`, all repository sources migrated with it |
| (bead .101) | a script resource with a string field | **rejected** (`E0226`): it used to crash the VM | `tests/hostmod.rs` |
| §12 mechanism | *proposed by the user:* generic host functions in `.goboi` with bounds and a variadic pack, a load-time Rust callback per monomorphized call | **not done in this session**: the module is data plus the existing desugar pass `ecs.rs` (which already runs per call site with the concrete type list, before checking, and bakes host calls into bytecode: runtime cost unchanged). The generic declaration, the callback and moving `ecs.rs` out of `gobo-core` are follow-ups (`l4f-followup`) | `scripts/ci.sh` (no hot-path change) |
| (new rule, partly) types from Rust must be imported | | **not done**: `bevy::Transform`, the game's module, `write_interface` by module, `Vec3` into `math`; `use ecs::Entity` is accepted. Follow-ups | beads |

## Deviations (L4g)

Findings of the L4g session ([language-l4g.md](language-l4g.md), 2026-12-07): the consistency round on the review of
2026-12-07 (items A1 to A18 and the L4f leftovers .108 to .116). The author's principles: *explicit over magic; nothing
appears from nowhere; one spelling per concept; the core knows no ECS; mutation through `mut`, never through a silent
copy.* Guides: [host-modules](guide/host-modules.md), [behaviours](guide/behaviours.md), [std](guide/std.md),
[spawning](guide/spawning.md).

| Where | The proposal / L4f said | L4g found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §6.4 write access | `var g = res<G>(); ..; set_res(g)`, `for (var t, ..) in query<mut T>` | **`mut` is the write access**: `var g = res<mut G>()`, `if let Some(t) = e.get<mut C>()`, `query<mut T>` bind a copy that is **written back after each statement that changes it** (so an early `return` or `?` loses nothing); a read-only copy cannot be changed (`E0264`, `E0265`, `E0110`); a `res<mut>` held across a suspension is `E0263`; `insert_res(v)` replaces `set_res`; `var` is not written on a `mut` query item | `tests/ecs.rs`, `bevy_gobo/tests/spawn.rs` (`mut_bindings_write_back_after_each_change`) |
| §6.2 behaviour body | bare field names, bare required components, `self.entity.pos` | **only `self.field`** (`E0266`; `E0221` for a component the behaviour does not require); components and `Entity` arrive as hook parameters | `tests/ecs.rs`, migration |
| §6.4 entity commands | free `insert(e, c)`, `remove(e, C)`, `trigger(e, ev)` | **methods of `Entity`** (`e.insert(c)`, `e.remove<C>()`, `e.trigger(ev)`, `e.despawn()`) declared by the host module; `spawn` stays a function; the `entity::despawn` host functions of the interface remain the implementation (not importable names, not documented) | `tests/hostmod.rs` |
| §12 prelude | list helpers, `range`, `warn`, `error`, `imin..iclamp` global | the helpers are **methods of lists** (`xs.map(f)`; `"abc".contains("a")` is no longer the list one), `math::range(n)`, `Problem::warn(..)`, `math::min/max/abs/clamp/sign` generic over numbers; **not done:** real `impl<T> [T]` blocks (the helpers are prelude functions used as methods) and one form for the float methods (`x.abs()`) vs `math::abs` | `tests/hostmod.rs`, `tests/generics.rs` |
| §12 prelude | `Vec2 Vec3 Vec4 Quat Color Ease Timer Curve Gradient Problem Entity` bare | **imported from their module**: `use math::{Vec3, ..}`, `use time::Timer`, `use editor::{Curve, Gradient, Problem}`, `use ecs::Entity`; Rust types from `bevy` and from the game's module (`@module("volley")` in the interface, `#[gobo(module = "..")]`, default = the crate name); the type definitions stay in the prelude (the VM fast paths stay) and the **import is a per-file syntactic gate** like the std modules' | `tests/hostmod.rs`, bevy tests |
| §6 declarations | keywords `data`, `validate X(self)`, `test "name" {}` | attributes of the new host module `editor`: `@data struct`, `@validate(T) fn`, `@test("name") fn`; with `@range @unit @group @visible_if @was @reload @tool @menu @shortcut` | `tests/hostmod.rs` |
| attributes | imported implicitly or as plain names | **imported with their `@`**: `use ecs::{@system, @behaviour}`, `use editor::{@range}`; companions (`@editor`) come with `@on` | `tests/hostmod.rs` |
| §6.2 fields | `export`/`var`, bare field = `var`, attributes before the modifier | **one rule**: `export` (shown in Details, saved) or `var` (runtime state); a bare behaviour field is `E0267`; in data-like declarations (`@component`, `@resource`, `@message`, `@event`, `@data`) the fields are all exports and the modifier is optional; the modifier comes before the attributes (`export @range(0, 10) x: float`) | `tests/hostmod.rs` |
| hooks | `@on(update) fn update` | `@on(kind)` names the hook, the method can be called anything | `tests/hostmod.rs` |
| §6.4 `@system` | `run_if:` rejected | `@system(Update, after: [..], run_if: f)`: the body starts with `if not f() { return }` | `bevy_gobo/tests/spawn.rs` |
| (new) | | `despawn_all<C>()`, a `@system` command; a trailing `spawn(..)` that nobody uses needs no `;` (fn without a return type, loops, `if` without `else`); the lint `W0305` for a query item the loop never uses; qualified calls of host module functions (`use time`, `time::wait(1.0)`) | tests |
| §12 mechanism | *proposed by the user:* generic host functions in `.goboi` with bounds and a variadic pack, a load-time Rust callback per monomorphized call, `ecs.rs` out of `gobo-core` | **partly**: `hostmod::register` lets a host add a module (functions with a `generic` flag, attributes, methods on `Entity`, types) that the gate, `gobo migrate` and the language server read, and LSP hover/completion come from it; the **lowering pass is still in `gobo-core`** because it shares `EcsInfo` with the schema, the coroutine analysis, the language server and `bevy_gobo`, and the parser reads the shapes `query<..>`, `res<..>()`, `get/has/remove<..>()`. Follow-up bead | `docs/guide/host-modules.md` |
| (new) migration | | `gobo migrate [--interface FILE.goboi]` has L4g rules (token edits from the lossless tree, idempotent) and each old form is an `E0261`/`E0266`/`E0267` with the whole-file migration as its quick fix | `tests/hostmod.rs`, every test, example, corpus file, guide and Volley migrated with it |

## Deviations (L4h)

Findings of the L4h session ([language-l4h.md](language-l4h.md), 2026-12-07): the everyday features of the review of
2026-12-07 (section B, items B1 to B8) and the small L4g leftovers (A4, A5, A7, A15, the `after:`/`before:` did-you-mean).
Guide: [std](guide/std.md) (the reference of every method).

| Where | The proposal / L4g said | L4h found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §12 prelude, lists | free functions called with method syntax (`map`, `filter`, `contains`, ..) | **real `impl<T> [T] { .. }` blocks** written in Gobo (`impl<T> [T]`, `impl<T: Eq> [T]`, `impl<T: Ord> [T]`, `impl<T: Num> [T]`, `impl [string]`, `impl string`, `impl<T> T?`): the parser takes `impl<T> Type`, the method table is keyed `[]`, `?`, `string`, `Vec3`, ..; the prelude's methods are compiled only where called (a hidden type parameter makes them lazy) | `tests/everyday.rs`, `tests/vm.rs` leak checks (a program that does not call them carries nothing of them) |
| §3.2 lists | `push` only | in place (`var` receiver): `pop`, `insert`, `remove`, `clear`, `truncate`, `sort`, `sort_by`, `reverse`; new values: `first`, `last`, `is_empty`, `slice` and `xs[lo..hi]`, `sorted`, `sorted_by`, `reversed`, `min`, `max`, `join`, `clone`; `sum([])` is 0. The in-place ones are built into the checker over **one new VM op** (`ListTrunc`): `var` parameters of heap values (E0126) keep them from being `impl` methods. `sort_by` used to return a new list: that is `sorted_by`. There is no `enumerate()` (`for (i, x) in xs` is the index) | `tests/everyday.rs` |
| §3.2 strings | `len` and `+` only | `contains starts_with ends_with index_of slice trim trim_start trim_end upper lower split replace repeat chars parse_int parse_float to_string is_empty`; **byte indices** (`len()` is bytes, `slice` never cuts a character); eight string ops in the VM (`StrFind`, `StrSlice`, `StrByte`, `StrMap`, `StrParse`, `StrFixed`, `StrPad`, `StrRadix`), the rest is Gobo | `tests/everyday.rs` |
| §3.2 interpolation | `"{hp:0.0}"` promised, ~20 parse errors | **format specs**: `{hp:0.0}` (the proposal's pattern: decimals; `{n:000}` zero-padded), Rust-style `{x:.2}`, `{x:8.1}`, `{s:>8}`, `{s:*^9}`, `{n:+}`, `{n:04}`, `{255:x}`; the lexer makes the spec one token (`FmtSpec`), the checker parses it (`E0156`, one diagnostic); **Display** for `Entity` (`5v1`), the math structs, lists, maps, sets, options and enums, recursively, and `fn to_string(self) -> string` in an `impl` for any struct | `tests/everyday.rs`; the keystroke and `print`/`log::*` filtered paths are unchanged (the gate skips the argument) |
| §3.3 math types | `Vec3(x, y, z)` function, `Vec2 Vec4 Quat Color` structs with no methods | `Vec3` (built into the VM, fast paths untouched) has a **literal** `Vec3 { x: 1.0, y: 2.0, z: 0.0 }`, the positional constructor is **`Vec3::new(x, y, z)`** (one spelling: a function of the type, like `Timer::once`; `Vec3(..)` is `E0113` and `gobo migrate` rewrites it), `zero() one() length_squared() normalize() cross() distance() lerp()`, swizzles `v.xy v.xz v.yz`; `dot(a, b)` / `length(v)` as free functions are the methods `a.dot(b)` / `v.length()`; `Vec2 Vec4 Quat Color` have `new`, `length`, `lerp`, `Quat::identity() from_axis_angle() from_rotation_x/y/z() mul() rotate()`, `Color::srgb() srgba() linear() hex(0x6B9B3A) with_alpha() lerp()` | `tests/everyday.rs`; B1, `vs_lua` numbers in the report |
| §3.2 literals | `#a78bfa` colour literals promised | **implemented**: `#rrggbb` and `#rrggbbaa` (sRGB, converted to linear light when parsed, so it is a constant `export` default of type `Color`) | `tests/everyday.rs`, the lexer fuzz |
| §12 numbers | `x.abs()`, `x.sqrt()`, `a.min(b)`, `a.max(b)` next to `math::abs` | **one form: the `math` function** (generic over ints and floats); the float methods are `E0114`/`E0261` with a migration | `gobo migrate` |
| §12 prelude, `animate` | `animate` was in the prelude; `ease::x` and `Ease::X` | `animate` is **`use time::animate`**; **`Ease::X` is the only spelling** (`ease::x` is migrated) | `tests/coro.rs` |
| §12 frame API | `yield_frame()`, `next_frame()`, `wait_frames(n)`, `time::dt()` | **`wait_frames(n)` and `next_frame()`** (one frame, returns its `dt`); `yield_frame()` is `E0261` and migrated; the injected `dt` stays the dt of hooks, `time::dt()` the host's | migration test |
| §3.2 options | `is_some`, `is_none`, `unwrap` | `unwrap_or`, `map`, `and_then`, `ok_or` (a `Result` has `is_ok`, `is_err`, `unwrap`, `unwrap_or`) | `tests/everyday.rs` |
| §3.2 maps | a missing key trapped with `unwrap of none` | `key "x" not found` | `tests/everyday.rs` |
| diagnostics | a closure body error cascaded into "cannot infer the type parameter" | one diagnostic; `E0152` names the fix (`impl T { fn to_string(self) -> string { .. } }`) | `gobo check` |
| generics | `var` parameters were refused in generic functions | allowed for values that are not heap values (E0126 otherwise), written back like any `var` | `tests/ecs.rs` (`Timer::tick`) |

**Not done** (beads, label `l4h-followup`): `spawn(Ship { speed: 12.0 }, ..)` (needs a host op that carries the export values: the design is in the bead), `remove_res<R>()` (script resources always exist; removal needs an optional-resource design), the generic host-function mechanism (`.117`).

## Deviations (L4i)

Findings of the L4i session ([language-l4i.md](language-l4i.md), 2026-12-07): the design items of the review of 2026-12-07
(section C), the behaviour literal and optional resources, and the first step of the generic host mechanism.
Guides: [behaviours](guide/behaviours.md), [spawning](guide/spawning.md), [host-modules](guide/host-modules.md).

| Where | The proposal / L4h said | L4i found, and the design now is | Why (measured or tested) |
|---|---|---|---|
| §3.5 `may_yield` | inferred over the call graph: a plain `fn` that waits is a coroutine, no `async` colouring | **mandatory marking**: a function that waits, calls a `coro`, or holds `race`/`all`/`wait_until` is declared `coro fn`; a plain `fn` is `E0232` (one per function, quick fix *Declare `f` as `coro`*, `gobo migrate` writes it). A hook, system, closure, `validate` and `@test` still cannot wait (`E0230`) | the author prefers explicit over magic, and an inferred colour changes when a callee three files away is edited; the cost is one word per coroutine. `tests/coro.rs`, LSP `protocol.rs` |
| §3.8 `wait_until(pred)` | a prelude coroutine for a function value; a closure literal rewritten in place | **`wait_until { cond }`, a keyword block** like `race` and `all` (no import; it reads the live instance, which is why it is not a closure); `wait_until(..)` is `E0261` (closure literal and function value are migrated) and leaves the `time` module | a closure captures by value (`.37`); one spelling per concept. `tests/coro.rs` |
| §4 `race`/`all` | keywords (block form) | **stay keywords**; `xs.all(..)` is the list method, a local named `all` works | the branches are statements that suspend, which a closure cannot be (`E0230`); the parser only reads them at the start of an expression before `{` |
| §3.8 `tween` | `tween(place, to, secs, ease)` mutated the place | **`tween(var place, ..)`** and `tween_from(var place, ..)`; the old form is `E0261`, migrated | mutation is always marked. `tests/coro.rs`, `bevy/tests/coro.rs` |
| §6.3 queries in behaviours | **only in a `system`** (L2 limit) | a query works in a system, a hook, a coroutine and a plain function; `removed<C>()` and `despawn_all<C>()` stay system commands; a `mut` query cannot wait in its loop (`E0269`); the access set of a hook is not part of the schedule analysis (a hook runs in the exclusive stage) | `bevy/tests/coro.rs`; Volley's `Fire` resource is gone |
| §6.4 `spawn` | behaviours attach with their default exports | **`spawn(Ship { speed: 12.0 }, ..)` and `e.insert(Ship { .. })`**: the plain `export` fields of the behaviour (the hidden struct `Ship$init`) travel as the payload of `OP_ATTACH` and the host lays them over the defaults; `var` fields, strings and lists are `E0270` | `bevy/tests/spawn.rs` |
| §6.4 `res<R>()` | script resources always exist | **`has_res<R>()` and `remove_res<R>()`** (`OP_REMOVE_RES`, a presence flag per resource kept across reloads); `insert_res` puts one back; reading a removed one traps | `bevy/tests/spawn.rs` |
| §5.1 host binding | a `.goboi` generic with bounds and a variadic pack, a Rust callback per call site | **partly**: the `Lowering` and `HostInfo` traits (`gobo_core::lowering`) are the seam; the pipeline, `may_yield` and the type table go through them. **Not done:** `ecs.rs` is still in `gobo-core`, the parser still reads the shapes `query<..>`/`res<..>()`/.., `Hir::ecs`/`Program::ecs` is typed, and no declared generics or per-call-site callback exist | the exact list of what stays and why is in the host-modules guide; bead `gobo-lb8` |
| tooling | the language server showed the checker's errors | it also shows the `E0261` spellings `gobo migrate` rewrites, with the whole migration as the quick fix; rename puts `@was("old")` after the modifier (`export @was("old") name`) | `protocol.rs` |
| `var` parameters of heap values | `E0126` | **unchanged** (bead `.145`): lifting it needs a move-in, move-out call convention in the VM (the callee's final `rc` register would have to travel back through the return) | see the report, section 4 |

**Not done** (beads, label `l4i-followup`): the crate move and declared generics (`gobo-lb8`), heap `var` parameters (`.145`), the
keystroke cost in `ecs::desugar` (`.146`, measured: it is the behaviours, not the plain functions).
