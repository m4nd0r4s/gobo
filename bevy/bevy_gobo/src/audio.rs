//! The `audio` host module (G2): sound effects, music with a crossfade and three buses.
//!
//! ```gobo
//! use audio::Bus
//! let shoot = asset::audio("audio/shoot.wav")
//! audio::play(shoot, 0.8, 1.0)                    // a sound effect: volume, pitch
//! audio::play_music(asset::audio("audio/music.wav"), 1.5)   // loops; the old track fades out as this one fades in
//! audio::set_volume(Bus::Music, 0.4)
//! audio::set_muted(Bus::Sfx, true)
//!
//! // a sound that goes on until it is stopped (a fire, a hum): it has an id to change or end it by
//! let fire = audio::play_loop(asset::audio("audio/fire.wav"), 0.2, 1.0)
//! audio::set_loop(fire, 0.5, 1.1)        // louder, a little higher
//! audio::stop_loop(fire, 0.3)            // fades out over 0.3 s and goes
//! ```
//!
//! The sounds are Bevy's own: an `AudioPlayer` and `PlaybackSettings` on an entity, so Bevy's audio
//! output plays them (`DefaultPlugins` has it; add `AudioPlugin` to a headless app that wants to
//! hear). Three buses, `Master`, `Sfx` and `Music`, multiply: what you hear is
//! `volume * bus * master`, and a muted bus is silent. A game without an audio output (a headless
//! run, a test) still keeps the books: [`GoboAudio::played`] lists what the scripts asked for.
//!
//! The buses' volumes and mutes are saved by the `save` module as the preferences `prefs.audio.*`.
#![allow(non_snake_case)]
use crate::HostCtx;
use bevy::audio::{
    AudioPlayer, AudioSink, AudioSinkPlayback, AudioSource, PlaybackSettings, Volume,
};
use bevy::prelude::*;
use gobo_core::schema::Value;
use std::collections::HashMap;

/// The three buses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Master = 0,
    Sfx = 1,
    Music = 2,
}

impl Bus {
    pub const ALL: [Bus; 3] = [Bus::Master, Bus::Sfx, Bus::Music];
    pub fn name(self) -> &'static str {
        match self {
            Bus::Master => "Master",
            Bus::Sfx => "Sfx",
            Bus::Music => "Music",
        }
    }
    pub fn from_name(n: &str) -> Option<Bus> {
        Bus::ALL
            .into_iter()
            .find(|b| b.name().eq_ignore_ascii_case(n))
    }
}

/// One sound a script asked for (kept for tests and tools).
#[derive(Clone, Debug, PartialEq)]
pub struct Played {
    pub path: String,
    pub volume: f32,
    pub pitch: f32,
    /// A music track rather than an effect.
    pub music: bool,
}

struct Pending {
    path: String,
    volume: f32,
    pitch: f32,
}

struct MusicRequest {
    path: String,
    fade: f32,
}

/// What a script wants of one looping effect: its sound, its volume and pitch, and whether it is on (target 1) or fading out (target 0).
struct LoopState {
    path: String,
    volume: f32,
    pitch: f32,
    target: f32,
    fade: f32,
}

/// The audio state scripts drive: bus volumes and mutes, what is queued, what was played.
#[derive(Resource)]
pub struct GoboAudio {
    volume: [f32; 3],
    muted: [bool; 3],
    queue: Vec<Pending>,
    music: Option<MusicRequest>,
    stop_music: Option<f32>,
    loops: HashMap<u64, LoopState>,
    next_loop: u64,
    /// The path of the track that is playing (or fading in).
    now_playing: Option<String>,
    /// The last sounds asked for (at most [`GoboAudio::HISTORY`], oldest first).
    pub played: Vec<Played>,
    /// How many sounds were asked for since the start.
    pub total: u64,
    /// Bumped when a volume or a mute changes (the save module watches it).
    pub(crate) version: u64,
}

impl Default for GoboAudio {
    fn default() -> Self {
        GoboAudio {
            volume: [1.0; 3],
            muted: [false; 3],
            queue: Vec::new(),
            music: None,
            stop_music: None,
            loops: HashMap::new(),
            next_loop: 1,
            now_playing: None,
            played: Vec::new(),
            total: 0,
            version: 0,
        }
    }
}

impl GoboAudio {
    pub const HISTORY: usize = 64;

