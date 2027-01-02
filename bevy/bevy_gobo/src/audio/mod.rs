//! The `audio` host module and the sound engine under it (S1 of the sound sessions).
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
//! # The engine
//!
//! The sounds are played by `bevy_seedling` (the Firewheel engine): a sound is an entity with a
//! `SamplePlayer`, played by a *pool* of voices. [`GoboAudio`] is the one door to all of it: scripts
//! reach it through the `audio` module, Rust through the same methods (and, for what scripts do not
//! need, [`Sound`]: a channel, a place in the world, a priority). Nothing outside this module names
//! the engine, so the day it changes only this module changes.
//!
//! The graph (see [`Channel`] and [`MixState`]): eleven channels, each a pool of voices with its own
//! volume; the world's channels go through a send to **one** shared echo and a low-pass filter per
//! group; the three buses of the script API (`Master`, `Sfx`, `Music`) are volume nodes at the
//! mix's joints, so a change reaches the sounds that already play; a limiter ends the chain. Peak
//! meters on every group (and, when [`GoboAudio::set_loudness`] asks, a loudness analyser on the
//! output) are read each frame into [`GoboAudio::meters`].
//!
//! What it adds over a plain player: positions ([`Place`]; the listener is the hero's head looking
//! where the camera looks, see [`ListenerRig`]), a cap of 48 voices with priorities and a 20 ms
//! fade for the one that is dropped, mix states with a fade ([`GoboAudio::set_state`]), the echo of
//! the place ([`GoboAudio::set_echo`]), preloading ([`GoboAudio::preload`]), loops that start
//! anywhere in the file, one log line per sound (`PV_SOUND_LOG`), and an offline backend
//! ([`OfflineAudio`]).
//!
//! # Backends
//!
//! `GOBO_AUDIO=device` (the default) plays on the output device; `offline` runs the graph by the
//! game's clock with no device and keeps the output ([`OfflineAudio`]); `off` has no engine (the
//! books are kept: [`GoboAudio::played`] lists what the scripts asked for). A game can also insert
//! [`AudioBackend`] before the plugin. The engine only starts when the app has an asset plugin: a
//! bare headless app keeps the books.
//!
//! The buses' volumes and mutes are saved by the `save` module as the preferences `prefs.audio.*`.
#![allow(non_snake_case)]
// without the engine the fields and methods only it reads are unused
#![cfg_attr(not(feature = "audio"), allow(dead_code))]
#[cfg(feature = "audio")]
mod engine;
mod mix;
#[cfg(feature = "audio")]
mod offline;
#[cfg(not(feature = "audio"))]
mod silent;
#[cfg(feature = "audio")]
mod stream;

use crate::HostCtx;
use bevy::prelude::*;
use gobo_core::schema::Value;
use std::collections::HashMap;
use std::io::Write as _;

#[cfg(feature = "audio")]
pub use bevy_seedling::prelude::AudioSample;
#[cfg(feature = "audio")]
pub use engine::{GoboListener, GoboVoice};
pub use mix::{Channel, EchoSettings, Group, MixState, OPEN_HZ, SILENT_DB, default_states};
#[cfg(feature = "audio")]
pub use offline::{BLOCK, OFFLINE_RATE, OfflineAudio, level_db, write_wav};
#[cfg(not(feature = "audio"))]
pub use silent::{
    AudioSample, BLOCK, GoboListener, GoboVoice, OFFLINE_RATE, OfflineAudio, STEM_EXTENSION,
    StreamedOgg, level_db, write_wav,
};
#[cfg(feature = "audio")]
pub use stream::{STEM_EXTENSION, StreamedOgg};

/// What a game's audio is played with (`GOBO_AUDIO` names it when the game does not).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AudioBackend {
    /// The output device.
    #[default]
    Device,
    /// No device: the graph runs by the game's clock and [`OfflineAudio`] keeps what comes out.
    Offline,
    /// No engine at all: only the books are kept.
    Off,
}

impl AudioBackend {
    fn from_env() -> AudioBackend {
        match std::env::var("GOBO_AUDIO").as_deref() {
            Ok("offline") => AudioBackend::Offline,
            Ok("off") | Ok("none") => AudioBackend::Off,
            _ => AudioBackend::Device,
        }
    }
}

/// The buses of the script API: the volume sliders of a game. `Master` is the end of the chain; the others are each a set of channels
/// ([`Channel::bus`]): `Sfx` the effects (blows, steps, the trades, the hero's own, the legacy `audio::play`), `Music` the music and its stingers,
/// `Ambience` the beds and the scattered sounds, `Voices` the creatures, `Interface` the interface sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    Master = 0,
    Sfx = 1,
    Music = 2,
    Ambience = 3,
    Voices = 4,
    Interface = 5,
}

