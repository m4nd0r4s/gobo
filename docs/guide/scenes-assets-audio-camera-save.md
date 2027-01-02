# Scenes, assets, audio, camera and save (G2)

Five host modules that make a game's content and feel scripts' business. `scene` and `asset` live in the crate
**`bevy_gobo_scene`** (it links the Studio's `prism_scene`); `audio`, `camera`, `save` and `app` are in `bevy_gobo` itself and
need no setup (`save` is in memory until you add `GoboSavePlugin`). Every function has a `///` doc in the generated
`host.goboi`, so hover and completion in the editor show what it does.

```rust
app.add_plugins((
    GoboPlugin,
    GoboSavePlugin::new("mygame"),                          // the file: <platform data dir>/mygame/save.ron
    GoboScenePlugin::new("assets").after_spawn(my_hook),    // `scene::` and `asset::` (the hook is optional)
    GoboScriptsPlugin::new("scripts").watch(),
));
```

## `scene`: levels and prefabs

A scene is a `.scene.ron` the Studio wrote: the same file, read by the same code (`prism_scene`: prefabs, variants, instances
with `at:` and `overrides:`, the `parent:` chain), spawned by the same function. A scene loaded at run time is the scene the
Studio opens.

| | |
|---|---|
| `scene::change(path)` | unload the current scene, load this one. Done at the end of the frame; a scene that cannot be read leaves the old one |
| `scene::fade_to(path, seconds)` | the same behind a fade to black and back (a full-screen UI overlay, real time) |
| `scene::load(path) -> Entity`, `scene::unload(root)` | a scene on top of the current one (an overlay, a sub-level) |
| `scene::current() -> string`, `scene::just_loaded() -> bool` | the path (`""` before the first), and true for the frame after a load |
| `scene::instantiate(prefab, at) -> Entity` | spawn a prefab now, at a position |
| `scene::instantiate_with(prefab, at, overrides) -> Entity` | with overrides: `{"root:Bullet.vy": "-5.5"}` sets a field of a component of the prefab's root (the value is RON text, written like in an instance) |
| message `SceneLoaded { entities: int }` | sent when a scene was loaded; `@on(message)` handles it |

**Behaviours attach by themselves.** A scene entity (or a prefab) that lists `"ship::Ship": (speed: 9.0)` gets that behaviour
with those exports after every spawn, `Ref("id")` exports resolved among that spawn's entities. A game attaches nothing in
Rust, and a bullet instantiated later gets its behaviours the same way. The attach happens at the end of the stage, so a
behaviour starts with the next frame's hooks.

**Unloading** despawns the scene's root and every entity marked `SceneMember(root)`, so a HUD node a system lifted out of the
root's hierarchy goes with it. An instantiated prefab is its own root (it is not a child of anything) and goes when you
`despawn` it.

The optional **`after_spawn(hook)`** is called with `(world, flattened scene, root)` after every spawn: what a game adds that a
generic spawner cannot know (Volley puts Prism's `DynamicMaterial3d`, which is not `Reflect`, on its entities).

## `asset`: typed references and data

`Asset<Audio>`, `Asset<Prefab>`, `Asset<Material>` and `Asset<Data>` are one word each (a hash of the path, which the VM can
turn back into the path). The constructors take the path under the asset root:

```gobo
let shot = asset::audio("audio/shoot.wav")                 // Asset<Audio>
let b    = asset::prefab("prefabs/bullet.scene.ron")       // Asset<Prefab>
let m    = asset::material("materials/shard.mat.ron")      // Asset<Material>
let w    = asset::data_file("data/waves/wave_1.data.ron")  // Asset<Data>
```

The same types are what an `export shot: Asset<Prefab>` field holds, and what the Studio's reference field (I6) edits. A
`Data<T>` written in a type position is `Asset<Data>` with `T` checked to exist.

**Data assets as typed values: `asset::bind`.** A data asset (`.data.ron`, with a `type:` and a `parent:` chain) is read into
the script `@resource struct` whose name is its `type:`:

```gobo
@resource struct Wave { march_speed: float = 1.0, fire_gap_max: float = 1.6 }   // data/waves/wave_1.data.ron says type: "Wave"

asset::bind(asset::data_file("data/waves/wave_1.data.ron"))
let speed = res<Wave>().march_speed
```

A field the asset does not list keeps the struct's default; a `parent:` is applied first. **Hot reload:** the files of every
binding are polled twice a second; saving one writes the resource again, with the game running. A `type:` with no resource of
that name, or with two, is an error in the log (`no script @resource struct ...`). *Why not `res<Data<Wave>>`:* typed reads need
host functions generic over a type, which Gobo does not have yet (bead `gobo-lb8`); binding into a resource is the same
value, read the same way.

**A resource cannot hold a `string` or a list** (plain data only), but it can hold an `Asset<Prefab>`: a data asset such as a campaign
names its levels as `level_1: "levels/arena.scene.ron"` in a `@resource struct Campaign { level_1: Asset<Prefab> }`, and
`asset::path(a)` gives the text `scene::change` and `scene::fade_to` take (`""` for none). **One file feeds a resource at a time:** binding
`data/difficulty/hard.data.ron` after `normal.data.ron` (both `type: "Difficulty"`) hands the resource over, and saving `normal` later does
not write it again.

`asset::load(path)` starts loading (a sound, a material; a scene or data file is read), and `asset::ready(path)` says whether
it is there (a scene or data file: its files read; anything else: the asset server has it, or with no asset server, the file
exists).

## `audio`

```gobo
audio::play(asset::audio("audio/shoot.wav"), 0.5, 1.2)     // once, on the sfx bus; volume, pitch
audio::play_music(asset::audio("audio/music.wav"), 1.5)    // loops on the music bus; the old track fades out over 1.5 s while this fades in
audio::stop_music(0.5)
let fire = audio::play_loop(asset::audio("audio/fire.wav"), 0.2, 1.0)   // a sound that goes on (a fire, a hum); gives an id
audio::set_loop(fire, 0.5, 1.1)        // louder and a little higher, while it plays
audio::stop_loop(fire, 0.3)            // fades out over 0.3 s and ends; audio::is_looping(fire) says if it still goes
audio::set_volume(Bus::Music, 0.4)     // Bus::Master, Sfx, Music, Ambience, Voices, Interface; 0 to 1 (each channel is on one bus)
audio::set_muted(Bus::Master, true)    // muting Master silences everything
audio::set_hrtf(true)                   // blows, steps, voices and trades through a head model (headphones); saved as prefs.audio.hrtf
audio::set_mute_unfocused(true)        // silent while the window is behind; saved as prefs.audio.mute_unfocused
```

Bevy's audio does the playing (`AudioPlayer`, `PlaybackSettings`, `AudioSink`); a sound's loudness is its volume times its
bus times Master. A game needs `bevy`'s `wav` (or `vorbis`, `mp3`) feature for the format of its files. `GoboAudio` records
what was asked for (`played`, `total`), which is how a headless test hears a game that has no audio device. The same track again
does nothing, so a restart does not restart the music.

## `camera`

`camera::shake(strength, duration)` kicks the camera (0 to 1, fading linearly over the duration; kicks add up to 1). The
shake is an offset from where the scene put the camera, applied after the frame's own moves and removed at the start of the
next, so it never accumulates and the camera returns exactly. `camera::follow(entity, smoothing)` glides after an entity
keeping the framing it has now (`smoothing` is the seconds to close most of the gap; 0 follows at once), `stop_follow()`
stops. `screen_to_world(pixel)` and `world_to_screen(point)` convert between a window pixel (origin top left, like
`input::mouse_position()`) and the play plane `z = 0`; `screen_to_plane(pixel, z)` for another plane. The camera is the
first active one.

## `save`

```gobo
let best = save::get_int("highscore", 0)
if score > best { save::set_int("highscore", score) }
save::set_float("prefs.audio.music", 0.4)         // a key under `prefs.` is shared by every profile
save::use_profile("ana")                          // another player's progress; preferences stay
let who = save::peek_string("slot-2", "character", "")   // a value of another profile, read without switching to it (peek_int, peek_float, peek_bool too)
let any = save::has_profile("slot-2")             // has that profile progress saved? (one that was only switched to does not)
```

Typed values (`int float bool string`) with a default on the way out, keys are free text, and everything not under `prefs.`
belongs to the current **profile**. The file is RON (`save.ron`) under the platform's data dir (macOS
`~/Library/Application Support/<app>`, Windows `%APPDATA%`, else `$XDG_DATA_HOME` or `~/.local/share`); On a phone it is in the app's own folder, on the web in the browser's `localStorage`. `GOBO_SAVE_PATH`
overrides it (tests), `GoboSavePlugin::new(app).at(path)` too, and `.in_memory()` keeps it off the disk. Writes are coalesced
(half a second) and made on exit; they go through a temporary file and a rename; a file that does not parse is moved to
`save.ron.bad` and the game starts empty. `save::flush()` writes now.

**Input rebinds and volumes are saved without a line of script:** when `GoboSavePlugin` is added, `input::rebind` writes
`prefs.input.<action>` and `audio::set_volume` / `set_muted` write `prefs.audio.<bus>`, and the next run restores them at
startup.

## `app`

`app::env(name, default)` reads an environment variable (empty counts as unset); `app::quit()` ends the game after the frame;
`app::show_window()` shows a window that was created hidden (see the loading screen in [ui.md](ui.md)).
`app::relaunch()` starts the game again (same program, arguments and environment) once this process is gone, and exits: a game whose state lives in memory, another save profile say, comes back clean. Call `save::flush()` first. The environment variable `GOBO_NO_RELAUNCH=1` makes it only exit (tests).

See also [input and states](input-and-states.md), [host modules](host-modules.md) and the [G2 report](../language-g2.md).