    pub fn volume(&self, bus: Bus) -> f32 {
        self.volume[bus as usize]
    }
    pub fn set_volume(&mut self, bus: Bus, v: f32) {
        let v = if v.is_finite() {
            v.clamp(0.0, 2.0)
        } else {
            1.0
        };
        if self.volume[bus as usize] != v {
            self.volume[bus as usize] = v;
            self.version += 1;
        }
    }
    pub fn is_muted(&self, bus: Bus) -> bool {
        self.muted[bus as usize]
    }
    pub fn set_muted(&mut self, bus: Bus, m: bool) {
        if self.muted[bus as usize] != m {
            self.muted[bus as usize] = m;
            self.version += 1;
        }
    }
    /// What a sound on `bus` is multiplied by: its bus times master, zero when either is muted.
    pub fn gain(&self, bus: Bus) -> f32 {
        let one = |b: Bus| {
            if self.muted[b as usize] {
                0.0
            } else {
                self.volume[b as usize]
            }
        };
        if bus == Bus::Master {
            one(Bus::Master)
        } else {
            one(bus) * one(Bus::Master)
        }
    }
    /// The track that is playing now.
    pub fn music(&self) -> Option<&str> {
        self.now_playing.as_deref()
    }

    fn record(&mut self, p: Played) {
        self.total += 1;
        if self.played.len() >= Self::HISTORY {
            self.played.remove(0);
        }
        self.played.push(p);
    }

    /// Play a sound effect (what `audio::play` does), from Rust.
    pub fn play(&mut self, path: &str, volume: f32, pitch: f32) {
        let volume = volume.max(0.0);
        let pitch = if pitch.is_finite() && pitch > 0.0 {
            pitch
        } else {
            1.0
        };
        self.record(Played {
            path: path.to_string(),
            volume,
            pitch,
            music: false,
        });
        self.queue.push(Pending {
            path: path.to_string(),
            volume,
            pitch,
        });
    }

    /// Start a music track (what `audio::play_music` does), from Rust. The same track again does
    /// nothing; another one crossfades.
    pub fn play_music(&mut self, path: &str, fade: f32) {
        if self.now_playing.as_deref() == Some(path) {
            return;
        }
        self.now_playing = Some(path.to_string());
        self.record(Played {
            path: path.to_string(),
            volume: 1.0,
            pitch: 1.0,
            music: true,
        });
        self.music = Some(MusicRequest {
            path: path.to_string(),
            fade: fade.max(0.0),
        });
    }

    /// Fade the music out.
    pub fn stop_music(&mut self, fade: f32) {
        self.now_playing = None;
        self.music = None;
        self.stop_music = Some(fade.max(0.0));
    }

    /// Start a looping effect on the `Sfx` bus (what `audio::play_loop` does) and give back its id. It plays until [`GoboAudio::stop_loop`].
    pub fn play_loop(&mut self, path: &str, volume: f32, pitch: f32) -> u64 {
        let id = self.next_loop;
        self.next_loop += 1;
        self.record(Played {
            path: path.to_string(),
            volume: volume.max(0.0),
            pitch: clean_pitch(pitch),
            music: false,
        });
        self.loops.insert(
            id,
            LoopState {
                path: path.to_string(),
                volume: volume.max(0.0),
                pitch: clean_pitch(pitch),
                target: 1.0,
                fade: 0.0,
            },
        );
        id
    }

    /// Change the volume and the pitch of a looping effect (an id that is gone does nothing).
    pub fn set_loop(&mut self, id: u64, volume: f32, pitch: f32) {
        if let Some(l) = self.loops.get_mut(&id) {
            if l.target > 0.0 {
                l.volume = volume.max(0.0);
                l.pitch = clean_pitch(pitch);
            }
        }
    }

    /// Fade a looping effect out over `fade` seconds and end it.
    pub fn stop_loop(&mut self, id: u64, fade: f32) {
        if let Some(l) = self.loops.get_mut(&id) {
            l.target = 0.0;
            l.fade = fade.max(0.0);
        }
    }

    /// Is this looping effect still going (not stopped)?
    pub fn is_looping(&self, id: u64) -> bool {
        self.loops.get(&id).is_some_and(|l| l.target > 0.0)
    }

    /// How many looping effects are going or fading out.
    pub fn loop_count(&self) -> usize {
        self.loops.len()
    }
}

fn clean_pitch(pitch: f32) -> f32 {
    if pitch.is_finite() && pitch > 0.0 {
        pitch
    } else {
        1.0
    }
}

/// A music track: it moves `level` towards `target` at `1 / fade` a second.
#[derive(Component)]
pub struct MusicTrack {
    pub level: f32,
    pub target: f32,
    pub fade: f32,
}

/// A sound effect that is playing.
#[derive(Component)]
pub struct SfxSound;

/// A looping effect that is playing: `level` is how far its fade has come (1 is all the way in, 0 is out).
#[derive(Component)]
pub struct LoopSound {
    pub id: u64,
    pub level: f32,
}