impl Bus {
    pub const COUNT: usize = 6;
    pub const ALL: [Bus; 6] = [
        Bus::Master,
        Bus::Sfx,
        Bus::Music,
        Bus::Ambience,
        Bus::Voices,
        Bus::Interface,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Bus::Master => "Master",
            Bus::Sfx => "Sfx",
            Bus::Music => "Music",
            Bus::Ambience => "Ambience",
            Bus::Voices => "Voices",
            Bus::Interface => "Interface",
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

/// Where a sound is.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Place {
    /// Nowhere: it comes from the front, at its volume (the interface, the hero's own sounds).
    #[default]
    None,
    /// A point in the world.
    At(Vec3),
    /// An entity: the sound follows it.
    On(Entity),
}

/// How a sound fades with distance: full volume up to `min`, then 6 dB less for each doubling
/// (times `rolloff`), the highs going first; beyond `max` it is out of earshot and not played.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spatial {
    pub min: f32,
    pub max: f32,
    pub rolloff: f32,
    /// How much of the highs a source loses at `max`, 0 to 1 (0: none, 0.5: down to about 3.5 kHz, 1: down to 600 Hz).
    pub muffle: f32,
}

impl Default for Spatial {
    fn default() -> Self {
        Spatial {
            min: 2.0,
            max: 40.0,
            rolloff: 1.0,
            muffle: 0.5,
        }
    }
}

/// From where a channel's sounds are judged: the distance, the loss of level and the side. `Ears` is the listener (the hero's head). `Camera(pull)` is a point on the way from
/// the ears to the active camera, `pull` metres out (or the camera itself when it is nearer): in third person a footfall at the hero's feet is as far as that point is from the
/// feet, and not a hand's breadth from the ears. A far camera (the game's is an orthographic one, 70 m off) is why the point is held at `pull` and not at the camera.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Vantage {
    #[default]
    Ears,
    Camera(f32),
}

/// What a wall, a door or a roof does to a sound on its way to the listener: a loss in dB and a low-pass cut-off in Hz.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Occlusion {
    pub db: f32,
    pub hz: f32,
}

impl Occlusion {
    /// Nothing in the way.
    pub const NONE: Occlusion = Occlusion {
        db: 0.0,
        hz: OPEN_HZ,
    };
    pub fn new(db: f32, hz: f32) -> Occlusion {
        Occlusion {
            db,
            hz: hz.clamp(20.0, OPEN_HZ),
        }
    }
    /// Two things in the way: the losses add up and the lower cut-off wins.
    pub fn and(self, other: Occlusion) -> Occlusion {
        Occlusion {
            db: self.db + other.db,
            hz: self.hz.min(other.hz),
        }
    }
    pub fn is_none(&self) -> bool {
        self.db == 0.0 && self.hz >= OPEN_HZ
    }
}

impl Default for Occlusion {
    fn default() -> Self {
        Occlusion::NONE
    }
}

/// What stands between the listener and a source (the game's spaces, its walls): asked when a sound with a place starts and, for a loop, all the time.
pub trait Occluder: Send + Sync + 'static {
    fn between(&self, listener: Vec3, source: Vec3) -> Occlusion;
}

/// A sound with everything a game can say about it. `audio::play` is
/// `Sound::new(path).volume(v).pitch(p)` on the `Sfx` channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub path: String,
    pub volume: f32,
    pub pitch: f32,
    pub channel: Channel,
    pub place: Place,
    /// More stays when the 48 voices are busy (`None`: the channel's own).
    pub priority: Option<i32>,
    pub spatial: Spatial,
    /// A loop starts anywhere in the file (so that two of them never beat), a sound does not.
    pub random_start: bool,
    /// The sound bank this came from, if any (what the log and the voice list show, and what a [`VoiceLimit`] counts).
    pub bank: Option<String>,
    /// Which variation or layer of the bank it is (the log shows it).
    pub detail: String,
    /// How many of the bank may sound at once and how often (set by the bank).
    pub limit: Option<VoiceLimit>,
    /// A loss and a cut-off the game puts on this sound by hand (a bed heard from inside a house). A loop can change it with [`GoboAudio::set_loop_shape`].
    pub occlusion: Occlusion,
    /// A low-pass cut-off by a parameter of the bank (rain that is heavier is brighter): `OPEN_HZ` is none.
    pub cutoff_hz: f32,
    /// The walls the game's [`Occluder`] knows hold this sound back.
    pub occludable: bool,
    /// From where this sound is judged when it is not as its channel says (`None`: the channel's own, `define_vantage`). A bench places its blows already for the ears and asks for `Vantage::Ears`.
    pub vantage: Option<Vantage>,
}

/// What a sound bank says about its own voices.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceLimit {
    /// The most voices of the bank sounding at the same time (0: no limit).
    pub max: usize,
    /// The least time, in seconds, between two starts of the bank (0: none).
    pub min_interval: f32,
    /// When `max` is reached: the oldest voice of the bank goes (`true`) or the new sound is not played (`false`).
    pub steal_oldest: bool,
}

/// One sounding voice, for the panels and the tests.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceInfo {
    pub id: u64,
    pub bank: Option<String>,
    pub path: String,
    pub channel: Channel,
    pub priority: i32,
    /// Metres from the listener, for a sound that has a place.
    pub distance: Option<f32>,
    /// Where it sounds from, for a sound that has a place (the debug tools draw it).
    pub at: Option<Vec3>,
    /// What holds it back now (the walls between it and the listener, what the game put on it).
    pub shaped: Occlusion,
}

