# Gobo G2: `scene`, `asset`, `audio`, `camera`, `save`, and Volley on them (report)

Scope: bead `prism-studio-nq1.123`, the second session of the G-series (*Volley at full scope, written in 100% Gobo plus Prism Studio,
with Rust holding only types*). Reference: [guide/scenes-assets-audio-camera-save.md](guide/scenes-assets-audio-camera-save.md).
Tests: `bevy/bevy_gobo/tests/g2.rs` (9), `bevy/bevy_gobo_scene/tests/scene.rs` (6), `crates/gobo-lsp/tests/g2.rs` (3), Volley's
`cargo test` (5, one of them the whole game headless).

## 1. What was built

**`bevy_gobo_scene`** (new crate; it links the Studio's `prism_scene`, so `bevy_gobo` itself does not). `GoboScenePlugin::new(assets)`
adds the modules `scene` and `asset`, the message `SceneLoaded` and the resource `GoboScenes`. One `Files` loader implements
`SceneLoader` and `DataLoader` over the asset root and re-reads a file whose mtime moved. `scene::change` resolves the new scene
first (so an unreadable one leaves the old), unloads the old, spawns the new with `prism_scene::spawn::spawn_scene`, runs an
optional `after_spawn` hook, marks every spawned entity `SceneMember(root)` (so a HUD node lifted out of the hierarchy still
unloads) and queues the behaviour entries. `scene::instantiate[_with]` builds a one-instance host scene (`at:` is the
`root:Transform.translation` override, the caller's overrides are more), resolves it through the same resolver as an instance in a
file, spawns it under a holder, detaches the prefab's root and drops the holder. **Behaviours attach by themselves:** after the stage,
every scene component whose type contains `::` is `add_behaviour`-ed with the entry's RON, `Ref("id")` resolved among that
spawn's entities (Volley's `attach_behaviours` moved here). `scene::fade_to` is a UI overlay driven by `Time<Real>`.

**`asset`.** `Asset<Audio|Prefab|Material|Data>` words remember their path (`gobo_core::assets::path_of`), constructors
`asset::audio / prefab / material / data_file`. **`Data<T>` is `Asset<Data>` with `T` checked to exist, and reading is `asset::bind`:**
the data asset (its `parent:` chain applied) is written into the script `@resource struct` whose name is its `type:`, and written again
when any file of the chain changes (polled every half second). Deviation from the brief ("typed Gobo values, for example
`Data<Waves>`"): there are no host functions generic over a type yet (bead `gobo-lb8`), so there is no `data::get<Waves>(d)`; the
resource is the typed value and `res<Waves>()` reads it. `asset::load` / `asset::ready` per path.

**`audio`** (Bevy's audio): `play(sound, volume, pitch)`, `play_music(track, fade)` with a crossfade, `stop_music`, `play_loop(sound, volume, pitch)` (gives an id) with `set_loop` / `stop_loop` / `is_looping`, buses Master / Sfx /
Music with `set_volume`, `volume`, `set_muted`, `is_muted`. `GoboAudio` records what was asked for, which is how a headless test
hears a game with no audio device. **`camera`:** `shake(strength, duration)` (the same maths Volley had in Rust, as an offset removed at
the start of the next frame, so the camera returns exactly), `follow(entity, smoothing)`, `stop_follow`, `screen_to_world`,
`screen_to_plane`, `world_to_screen`. **`save`:** `set_*` / `get_*(key, default)` for `int float bool string`, `has`, `forget`,
profiles (`use_profile`, `profile`, `profiles`, `delete_profile`), `flush`; RON under the platform data dir, `GOBO_SAVE_PATH` override,
atomic writes, a corrupt file moved to `.bad`. Keys under `prefs.` are shared by the profiles. **The G1 input rebinds persist through
it** (`prefs.input.<action>`), and so do the bus volumes, restored at startup. **`app`:** `env(name, default)`, `quit()`.

**Docs in the editor.** `///` on a host function now reaches the generated `.goboi` (`HostFnDesc::doc`, `goboi_decl`), so hover and
completion show it. LSP tests check completion after each new module, hover (signature and doc) and that a path where an
`Asset<Audio>` is wanted is an error.

## 2. Volley

`level.rs` (734 lines), the `Shake` and `RestartRound` messages, `Trauma` / `apply_shake`, `BulletLooks` / `dress_bullets`, `Tuned`
and the data polling are gone. `content.rs` (60 lines and tests) keeps the one hook a generic loader cannot know: Prism's
`DynamicMaterial3d` is not `Reflect`. In the scripts: `game.gobo` binds the four data assets (`Difficulty`, `Wave`, `ShipStats`,
`ArenaLimits`, replacing `Tuning` and `Config`) and loads the level on the first frame; **R** is `scene::change(scene::current())`
(the whole level is loaded again, not only the formation); bullets are `scene::instantiate_with(prefab, at, {"root:Bullet.vy": ..})`;
the formation reads each enemy's home slot itself; `camera::shake` replaces the message; sounds play from the scripts; the best score
is `save::get_int("highscore")`, kept per profile and shown in the HUD. Four sounds are **generated** (`tools/gen_sounds.py`, CC0,
0.32 MB). A headless autoplay clears the formation in 13 to 20 s, restarts through the action, and writes `highscore: Int(1200)`.

**Edit to `scripts/director.gobo` (flagged):** the brief said to leave the uncommitted edit alone; `query<mut Director>` is not allowed
(behaviours are not query items), so the wave-times-difficulty fire gaps could not be written from another file. The `Director`'s
`min_gap` / `max_gap` exports now default to 0 and mean "the wave's"; `gap_min()` / `gap_max()` live in `game.gobo`. **Only my hunks
were committed** (the blob was built from `HEAD` plus my edits); the other uncommitted hunk (`@reload(finish)`) is still in the
working tree, next to mine.

## 3. Not done, and gotchas

- `Data<T>` reads are resource binding, not a generic function (`gobo-lb8`); a data asset with two matching resources is an error.
- Scene hot reload (a changed `.scene.ron` while the game runs) is not built; data assets reload.
- `Asset<Material>` / `Asset<Prefab>` / `Asset<Data>` exports are known to the Studio's reference field by name, but `Data<T>` is not
  filtered by `T` there (`kind_fits` takes anything for a kind it does not know).
- `asset::ready` for kinds other than scenes and data needs an `AssetServer` and a prior `asset::load`.
- A host function that fails (`scene::instantiate` of a missing prefab) faults the calling system; there is no `Result` return
  across the host boundary for values-mode functions.
- Behaviours of an instantiated prefab attach at the end of the stage: they have no hooks until the next frame.
- A rebind UI, per-entity data reads, and a `@on(startup)` for free functions (Volley starts from `@on(enter(Round::Playing))`
  guarded by `scene::current() == ""`).
- **A host function must not be named like something the lowering calls by bare name.** `save::remove` broke `e.remove<C>()`, which lowers to a call of `remove(e, C)`; it is `save::forget` now. Bead for a check that names the reserved ones.
- Prism: derive `Reflect` for `DynamicMaterial3d` and `content::dress` goes away.