fn path_of(v: &Value) -> Option<String> {
    match v {
        Value::Int(i) => gobo_core::assets::path_of(*i as u64),
        Value::Str(s) => Some(s.clone()),
        _ => None,
    }
}

fn bus_of(v: &Value) -> Option<Bus> {
    match v {
        Value::Enum { variant, .. } => Bus::from_name(variant),
        Value::Int(i) => Bus::ALL.get(*i as usize).copied(),
        _ => None,
    }
}

/// Spawn what scripts queued, fade the music and keep the sinks at the bus volume.
fn run_audio(
    mut commands: Commands,
    mut audio: ResMut<GoboAudio>,
    server: Option<Res<AssetServer>>,
    time: Res<Time<Real>>,
    mut tracks: Query<(
        Entity,
        &mut MusicTrack,
        Option<&mut AudioSink>,
        &mut PlaybackSettings,
    )>,
    mut sounds: Query<(Entity, &mut LoopSound, Option<&mut AudioSink>), Without<MusicTrack>>,
) {
    let dt = time.delta_secs();
    // effects (without an asset server there is nothing to play them with: the books are kept)
    let pending = std::mem::take(&mut audio.queue);
    if let Some(server) = &server {
        let gain = audio.gain(Bus::Sfx);
        for p in pending {
            let handle: Handle<AudioSource> = server.load(p.path.clone());
            commands.spawn((
                SfxSound,
                AudioPlayer::new(handle),
                PlaybackSettings::DESPAWN
                    .with_volume(Volume::Linear(p.volume * gain))
                    .with_speed(p.pitch),
            ));
        }
    }
    // music: fade the old tracks out, start the new one
    if let Some(fade) = audio.stop_music.take() {
        for (_, mut t, _, _) in &mut tracks {
            t.target = 0.0;
            t.fade = fade;
        }
    }
    if let Some(req) = audio.music.take() {
        for (_, mut t, _, _) in &mut tracks {
            t.target = 0.0;
            t.fade = req.fade;
        }
        if let Some(server) = &server {
            let handle: Handle<AudioSource> = server.load(req.path);
            let start = if req.fade > 0.0 { 0.0 } else { 1.0 };
            commands.spawn((
                MusicTrack {
                    level: start,
                    target: 1.0,
                    fade: req.fade,
                },
                AudioPlayer::new(handle),
                PlaybackSettings::LOOP.with_volume(Volume::Linear(start * audio.gain(Bus::Music))),
            ));
        }
    }
    // the looping effects: start what has no player, follow the volume and the pitch, fade out and end what was stopped
    let sfx = audio.gain(Bus::Sfx);
    let mut have = Vec::new();
    for (e, mut l, sink) in &mut sounds {
        have.push(l.id);
        let Some(state) = audio.loops.get(&l.id) else {
            commands.entity(e).despawn();
            continue;
        };
        if l.level != state.target {
            let step = if state.fade <= 0.0 { 1.0 } else { dt / state.fade };
            l.level = if l.level < state.target { (l.level + step).min(state.target) } else { (l.level - step).max(state.target) };
        }
        if l.level <= 0.0 && state.target <= 0.0 {
            let id = l.id;
            commands.entity(e).despawn();
            audio.loops.remove(&id);
            continue;
        }
        if let Some(mut s) = sink {
            s.set_volume(Volume::Linear(state.volume * l.level * sfx));
            s.set_speed(state.pitch);
        }
    }
    let gone: Vec<u64> = audio.loops.iter().filter(|(id, l)| !have.contains(id) && l.target <= 0.0).map(|(id, _)| *id).collect();
    for id in gone {
        audio.loops.remove(&id);
    }
    if let Some(server) = &server {
        for (id, state) in audio.loops.iter().filter(|(id, l)| !have.contains(id) && l.target > 0.0) {
            let handle: Handle<AudioSource> = server.load(state.path.clone());
            commands.spawn((
                LoopSound { id: *id, level: 1.0 },
                AudioPlayer::new(handle),
                PlaybackSettings::LOOP.with_volume(Volume::Linear(state.volume * sfx)).with_speed(state.pitch),
            ));
        }
    }
    // the fade and the bus volume of every track
    let bus = audio.gain(Bus::Music);
    for (e, mut t, sink, mut settings) in &mut tracks {
        if t.level != t.target {
            let step = if t.fade <= 0.0 { 1.0 } else { dt / t.fade };
            t.level = if t.level < t.target {
                (t.level + step).min(t.target)
            } else {
                (t.level - step).max(t.target)
            };
        }
        if t.level <= 0.0 && t.target <= 0.0 {
            commands.entity(e).despawn();
            continue;
        }
        let v = Volume::Linear(t.level * bus);
        match sink {
            Some(mut s) => s.set_volume(v),
            None => settings.volume = v,
        }
    }
}