impl Sound {
    pub fn new(path: &str) -> Sound {
        Sound {
            path: path.to_string(),
            volume: 1.0,
            pitch: 1.0,
            channel: Channel::Sfx,
            place: Place::None,
            priority: None,
            spatial: Spatial::default(),
            random_start: false,
            bank: None,
            detail: String::new(),
            limit: None,
            occlusion: Occlusion::NONE,
            cutoff_hz: OPEN_HZ,
            occludable: false,
            vantage: None,
        }
    }
    pub fn occlusion(mut self, o: Occlusion) -> Sound {
        self.occlusion = o;
        self
    }
    pub fn cutoff(mut self, hz: f32) -> Sound {
        self.cutoff_hz = hz.clamp(20.0, OPEN_HZ);
        self
    }
    pub fn occludable(mut self, yes: bool) -> Sound {
        self.occludable = yes;
        self
    }
    /// Judge this sound from elsewhere than its channel does (`Vantage::Ears` for a place that is already the ears' own).
    pub fn heard_from(mut self, vantage: Vantage) -> Sound {
        self.vantage = Some(vantage);
        self
    }
    pub fn volume(mut self, v: f32) -> Sound {
        self.volume = v.max(0.0);
        self
    }
    pub fn pitch(mut self, p: f32) -> Sound {
        self.pitch = clean_pitch(p);
        self
    }
    pub fn on(mut self, channel: Channel) -> Sound {
        self.channel = channel;
        self
    }
    pub fn at(mut self, point: Vec3) -> Sound {
        self.place = Place::At(point);
        self
    }
    pub fn following(mut self, entity: Entity) -> Sound {
        self.place = Place::On(entity);
        self
    }
    pub fn priority(mut self, p: i32) -> Sound {
        self.priority = Some(p);
        self
    }
    pub fn spatial(mut self, s: Spatial) -> Sound {
        self.spatial = s;
        self
    }
    pub fn random_start(mut self) -> Sound {
        self.random_start = true;
        self
    }
    /// Say which bank (and which variation) this is.
    pub fn from_bank(mut self, bank: &str, detail: &str, limit: Option<VoiceLimit>) -> Sound {
        self.bank = Some(bank.to_string());
        self.detail = detail.to_string();
        self.limit = limit;
        self
    }
}

/// Where the listener is: a point and a direction. The hero's head looking where the camera looks:
/// what hits near you stays loud with the camera far away, and the side of a sound follows what you
/// see. With no rig the listener is the active camera.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ListenerRig {
    /// The entity the ears are on (its world position), `None`: the camera.
    pub head: Option<Entity>,
    /// Added to the head's position (up to the ears).
    pub offset: Vec3,
    /// The entity whose orientation the listener takes, `None`: the camera.
    pub facing: Option<Entity>,
}

/// The levels of the last frame: peak (dBFS, left and right) of every group, of the output after
/// the mix's joints, and its loudness (LUFS).
#[derive(Clone, Debug, PartialEq)]
pub struct Meters {
    pub group_peak_db: [[f32; 2]; Group::COUNT],
    /// The same for each channel, while [`GoboAudio::set_channel_meters`] is on.
    pub channel_peak_db: [[f32; 2]; Channel::COUNT],
    pub momentary_lufs: f32,
    pub short_term_lufs: f32,
    pub true_peak_db: f32,
}

impl Default for Meters {
    fn default() -> Self {
        Meters {
            group_peak_db: [[f32::NEG_INFINITY; 2]; Group::COUNT],
            channel_peak_db: [[f32::NEG_INFINITY; 2]; Channel::COUNT],
            momentary_lufs: f32::NEG_INFINITY,
            short_term_lufs: f32::NEG_INFINITY,
            true_peak_db: f32::NEG_INFINITY,
        }
    }
}

/// What the engine counts: for the debug panel and the verdict.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioStats {
    /// Voices playing now.
    pub voices: usize,
    /// The most voices at once since the start.
    pub peak_voices: usize,
    /// Voices dropped to make room for a more important sound.
    pub stolen: u64,
    /// Sounds not played: the 48 voices were busy with more important ones, or the sound was out of earshot.
    pub dropped: u64,
    /// Sounds a bank did not play because of its own rules (too soon after the last, too many at once).
    pub limited: u64,
    /// Milliseconds from asking for a sound to its first block on the audio thread (the last 256 sounds).
    pub latency_ms: Vec<f32>,
}

impl AudioStats {
    /// `(min, mean, max)` of the latencies kept, in milliseconds.
    pub fn latency_summary(&self) -> Option<(f32, f32, f32)> {
        if self.latency_ms.is_empty() {
            return None;
        }
        let min = self
            .latency_ms
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        let max = self.latency_ms.iter().copied().fold(0.0, f32::max);
        let mean = self.latency_ms.iter().sum::<f32>() / self.latency_ms.len() as f32;
        Some((min, mean, max))
    }
}

/// The most voices at once, all channels together.
pub const MAX_VOICES: usize = 48;

pub(crate) struct Pending {
    pub(crate) id: u64,
    pub(crate) sound: Sound,
    /// When the game asked (the clock of the latency count).
    pub(crate) asked: bevy::platform::time::Instant,
}

pub(crate) struct MusicRequest {
    pub(crate) path: String,
    pub(crate) fade: f32,
}

/// What a script wants of one looping effect: its sound, and whether it is on (target 1) or fading out (target 0).
pub(crate) struct LoopState {
    pub(crate) sound: Sound,
    pub(crate) target: f32,
    pub(crate) fade: f32,
}

/// A fade between two mix states.
pub(crate) struct MixRun {
    pub(crate) from: MixState,
    pub(crate) to: MixState,
    pub(crate) at: f32,
    pub(crate) fade: f32,
    pub(crate) now: MixState,
    pub(crate) name: String,
}

pub(crate) struct EchoRun {
    pub(crate) from: EchoSettings,
    pub(crate) to: EchoSettings,
    pub(crate) at: f32,
    pub(crate) fade: f32,
    pub(crate) now: EchoSettings,
}

/// A lowering of some channels while something happens (a heavy blow on the hero, a stinger, a confirmation in the interface):
/// the channels go down by `db` in `attack` seconds, stay there for `hold` seconds (or for as long as a voice plays on `while_playing`)
/// and come back in `release`. It sits on top of the mix state, so it works in every state; several ducks add up.
#[derive(Clone, Debug, PartialEq)]
pub struct DuckSpec {
    /// What goes down and by how much (dB, negative).
    pub channels: Vec<(Channel, f32)>,
    pub attack: f32,
    pub hold: f32,
    pub release: f32,
    /// Duck for as long as any voice plays on this channel (the stinger over the music), the hold counting from the end of the last.
    pub while_playing: Option<Channel>,
}

impl DuckSpec {
    pub fn new(attack: f32, hold: f32, release: f32) -> DuckSpec {
        DuckSpec {
            channels: Vec::new(),
            attack,
            hold,
            release,
            while_playing: None,
        }
    }
    pub fn lower(mut self, channel: Channel, db: f32) -> DuckSpec {
        self.channels.push((channel, db));
        self
    }
    pub fn while_playing(mut self, channel: Channel) -> DuckSpec {
        self.while_playing = Some(channel);
        self
    }
}

/// A duck that is defined: how far it is down (0 up, 1 all the way) and for how much longer it holds.
#[derive(Clone, Debug)]
pub(crate) struct DuckRun {
    pub(crate) spec: DuckSpec,
    pub(crate) level: f32,
    pub(crate) hold_left: f32,
}

/// What the game's windows and settings add to the buses besides their volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listening {
    /// Spatial voices of the blows, steps, creatures and trades are heard through a head model (HRTF): for headphones.
    pub hrtf: bool,
    /// No sound while the window is not the one in front.
    pub mute_unfocused: bool,
}

/// The audio state scripts (and Rust) drive: bus volumes and mutes, what is queued, what was played.
#[derive(Resource)]
pub struct GoboAudio {
    pub(crate) volume: [f32; Bus::COUNT],
    pub(crate) muted: [bool; Bus::COUNT],
    pub(crate) queue: Vec<Pending>,
    pub(crate) music: Option<MusicRequest>,
    pub(crate) stop_music: Option<f32>,
    pub(crate) loops: HashMap<u64, LoopState>,
    /// Where the sampler of each looping effect is, in seconds of its file (read from the sampler every frame).
    pub(crate) playheads: HashMap<u64, f64>,
    next_loop: u64,
    next_voice: u64,
    /// The path of the track that is playing (or fading in).
    now_playing: Option<String>,
    /// The last sounds asked for (at most [`GoboAudio::HISTORY`], oldest first).
    pub played: Vec<Played>,
    /// How many sounds were asked for since the start.
    pub total: u64,
    /// Bumped when a volume or a mute changes (the save module watches it).
    pub(crate) version: u64,
    states: HashMap<String, MixState>,
    pub(crate) mix: MixRun,
    pub(crate) echo: EchoRun,
    pub(crate) listener: ListenerRig,
    pub(crate) preload: Vec<String>,
    pub(crate) handles: HashMap<String, Handle<AudioSample>>,
    /// The levels of the last frame.
    pub meters: Meters,
    pub(crate) loudness_on: bool,
    pub(crate) channel_meters_on: bool,
    /// The counters.
    pub stats: AudioStats,
    pub(crate) log: SoundLog,
    /// Where the listener is now.
    pub(crate) listener_at: Vec3,
    pub(crate) listener_rot: Quat,
    /// A loop's new position, to be applied (id, point).
    pub(crate) loop_moves: Vec<(u64, Vec3)>,
    /// When each bank last started a sound (seconds of the real clock), for its minimum interval.
    pub(crate) bank_last: HashMap<String, f32>,
    /// What sounds now (refreshed every frame).
    pub voices: Vec<VoiceInfo>,
    /// Channels silenced by hand, and the one channel heard alone (the debug panel; the mix state is left as it is).
    pub channel_muted: [bool; Channel::COUNT],
    pub channel_solo: Option<Channel>,
    /// The ducks (by name), how far down each channel is by them now (dB), and the settings the player can change.
    pub(crate) ducks: HashMap<String, DuckRun>,
    pub duck_db: [f32; Channel::COUNT],
    /// How much of each world channel goes to the echo (dB; `None`: none). Starts as `Channel::echo_send_db`.
    pub(crate) sends: [Option<f32>; Channel::COUNT],
    /// A fixed gain per channel (dB) added to every mix state: the balance of the game, which no state has to repeat.
    pub(crate) trim_db: [f32; Channel::COUNT],
    /// From where each channel is judged (`define_vantage`).
    pub(crate) vantage: [Vantage; Channel::COUNT],
    /// Where the active camera is (the listener's place when there is no camera).
    pub(crate) camera_at: Vec3,
    /// The volumes a game starts a player with and the version of that choice (`set_default_volumes`); applied once, by `save.rs` or by the engine when there is no save.
    pub(crate) defaults: Option<(u32, Vec<(Bus, f32)>)>,
    pub(crate) listening: Listening,
    /// Is the game window in front? (Read from the primary window; a test sets it by hand.)
    pub(crate) focused: bool,
    /// What the game's walls do to a sound (see [`Occluder`]).
    pub(crate) occluder: Option<std::sync::Arc<dyn Occluder>>,
}