/// The audio state and its system.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<GoboAudio>();
    app.add_systems(Update, run_audio.after(crate::ScriptSet::Update));
}

/// What scripts compile against besides the functions: the `Bus` enum.
pub(crate) fn interface() -> &'static str {
    "@module(\"audio\") enum Bus {\n    Master,\n    Sfx,\n    Music,\n}\n"
}

fn audio(ctx: &HostCtx) -> bevy::ecs::world::Mut<'_, GoboAudio> {
    ctx.world().resource_mut::<GoboAudio>()
}

pub struct AudioApi;
#[gobo::module(name = "audio", ctx = HostCtx)]
impl AudioApi {
    /// Play a sound effect once on the `Sfx` bus. `volume` is 0 to 1 (more is louder), `pitch` 1.0 is the recorded speed.
    #[gobo(values, sig = "(sound: Asset<Audio>, volume: float, pitch: float)")]
    pub fn play(ctx: &mut HostCtx, sound: Value, volume: f64, pitch: f64) {
        match path_of(&sound) {
            Some(p) => audio(ctx).play(&p, volume as f32, pitch as f32),
            None => warn!("audio::play: that is not a sound asset"),
        }
    }
    /// Play a music track on the `Music` bus, looping. The track that is playing fades out over `fade` seconds while this one fades in; the same track again does nothing.
    #[gobo(values, sig = "(track: Asset<Audio>, fade: float)")]
    pub fn play_music(ctx: &mut HostCtx, track: Value, fade: f64) {
        match path_of(&track) {
            Some(p) => audio(ctx).play_music(&p, fade as f32),
            None => warn!("audio::play_music: that is not a sound asset"),
        }
    }
    /// Fade the music out over `fade` seconds.
    pub fn stop_music(ctx: &mut HostCtx, fade: f64) {
        audio(ctx).stop_music(fade as f32);
    }
    /// Start a sound effect that loops on the `Sfx` bus until `stop_loop` (a fire, a hum, a machine). Gives its id, which `set_loop` and `stop_loop` take; 0 when the value is not a sound asset.
    #[gobo(values, sig = "(sound: Asset<Audio>, volume: float, pitch: float) -> int")]
    pub fn play_loop(ctx: &mut HostCtx, sound: Value, volume: f64, pitch: f64) -> i64 {
        match path_of(&sound) {
            Some(p) => audio(ctx).play_loop(&p, volume as f32, pitch as f32) as i64,
            None => {
                warn!("audio::play_loop: that is not a sound asset");
                0
            }
        }
    }
    /// Change the volume and the pitch of a looping effect (the id from `play_loop`). An id that has ended does nothing.
    pub fn set_loop(ctx: &mut HostCtx, id: i64, volume: f64, pitch: f64) {
        audio(ctx).set_loop(id as u64, volume as f32, pitch as f32);
    }
    /// Fade a looping effect out over `fade` seconds and end it.
    pub fn stop_loop(ctx: &mut HostCtx, id: i64, fade: f64) {
        audio(ctx).stop_loop(id as u64, fade as f32);
    }
    /// Is the looping effect with this id still going?
    pub fn is_looping(ctx: &mut HostCtx, id: i64) -> bool {
        audio(ctx).is_looping(id as u64)
    }
    /// Set the volume of a bus, 0 to 1 (up to 2). Saved with the preferences when the game uses `save`.
    #[gobo(values, sig = "(bus: Bus, volume: float)")]
    pub fn set_volume(ctx: &mut HostCtx, bus: Value, volume: f64) {
        if let Some(b) = bus_of(&bus) {
            audio(ctx).set_volume(b, volume as f32);
        }
    }
    /// The volume of a bus.
    #[gobo(values, sig = "(bus: Bus) -> float")]
    pub fn volume(ctx: &mut HostCtx, bus: Value) -> f64 {
        bus_of(&bus).map_or(0.0, |b| f64::from(audio(ctx).volume(b)))
    }
    /// Mute or unmute a bus (muting `Master` silences everything).
    #[gobo(values, sig = "(bus: Bus, muted: bool)")]
    pub fn set_muted(ctx: &mut HostCtx, bus: Value, muted: bool) {
        if let Some(b) = bus_of(&bus) {
            audio(ctx).set_muted(b, muted);
        }
    }
    /// Is the bus muted?
    #[gobo(values, sig = "(bus: Bus) -> bool")]
    pub fn is_muted(ctx: &mut HostCtx, bus: Value) -> bool {
        bus_of(&bus).is_some_and(|b| audio(ctx).is_muted(b))
    }
}