impl Default for GoboAudio {
    fn default() -> Self {
        let mut states = HashMap::new();
        for (name, state) in default_states() {
            states.insert(name.to_string(), state);
        }
        GoboAudio {
            volume: [1.0; Bus::COUNT],
            muted: [false; Bus::COUNT],
            channel_muted: [false; Channel::COUNT],
            channel_solo: None,
            ducks: HashMap::new(),
            duck_db: [0.0; Channel::COUNT],
            sends: {
                let mut sends = [None; Channel::COUNT];
                for c in Channel::ALL {
                    sends[c.index()] = c.echo_send_db();
                }
                sends
            },
            trim_db: [0.0; Channel::COUNT],
            vantage: [Vantage::Ears; Channel::COUNT],
            camera_at: Vec3::ZERO,
            defaults: None,
            listening: Listening {
                hrtf: false,
                mute_unfocused: false,
            },
            focused: true,
            queue: Vec::new(),
            music: None,
            stop_music: None,
            loops: HashMap::new(),
            playheads: HashMap::new(),
            next_loop: 1,
            next_voice: 1,
            now_playing: None,
            played: Vec::new(),
            total: 0,
            version: 0,
            states,
            mix: MixRun {
                from: MixState::default(),
                to: MixState::default(),
                at: 0.0,
                fade: 0.0,
                now: MixState::default(),
                name: "normal".into(),
            },
            echo: EchoRun {
                from: EchoSettings::OPEN,
                to: EchoSettings::OPEN,
                at: 0.0,
                fade: 0.0,
                now: EchoSettings::OPEN,
            },
            listener: ListenerRig::default(),
            preload: Vec::new(),
            handles: HashMap::new(),
            meters: Meters::default(),
            loudness_on: false,
            channel_meters_on: false,
            stats: AudioStats::default(),
            log: SoundLog::from_env(),
            listener_at: Vec3::ZERO,
            listener_rot: Quat::IDENTITY,
            loop_moves: Vec::new(),
            bank_last: HashMap::new(),
            voices: Vec::new(),
            occluder: None,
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
    /// What the volume of a channel is multiplied by: its bus times master, zero when either is muted (the debug mute and solo are apart).
    pub fn channel_gain(&self, c: Channel) -> f32 {
        self.gain(c.bus())
    }
    /// How much of a world channel goes to the echo of the place (dB; `None` or below -80: none). A close sound is sent little, so that the echo colours the place and
    /// does not make a room of it.
    pub fn define_send(&mut self, channel: Channel, db: Option<f32>) {
        if channel.group() == Group::World {
            self.sends[channel.index()] = db.filter(|d| *d > SILENT_DB);
        }
    }
    /// A fixed gain for a channel (dB), on top of every mix state and duck.
    pub fn define_trim(&mut self, channel: Channel, db: f32) {
        self.trim_db[channel.index()] = db.clamp(-40.0, 24.0);
    }
    pub fn trim(&self, channel: Channel) -> f32 {
        self.trim_db[channel.index()]
    }
    /// From where the sounds of a world channel with a place are judged (`Vantage::Camera`: the distance, the level and the side are a point towards the camera's, whatever the listener is).
    pub fn define_vantage(&mut self, channel: Channel, vantage: Vantage) {
        if channel.group() == Group::World {
            self.vantage[channel.index()] = vantage;
        }
    }
    pub fn vantage(&self, channel: Channel) -> Vantage {
        self.vantage[channel.index()]
    }
    /// The point a channel is judged from: the ears, or `pull` metres from them towards the camera.
    pub fn vantage_point(&self, channel: Channel) -> Vec3 {
        self.point_of(self.vantage[channel.index()])
    }
    /// The point a vantage is: the ears, or `pull` metres from them towards the camera (or the camera itself when it is nearer).
    pub fn point_of(&self, vantage: Vantage) -> Vec3 {
        match vantage {
            Vantage::Ears => self.listener_at,
            Vantage::Camera(pull) => {
                let to = self.camera_at - self.listener_at;
                let d = to.length();
                if d <= pull.max(0.0) || d < 1e-3 {
                    self.camera_at
                } else {
                    self.listener_at + to / d * pull.max(0.0)
                }
            }
        }
    }
    /// Where the active camera is.
    pub fn camera_at(&self) -> Vec3 {
        self.camera_at
    }
    /// The echo send of a channel (dB).
    pub fn send_db(&self, channel: Channel) -> Option<f32> {
        self.sends[channel.index()]
    }
    /// The volumes a player starts with (`version` goes up when the choice changes). A bus a player never moved takes its default; one saved at the old default
    /// (full, 1.0) under an older version takes the new one; one the player moved to something else is left. Applied once the save is read (see `save.rs`).
    pub fn set_default_volumes(&mut self, version: u32, volumes: &[(Bus, f32)]) {
        self.defaults = Some((version, volumes.to_vec()));
    }
    /// Define a duck (see [`DuckSpec`]); the same name again replaces it.
    pub fn define_duck(&mut self, name: &str, spec: DuckSpec) {
        match self.ducks.get_mut(name) {
            Some(run) => run.spec = spec,
            None => {
                self.ducks.insert(
                    name.to_string(),
                    DuckRun {
                        spec,
                        level: 0.0,
                        hold_left: 0.0,
                    },
                );
            }
        }
    }
    /// Start a duck: its channels go down now and stay for the hold. False when there is no duck of that name.
    pub fn duck(&mut self, name: &str) -> bool {
        match self.ducks.get_mut(name) {
            Some(run) => {
                run.hold_left = run.hold_left.max(run.spec.hold + run.spec.attack);
                true
            }
            None => false,
        }
    }
    /// The ducks that are down or going down now: name and how far (0 to 1).
    pub fn ducking(&self) -> Vec<(String, f32)> {
        let mut v: Vec<(String, f32)> = self
            .ducks
            .iter()
            .filter(|(_, r)| r.level > 0.001 || r.hold_left > 0.0)
            .map(|(n, r)| (n.clone(), r.level))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }
    pub fn listening(&self) -> Listening {
        self.listening
    }
    /// HRTF for the voices that start after this (what plays already goes on as it is).
    pub fn set_hrtf(&mut self, on: bool) {
        if self.listening.hrtf != on {
            self.listening.hrtf = on;
            self.version += 1;
        }
    }
    pub fn set_mute_unfocused(&mut self, on: bool) {
        if self.listening.mute_unfocused != on {
            self.listening.mute_unfocused = on;
            self.version += 1;
        }
    }
    /// Tell the engine whether the window is in front (it reads the primary window by itself; this is for a game with no window and for tests).
    pub fn set_focused(&mut self, yes: bool) {
        self.focused = yes;
    }
    pub fn focused(&self) -> bool {
        self.focused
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
        self.play_sound(Sound::new(path).volume(volume).pitch(pitch));
    }

    /// Play a sound with everything a game can say about it; gives its voice number (what the log shows).
    pub fn play_sound(&mut self, sound: Sound) -> u64 {
        let id = self.next_voice;
        self.next_voice += 1;
        self.record(Played {
            path: sound.path.clone(),
            volume: sound.volume,
            pitch: sound.pitch,
            music: false,
        });
        self.queue.push(Pending {
            id,
            sound,
            asked: bevy::platform::time::Instant::now(),
        });
        id
    }

    /// Play a sound at a point of the world on `channel` (a blow, a footstep).
    pub fn play_at(
        &mut self,
        path: &str,
        volume: f32,
        pitch: f32,
        channel: Channel,
        point: Vec3,
    ) -> u64 {
        self.play_sound(
            Sound::new(path)
                .volume(volume)
                .pitch(pitch)
                .on(channel)
                .at(point),
        )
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

    /// Start a looping effect on the `Sfx` channel (what `audio::play_loop` does) and give back its id. It plays until [`GoboAudio::stop_loop`].
    pub fn play_loop(&mut self, path: &str, volume: f32, pitch: f32) -> u64 {
        self.loop_sound(Sound::new(path).volume(volume).pitch(pitch))
    }

    /// Start a looping sound with everything a game can say about it (a place, a channel).
    pub fn loop_sound(&mut self, sound: Sound) -> u64 {
        let id = self.next_loop;
        self.next_loop += 1;
        self.record(Played {
            path: sound.path.clone(),
            volume: sound.volume,
            pitch: sound.pitch,
            music: false,
        });
        self.loops.insert(
            id,
            LoopState {
                sound,
                target: 1.0,
                fade: 0.0,
            },
        );
        id
    }

    /// Change the volume and the pitch of a looping effect (an id that is gone does nothing).
    pub fn set_loop(&mut self, id: u64, volume: f32, pitch: f32) {
        if let Some(l) = self.loops.get_mut(&id)
            && l.target > 0.0
        {
            l.sound.volume = volume.max(0.0);
            l.sound.pitch = clean_pitch(pitch);
        }
    }

    /// Change what a loop is held back by (a loss, a cut-off) and its own cut-off. Both glide: the change is heard over a third of a second.
    pub fn set_loop_shape(&mut self, id: u64, occlusion: Occlusion, cutoff_hz: f32) {
        if let Some(l) = self.loops.get_mut(&id)
            && l.target > 0.0
        {
            l.sound.occlusion = occlusion;
            l.sound.cutoff_hz = cutoff_hz.clamp(20.0, OPEN_HZ);
        }
    }

    /// Say what stands between the listener and a source: a sound that is `occludable` and has a place asks it when it starts, a loop all the time.
    pub fn set_occluder(&mut self, occluder: std::sync::Arc<dyn Occluder>) {
        self.occluder = Some(occluder);
    }

    /// Move a looping sound that has a place.
    pub fn set_loop_at(&mut self, id: u64, point: Vec3) {
        if self.loops.contains_key(&id) {
            self.loop_moves.push((id, point));
        }
    }

    /// Fade a looping effect out over `fade` seconds and end it.
    pub fn stop_loop(&mut self, id: u64, fade: f32) {
        if let Some(l) = self.loops.get_mut(&id) {
            l.target = 0.0;
            l.fade = fade.max(0.0);
        }
    }

    /// Where a looping effect is in its file, in seconds (the sampler's own count, which wraps at each turn of the loop when the length is known). `None` until the voice has a sampler.
    /// Stems of a track that began in the same frame are on the same frame of their files, so one of them says where all are.
    pub fn loop_playhead(&self, id: u64) -> Option<f64> {
        self.playheads.get(&id).copied()
    }

    /// Is this looping effect still going (not stopped)?
    pub fn is_looping(&self, id: u64) -> bool {
        self.loops.get(&id).is_some_and(|l| l.target > 0.0)
    }

    /// How many looping effects are going or fading out.
    pub fn loop_count(&self) -> usize {
        self.loops.len()
    }

    /// Load a sound now so that its first use does not wait for the disk. Kept loaded for good.
    pub fn preload(&mut self, path: &str) {
        if !self.preload.iter().any(|p| p == path) && !self.handles.contains_key(path) {
            self.preload.push(path.to_string());
        }
    }

    /// Preload every sound (`wav`, `ogg`) in `dir` (a folder of the assets, e.g. `assets/audio`), as
    /// paths starting with `prefix` (`"audio"`). Gives how many.
    pub fn preload_dir(&mut self, dir: &std::path::Path, prefix: &str) -> usize {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|f| f.ends_with(".wav") || f.ends_with(".ogg"))
            .collect();
        names.sort();
        for f in &names {
            self.preload(&format!("{prefix}/{f}"));
        }
        names.len()
    }

    /// Is this sound loaded (preloaded and ready to start in the same frame as others)?
    pub fn is_loaded(&self, path: &str, assets: &Assets<AudioSample>) -> bool {
        self.handles
            .get(path)
            .is_some_and(|h| assets.contains(h.id()))
    }

    /// How many preloaded sounds are decoded and ready.
    pub fn preloaded(&self, assets: &Assets<AudioSample>) -> usize {
        self.handles
            .values()
            .filter(|h| assets.contains(h.id()))
            .count()
    }

    /// Define (or replace) a mix state.
    pub fn define_state(&mut self, name: &str, state: MixState) {
        self.states.insert(name.to_string(), state);
    }

    /// Move the mix to a state over `fade` seconds (an unknown name does nothing and says so).
    pub fn set_state(&mut self, name: &str, fade: f32) -> bool {
        let Some(to) = self.states.get(name).cloned() else {
            warn!("audio: there is no mix state '{name}'");
            return false;
        };
        self.mix_to(name, to, fade);
        true
    }

    /// Move the mix to a setting that has no name.
    pub fn mix_to(&mut self, name: &str, to: MixState, fade: f32) {
        self.mix.from = self.mix.now.clone();
        self.mix.to = to;
        self.mix.at = 0.0;
        self.mix.fade = fade.max(0.0);
        self.mix.name = name.to_string();
    }

    /// The mix state the mix is heading to (or has reached).
    pub fn state_name(&self) -> &str {
        &self.mix.name
    }

    /// The setting of the mix right now (a fade in progress is in between).
    pub fn mix_now(&self) -> &MixState {
        &self.mix.now
    }

    /// Move the echo to the one of a place over `fade` seconds (0.6 for a change of place).
    pub fn set_echo(&mut self, to: EchoSettings, fade: f32) {
        self.echo.from = self.echo.now;
        self.echo.to = to;
        self.echo.at = 0.0;
        self.echo.fade = fade.max(0.0);
    }

    /// The echo right now.
    pub fn echo_now(&self) -> EchoSettings {
        self.echo.now
    }

    /// Say where the listener is (see [`ListenerRig`]).
    pub fn set_listener(&mut self, rig: ListenerRig) {
        self.listener = rig;
    }

    /// Turn the meter of each channel on or off (a debug panel shows them; they read nothing while off).
    pub fn set_channel_meters(&mut self, on: bool) {
        self.channel_meters_on = on;
    }

    /// Whether the loudness analyser is on.
    pub fn loudness_is_on(&self) -> bool {
        self.loudness_on
    }

    /// Turn the loudness analyser (LUFS and true peak in [`GoboAudio::meters`]) on or off. It is off
    /// by default: it costs more CPU than 40 voices, so only a panel that shows it should ask.
    pub fn set_loudness(&mut self, on: bool) {
        self.loudness_on = on;
    }

    /// Where the listener is now.
    /// Which way the listener faces (a rotation: forward is -Z, right is +X).
    pub fn listener_rotation(&self) -> Quat {
        self.listener_rot
    }
    pub fn listener_at(&self) -> Vec3 {
        self.listener_at
    }

    /// Write one line per sound to `path` (what `PV_SOUND_LOG=1` does, to its default file).
    pub fn log_to(&mut self, path: &std::path::Path) {
        self.log.open(path);
    }

    /// Is the sound log on?
    pub fn logging(&self) -> bool {
        self.log.file.is_some()
    }

    /// Write a line of the game's own (a director's decision) to the sound log, if it is on.
    pub fn log_line(&mut self, text: String) {
        self.log.line(text);
    }
}

pub(crate) fn clean_pitch(pitch: f32) -> f32 {
    if pitch.is_finite() && pitch > 0.0 {
        pitch
    } else {
        1.0
    }
}

/// The sound log: one line per sound, `PV_SOUND_LOG=1` (or a path) turns it on.
pub(crate) struct SoundLog {
    file: Option<std::io::BufWriter<std::fs::File>>,
}

impl SoundLog {
    fn from_env() -> SoundLog {
        let mut log = SoundLog { file: None };
        if let Ok(v) = std::env::var("PV_SOUND_LOG")
            && !v.is_empty()
            && v != "0"
        {
            let path = if v == "1" {
                "exporter/out/sound.log".to_string()
            } else {
                v
            };
            log.open(std::path::Path::new(&path));
        }
        log
    }
    fn open(&mut self, path: &std::path::Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        self.file = std::fs::File::create(path)
            .ok()
            .map(std::io::BufWriter::new);
    }
    pub(crate) fn line(&mut self, text: String) {
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{text}");
            let _ = f.flush();
        }
    }
    pub(crate) fn on(&self) -> bool {
        self.file.is_some()
    }
}

// ---- components ------------------------------------------------------------------------------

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

/// The audio state and its systems. The engine starts when the game has an asset server (the
/// plugin of a bare headless app keeps the books only).
pub(crate) fn build(app: &mut App) {
    app.init_resource::<GoboAudio>();
    // the default volumes of a game: with a save file `save.rs` applies them once the saved preferences are in; without one they are just the starting volumes
    app.add_systems(
        Update,
        crate::save::apply_default_volumes_unsaved
            .run_if(not(resource_exists::<crate::save::PrefsSaved>))
            .run_if(|a: Res<GoboAudio>| a.defaults.is_some()),
    );
    let backend = app
        .world()
        .get_resource::<AudioBackend>()
        .copied()
        .unwrap_or_else(AudioBackend::from_env);
    app.insert_resource(backend);
    #[cfg(feature = "audio")]
    if backend != AudioBackend::Off && app.is_plugin_added::<bevy::asset::AssetPlugin>() {
        engine::build(app, backend);
        return;
    }
    app.add_systems(Update, books_only.after(crate::ScriptSet::Update));
}

/// The extra fields of a log line: the bank and which variation of it.
pub(crate) fn bank_text(sound: &Sound) -> String {
    match &sound.bank {
        Some(b) if sound.detail.is_empty() => format!(" bank={b}"),
        Some(b) => format!(" bank={b} var={}", sound.detail),
        None => String::new(),
    }
}

/// With no engine the books are all there is: the queues are emptied and what was stopped is gone.
pub(crate) fn books_only(mut audio: ResMut<GoboAudio>, time: Option<Res<Time<Real>>>) {
    let now = time.map_or(0.0, |t| t.elapsed_secs());
    for p in std::mem::take(&mut audio.queue) {
        audio.log.line(format!(
            "{now:.3} play id={} path={} ch={} vol={:.2} pitch={:.2}{} (no engine)",
            p.id,
            p.sound.path,
            p.sound.channel.name(),
            p.sound.volume,
            p.sound.pitch,
            bank_text(&p.sound)
        ));
    }
    audio.music = None;
    audio.stop_music = None;
    audio.preload.clear();
    audio.loop_moves.clear();
    audio.loops.retain(|_, l| l.target > 0.0);
}

/// What scripts compile against besides the functions: the `Bus` enum.
pub(crate) fn interface() -> &'static str {
    "@module(\"audio\") enum Bus {\n    Master,\n    Sfx,\n    Music,\n    Ambience,\n    Voices,\n    Interface,\n}\n"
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
    #[gobo(
        values,
        sig = "(sound: Asset<Audio>, volume: float, pitch: float) -> int"
    )]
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
    /// Hear the blows, steps, creatures and trades through a head model (for headphones). Saved with the preferences; sounds that start after this use it.
    pub fn set_hrtf(ctx: &mut HostCtx, on: bool) {
        audio(ctx).set_hrtf(on);
    }
    /// Is HRTF on?
    pub fn hrtf(ctx: &mut HostCtx) -> bool {
        audio(ctx).listening().hrtf
    }
    /// No sound while the game window is not the one in front. Saved with the preferences.
    pub fn set_mute_unfocused(ctx: &mut HostCtx, on: bool) {
        audio(ctx).set_mute_unfocused(on);
    }
    /// Is the sound muted while the window is behind?
    pub fn mute_unfocused(ctx: &mut HostCtx) -> bool {
        audio(ctx).listening().mute_unfocused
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
