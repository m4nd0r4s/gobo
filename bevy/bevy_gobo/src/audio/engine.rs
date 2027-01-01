//! The engine: the graph, the voices, the loops and the music, the mix, the listener, the meters.
//! The only file that names `bevy_seedling` and Firewheel (besides the offline backend).

use super::*;
use bevy::camera::Camera;
use bevy::platform::time::Instant;
use bevy::transform::TransformSystems;
use bevy_seedling::SeedlingCorePlugin;
use bevy_seedling::context::graph::SeedlingStartupSystems;
use bevy_seedling::node::AudioState;
use bevy_seedling::pool::Sampler;
use bevy_seedling::pool::label::PoolLabel;
use bevy_seedling::prelude::*;
use firewheel::dsp::distance_attenuation::DistanceAttenuation;
use firewheel::nodes::peak_meter::PeakMeterState;

/// The listener's entity.
#[derive(Component)]
pub struct GoboListener;

/// Every voice the engine plays carries this.
#[derive(Component, Clone, Debug)]
pub struct GoboVoice {
    pub id: u64,
    pub channel: Channel,
    pub priority: i32,
    pub path: String,
    /// The sound bank it came from.
    pub bank: Option<String>,
}

/// What holds a voice with a place back: what the game put on it, what the walls between it and the listener do, and its own cut-off.
/// The numbers glide to their targets (a third of a second) so that walking through a door is a change of tone and not a click.
#[derive(Component)]
pub(crate) struct VoiceShape {
    loop_id: Option<u64>,
    explicit: Occlusion,
    cutoff_hz: f32,
    occludable: bool,
    now: Occlusion,
    fresh: bool,
    /// Where the sound really is, when the voice was moved to be heard from the camera (`Vantage::Camera`): the walls are asked about this point.
    real: Option<Vec3>,
}

/// A voice that is heard through a head model (HRTF).
#[derive(Component)]
struct HrtfVoice;

/// A voice that was dropped: it fades out over `left` seconds and goes.
#[derive(Component)]
struct Dropping {
    left: f32,
}

/// Sounds that have been asked for and have not reached the audio thread yet.
#[derive(Resource, Default)]
struct Probe {
    waiting: HashMap<Entity, Instant>,
}

/// Where in the graph things are.
#[derive(Resource)]
pub(crate) struct AudioNodes {
    /// The second pool of the channels that can be heard through a head model.
    hrtf_pools: [Option<Entity>; Channel::COUNT],
    pools: [Entity; Channel::COUNT],
    filters: [Entity; Group::COUNT],
    meters: [Entity; Group::COUNT],
    /// One meter on each channel, off until a panel asks (`GoboAudio::set_channel_meters`).
    channel_meters: [Entity; Channel::COUNT],
    sfx_bus: Entity,
    music_bus: Entity,
    main: Entity,
    limiter: Entity,
    /// The loudness analyser, only while it is wanted (it costs more than 40 voices do).
    loudness: Option<Entity>,
    echo: Entity,
    echo_return: Entity,
    /// The send of each world channel to the echo.
    sends: [Option<Entity>; Channel::COUNT],
}

macro_rules! pool_labels {
    ($($name:ident),*) => {
        $(
            #[derive(PoolLabel, Debug, Clone, PartialEq, Eq, Hash)]
            struct $name;
        )*
    };
}
pool_labels!(
    ImpactsHrtfPool,
    StepsHrtfPool,
    VoicesHrtfPool,
    CraftHrtfPool
);
pool_labels!(
    ImpactsPool,
    StepsPool,
    VoicesPool,
    CraftPool,
    BedsPool,
    SpotsPool,
    HeroPool,
    MusicPool,
    StingerPool,
    InterfacePool
);

/// Put the pool label of a channel on a player.
fn insert_pool(entity: &mut EntityCommands, channel: Channel) {
    match channel {
        Channel::Sfx => entity.insert(DefaultPool),
        Channel::Impacts => entity.insert(ImpactsPool),
        Channel::Steps => entity.insert(StepsPool),
        Channel::Voices => entity.insert(VoicesPool),
        Channel::Craft => entity.insert(CraftPool),
        Channel::Beds => entity.insert(BedsPool),
        Channel::Spots => entity.insert(SpotsPool),
        Channel::Hero => entity.insert(HeroPool),
        Channel::Music => entity.insert(MusicPool),
        Channel::Stingers => entity.insert(StingerPool),
        Channel::Interface => entity.insert(InterfacePool),
    };
}

/// The world's channels that can be heard through a head model: what is near and has a direction. The beds and the scattered sounds are diffuse and stay on the cheap panner.
fn hrtf_channel(channel: Channel) -> bool {
    matches!(
        channel,
        Channel::Impacts | Channel::Steps | Channel::Voices | Channel::Craft
    )
}

/// Put the HRTF pool label of a channel on a player.
fn insert_hrtf_pool(entity: &mut EntityCommands, channel: Channel) {
    match channel {
        Channel::Impacts => entity.insert(ImpactsHrtfPool),
        Channel::Steps => entity.insert(StepsHrtfPool),
        Channel::Voices => entity.insert(VoicesHrtfPool),
        _ => entity.insert(CraftHrtfPool),
    };
}

/// The second pool of a channel: the same voices through a head model. Its voices carry a second volume node for what the walls take off (the HRTF node has no volume of its own).
fn spawn_hrtf_pool(commands: &mut Commands, channel: Channel) -> Entity {
    let size = PoolSize(channel.voices()..=channel.voices());
    let name = Name::new(format!("pool {} (hrtf)", channel.name()));
    macro_rules! make {
        ($label:expr) => {
            commands
                .spawn((
                    SamplerPool($label),
                    size,
                    name,
                    sample_effects![
                        voice_volume(1.0),
                        VolumeNode::default(),
                        HrtfNode::default()
                    ],
                ))
                .id()
        };
    }
    match channel {
        Channel::Impacts => make!(ImpactsHrtfPool),
        Channel::Steps => make!(StepsHrtfPool),
        Channel::Voices => make!(VoicesHrtfPool),
        _ => make!(CraftHrtfPool),
    }
}

fn spawn_pool(commands: &mut Commands, channel: Channel) -> Entity {
    let size = PoolSize(channel.voices()..=channel.voices());
    let name = Name::new(format!("pool {}", channel.name()));
    macro_rules! make {
        ($label:expr) => {
            if channel.spatial() {
                commands
                    .spawn((
                        SamplerPool($label),
                        size,
                        name,
                        sample_effects![voice_volume(1.0), SpatialBasicNode::default()],
                    ))
                    .id()
            } else {
                commands
                    .spawn((
                        SamplerPool($label),
                        size,
                        name,
                        sample_effects![voice_volume(1.0)],
                    ))
                    .id()
            }
        };
    }
    match channel {
        Channel::Sfx => make!(DefaultPool),
        Channel::Impacts => make!(ImpactsPool),
        Channel::Steps => make!(StepsPool),
        Channel::Voices => make!(VoicesPool),
        Channel::Craft => make!(CraftPool),
        Channel::Beds => make!(BedsPool),
        Channel::Spots => make!(SpotsPool),
        Channel::Hero => make!(HeroPool),
        Channel::Music => make!(MusicPool),
        Channel::Stingers => make!(StingerPool),
        Channel::Interface => make!(InterfacePool),
    }
}

/// The volume of one voice: it changes fast, so it smooths over 20 ms (a fade of a dropped voice is two of them).
fn voice_volume(linear: f32) -> VolumeNode {
    VolumeNode {
        volume: amp(linear.max(LOOP_FLOOR)),
        smooth_seconds: 0.02,
        ..default()
    }
}

/// The least a loop's volume node is given (-70 dB, not heard): a voice that starts or goes fully silent in a node stays silent when the level comes back.
const LOOP_FLOOR: f32 = 0.0003;

/// Build the graph described at the top of the `mix` module.
fn build_graph(mut commands: Commands) {
    // the end of the chain: main -> limiter -> output (a loudness analyser is hung on the limiter while it is wanted)
    let limiter = commands
        .spawn((LimiterNode::new(0.003, 0.15), Name::new("limiter")))
        .connect(AudioGraphOutput)
        .head();
    let main = commands
        .spawn((MainBus, VolumeNode::default(), Name::new("main bus")))
        .connect(limiter)
        .head();
    let sfx_bus = commands
        .spawn((VolumeNode::default(), Name::new("sfx bus")))
        .connect(main)
        .head();
    let music_bus = commands
        .spawn((VolumeNode::default(), Name::new("music bus")))
        .connect(main)
        .head();
    // the groups: low-pass filter, then peak meter, then the bus
    let mut filters = [Entity::PLACEHOLDER; Group::COUNT];
    let mut meters = [Entity::PLACEHOLDER; Group::COUNT];
    for g in Group::ALL {
        let bus = if g == Group::Music {
            music_bus
        } else {
            sfx_bus
        };
        let meter = commands
            .spawn((
                PeakMeterNode::<2> { enabled: true },
                Name::new(format!("meter {}", g.name())),
            ))
            .connect(bus)
            .head();
        let filter = commands
            .spawn((
                FastLowpassNode::<2>::from_cutoff_hz(OPEN_HZ),
                Name::new(format!("filter {}", g.name())),
            ))
            .connect(meter)
            .head();
        filters[g as usize] = filter;
        meters[g as usize] = meter;
    }
    // the echo of the place: one reverb, back into the world's group
    let echo_return = commands
        .spawn((
            VolumeNode {
                volume: Volume::SILENT,
                ..default()
            },
            Name::new("echo return"),
        ))
        .connect(filters[Group::World as usize])
        .head();
    let echo = commands
        .spawn((
            FreeverbNode {
                room_size: EchoSettings::OPEN.room_size,
                damping: EchoSettings::OPEN.damping,
                width: EchoSettings::OPEN.width,
                ..default()
            },
            Name::new("echo"),
        ))
        .connect(echo_return)
        .head();
    // the pools: a pool is the volume of its channel; the world's go through a send to the echo
    let mut pools = [Entity::PLACEHOLDER; Channel::COUNT];
    let mut channel_meters = [Entity::PLACEHOLDER; Channel::COUNT];
    let mut hrtf_pools = [None; Channel::COUNT];
    let mut send_nodes = [None; Channel::COUNT];
    for c in Channel::ALL {
        let pool = spawn_pool(&mut commands, c);
        let filter = filters[c.group() as usize];
        // the pool goes through its own meter, then on to the echo send (every world channel has one, its level is the mix's) or the group
        let after = if c.group() == Group::World {
            let send = commands
                .spawn((
                    SendNode::new(
                        c.echo_send_db().map_or(Volume::SILENT, Volume::Decibels),
                        echo,
                    ),
                    Name::new(format!("send {}", c.name())),
                ))
                .connect(filter)
                .head();
            send_nodes[c.index()] = Some(send);
            send
        } else {
            filter
        };
        let meter = commands
            .spawn((
                PeakMeterNode::<2> { enabled: false },
                Name::new(format!("meter {}", c.name())),
            ))
            .connect(after)
            .head();
        commands.entity(pool).connect(meter);
        if hrtf_channel(c) {
            let second = spawn_hrtf_pool(&mut commands, c);
            commands.entity(second).connect(meter);
            hrtf_pools[c.index()] = Some(second);
        }
        channel_meters[c.index()] = meter;
        pools[c.index()] = pool;
    }
    commands.spawn((
        GoboListener,
        SpatialListener3D,
        Transform::default(),
        Name::new("listener"),
    ));
    commands.insert_resource(AudioNodes {
        pools,
        hrtf_pools,
        filters,
        meters,
        channel_meters,
        sfx_bus,
        music_bus,
        main,
        limiter,
        loudness: None,
        echo,
        echo_return,
        sends: send_nodes,
    });
}

/// A volume from an amplitude (1.0 is unity): Firewheel's `Volume::Linear` squares what it is given.
fn amp(v: f32) -> Volume {
    if v <= 0.0001 {
        Volume::SILENT
    } else {
        Volume::Decibels(20.0 * v.log10())
    }
}

fn db(v: f32) -> Volume {
    if v <= SILENT_DB {
        Volume::SILENT
    } else {
        Volume::Decibels(v)
    }
}

/// A number between 0 and 1 that is not the same twice (for where a loop starts).
fn jitter() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    // the web has no `SystemTime::now`: the seed still moves every call
    #[cfg(not(target_arch = "wasm32"))]
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.subsec_nanos() as u64 | 1);
    #[cfg(target_arch = "wasm32")]
    let nanos = 1u64;
    let mut x = SEED.load(Ordering::Relaxed) ^ nanos.wrapping_mul(0xD1B5_4A32_D192_ED03);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    SEED.store(x, Ordering::Relaxed);
    (x >> 11) as f64 / (1u64 << 53) as f64
}

fn attenuation_db(distance: f32, s: &Spatial) -> f32 {
    if distance <= s.min {
        return 0.0;
    }
    let gain = s.min / (s.min + s.rolloff * (distance - s.min));
    20.0 * gain.max(1e-6).log10()
}

/// The cut-off a source has at its `max` distance for a `muffle` from 0 to 1: none at 0, about 3.5 kHz at 0.5, 600 Hz at 1.
fn far_cutoff(muffle: f32) -> f32 {
    let m = muffle.clamp(0.0, 1.0);
    if m <= 0.0 {
        OPEN_HZ
    } else {
        OPEN_HZ * (600.0 / OPEN_HZ).powf(m)
    }
}

fn place_text(place: Place, at: Option<Vec3>) -> String {
    match (place, at) {
        (Place::None, _) => "-".into(),
        (_, Some(p)) => format!("({:.1},{:.1},{:.1})", p.x, p.y, p.z),
        (Place::On(e), None) => format!("on {e}"),
        (Place::At(p), None) => format!("({:.1},{:.1},{:.1})", p.x, p.y, p.z),
    }
}

/// The voices that are heard: not the ones on their way out.
type LiveVoices<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static GoboVoice,
        Option<&'static GlobalTransform>,
        Option<&'static VoiceShape>,
    ),
    Without<Dropping>,
>;

/// Make the entity of a voice: the player in the pool of its channel, the volume and the place.
#[allow(clippy::too_many_arguments)]
fn spawn_voice(
    commands: &mut Commands,
    handle: Handle<AudioSample>,
    sound: &Sound,
    id: u64,
    looping: bool,
    volume: f32,
    start_at: Option<f64>,
    shape: Occlusion,
    loop_id: Option<u64>,
    hrtf: bool,
    real: Option<Vec3>,
) -> Entity {
    let channel = sound.channel;
    let priority = sound.priority.unwrap_or(channel.priority());
    // a one-shot's volume is the player's; a loop's and a track's changes, so it is a node's
    let mut player = SamplePlayer::new(handle).with_volume(amp(if looping { 1.0 } else { volume }));
    if looping {
        player = player.looping();
    }
    let mut settings = PlaybackSettings::default().with_speed(f64::from(sound.pitch));
    if let Some(s) = start_at {
        settings = settings.with_play_from(PlayFrom::Seconds(s));
    }
    let voice = GoboVoice {
        id,
        channel,
        priority,
        path: sound.path.clone(),
        bank: sound.bank.clone(),
    };
    let base = (voice, player, settings, SamplePriority(priority));
    let node = voice_volume(if looping { volume } else { 1.0 });
    let attenuation = DistanceAttenuation {
        reference_distance: sound.spatial.min.max(0.01),
        distance_gain_factor: sound.spatial.rolloff,
        max_distance: sound.spatial.max,
        max_muffle_distance: sound.spatial.max,
        max_distance_muffle_cutoff_hz: far_cutoff(sound.spatial.muffle),
        ..default()
    };
    let cutoff = shape.hz.min(sound.cutoff_hz);
    let at = match sound.place {
        Place::At(p) => p,
        _ => Vec3::ZERO,
    };
    let hrtf = hrtf && hrtf_channel(channel);
    let mut e = if hrtf {
        let node_hrtf = HrtfNode {
            distance_attenuation: attenuation,
            muffle_cutoff_hz: cutoff,
            ..default()
        };
        let wall = VolumeNode {
            volume: db(shape.db),
            smooth_seconds: 0.02,
            ..default()
        };
        commands.spawn((
            base,
            Transform::from_translation(at),
            sample_effects![node, wall, node_hrtf],
            HrtfVoice,
            VoiceShape {
                loop_id,
                explicit: sound.occlusion,
                cutoff_hz: sound.cutoff_hz,
                occludable: sound.occludable,
                now: Occlusion::new(shape.db, cutoff),
                fresh: true,
                real,
            },
        ))
    } else if channel.spatial() {
        commands.spawn((
            base,
            Transform::from_translation(at),
            sample_effects![
                node,
                SpatialBasicNode {
                    distance_attenuation: attenuation,
                    volume: db(shape.db),
                    muffle_cutoff_hz: cutoff,
                    ..default()
                }
            ],
            VoiceShape {
                loop_id,
                explicit: sound.occlusion,
                cutoff_hz: sound.cutoff_hz,
                occludable: sound.occludable,
                now: Occlusion::new(shape.db, cutoff),
                fresh: true,
                real,
            },
        ))
    } else {
        commands.spawn((base, sample_effects![node]))
    };
    if hrtf {
        insert_hrtf_pool(&mut e, channel);
    } else {
        insert_pool(&mut e, channel);
    }
    if !looping {
        e.insert(SfxSound);
    }
    if let Place::On(target) = sound.place {
        e.insert(ChildOf(target));
    }
    e.id()
}

fn load_preloads(mut audio: ResMut<GoboAudio>, server: Res<AssetServer>) {
    if audio.preload.is_empty() {
        return;
    }
    for p in std::mem::take(&mut audio.preload) {
        let h = server.load::<AudioSample>(p.clone());
        audio.handles.insert(p, h);
    }
}

/// The handle of a sound: the preloaded one, or a new load that is then kept.
fn handle_of(audio: &mut GoboAudio, server: &AssetServer, path: &str) -> Handle<AudioSample> {
    if let Some(h) = audio.handles.get(path) {
        return h.clone();
    }
    let h = server.load::<AudioSample>(path.to_string());
    audio.handles.insert(path.to_string(), h.clone());
    h
}

/// A second into the file, for a loop that starts anywhere (when the file is loaded).
fn random_second(audio: &GoboAudio, samples: &Assets<AudioSample>, path: &str) -> Option<f64> {
    let sample = samples.get(audio.handles.get(path)?.id())?;
    let res = sample.get();
    let seconds = res.len_frames() as f64 / f64::from(res.sample_rate()?.get());
    (seconds > 1.0).then(|| jitter() * (seconds - 0.5))
}

/// A sound of a world channel that has no place is heard where the listener is: close, in front, at its own volume.
fn here(sound: &Sound, listener_at: Vec3) -> Sound {
    let mut placed = sound.clone();
    if placed.place == Place::None && placed.channel.spatial() {
        placed.place = Place::At(listener_at);
    }
    placed
}

/// The extra fields of a log line: the bank and which variation of it.
fn bank_text(sound: &Sound) -> String {
    match &sound.bank {
        Some(b) if sound.detail.is_empty() => format!(" bank={b}"),
        Some(b) => format!(" bank={b} var={}", sound.detail),
        None => String::new(),
    }
}

/// Spawn what scripts queued, keeping within 48 voices (the least important and oldest goes).
fn spawn_sounds(
    mut commands: Commands,
    mut audio: ResMut<GoboAudio>,
    server: Res<AssetServer>,
    positions: Query<&GlobalTransform>,
    live: LiveVoices,
    mut probe: ResMut<Probe>,
    time: Res<Time<Real>>,
) {
    let queue = std::mem::take(&mut audio.queue);
    let listener_at = audio.listener_at;
    let list = |live: &LiveVoices| -> Vec<VoiceInfo> {
        let mut v: Vec<VoiceInfo> = live
            .iter()
            .map(|(_, v, t, shape)| VoiceInfo {
                id: v.id,
                bank: v.bank.clone(),
                path: v.path.clone(),
                channel: v.channel,
                priority: v.priority,
                distance: t
                    .filter(|_| v.channel.spatial())
                    .map(|t| t.translation().distance(listener_at)),
                at: t
                    .filter(|_| v.channel.spatial())
                    .map(|t| shape.and_then(|s| s.real).unwrap_or(t.translation())),
                shaped: shape.map_or(Occlusion::NONE, |s| s.now),
            })
            .collect();
        v.sort_by_key(|i| i.id);
        v
    };
    if queue.is_empty() {
        audio.voices = list(&live);
        let n = audio.voices.len();
        audio.stats.voices = n;
        audio.stats.peak_voices = audio.stats.peak_voices.max(n);
        return;
    }
    // (entity, priority, id, bank) of what plays, oldest first
    let mut playing: Vec<(Entity, i32, u64, Option<String>)> = live
        .iter()
        .map(|(e, v, _, _)| (e, v.priority, v.id, v.bank.clone()))
        .collect();
    playing.sort_by_key(|p| p.2);
    let now = time.elapsed_secs();
    for Pending { id, sound, asked } in queue {
        let at = match sound.place {
            Place::None => None,
            Place::At(p) => Some(p),
            Place::On(e) => positions.get(e).ok().map(|t| t.translation()),
        };
        // a channel judged from the camera: the sound is carried to where the ears would have it if they were the camera's (the same distance and side)
        let vantage = sound
            .vantage
            .unwrap_or(audio.vantage[sound.channel.index()]);
        let from_camera = matches!(vantage, Vantage::Camera(_));
        let ears = audio.point_of(vantage);
        let carried = at
            .filter(|_| from_camera)
            .map(|p| audio.listener_at + (p - ears));
        let distance = at.map(|p| carried.unwrap_or(p).distance(audio.listener_at));
        let atten = distance.map(|d| attenuation_db(d, &sound.spatial));
        let priority = sound.priority.unwrap_or(sound.channel.priority());
        let bank = bank_text(&sound);
        // out of earshot
        if sound.channel.spatial() && distance.is_some_and(|d| d > sound.spatial.max) {
            audio.stats.dropped += 1;
            audio.log.line(format!(
                "{now:.3} out_of_earshot id={id} path={} ch={} dist={:.1}{bank}",
                sound.path,
                sound.channel.name(),
                distance.unwrap_or(0.0)
            ));
            continue;
        }
        // the bank's own rules: not again too soon, not too many at once
        if let (Some(name), Some(limit)) = (&sound.bank, sound.limit) {
            if limit.min_interval > 0.0
                && audio
                    .bank_last
                    .get(name)
                    .is_some_and(|last| now - last < limit.min_interval)
            {
                audio.stats.limited += 1;
                audio.log.line(format!("{now:.3} limited id={id} path={} ch={}{bank} (too soon: {:.2}s apart at least)", sound.path, sound.channel.name(), limit.min_interval));
                continue;
            }
            if limit.max > 0 {
                let same: Vec<usize> = playing
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.3.as_deref() == Some(name))
                    .map(|(i, _)| i)
                    .collect();
                if same.len() >= limit.max {
                    if limit.steal_oldest {
                        let (entity, ..) = playing[same[0]].clone();
                        commands.entity(entity).insert(Dropping { left: 0.04 });
                        playing.remove(same[0]);
                        audio.stats.stolen += 1;
                    } else {
                        audio.stats.limited += 1;
                        audio.log.line(format!("{now:.3} limited id={id} path={} ch={}{bank} ({} of the bank already sound)", sound.path, sound.channel.name(), limit.max));
                        continue;
                    }
                }
            }
        }
        // 48 voices: the least important and oldest makes room, if there is one that matters no more
        let mut stolen = false;
        if playing.len() >= MAX_VOICES {
            let victim = playing
                .iter()
                .enumerate()
                .min_by_key(|(_, p)| (p.1, p.2))
                .map(|(i, p)| (i, p.0, p.1));
            match victim {
                Some((i, entity, vp)) if vp <= priority => {
                    commands.entity(entity).insert(Dropping { left: 0.04 });
                    playing.remove(i);
                    audio.stats.stolen += 1;
                    stolen = true;
                }
                _ => {
                    audio.stats.dropped += 1;
                    audio.log.line(format!("{now:.3} dropped id={id} path={} ch={} prio={priority}{bank} (48 voices busy)", sound.path, sound.channel.name()));
                    continue;
                }
            }
        }
        let handle = handle_of(&mut audio, &server, &sound.path);
        let mut placed = here(&sound, listener_at);
        // a sound that follows a body is carried as it is at this moment and stays there (a blow or a cry is over in a moment), so that it is not parented to the body any more
        if let (Some(c), Place::At(_) | Place::On(_)) = (carried, sound.place) {
            placed.place = Place::At(c);
        }
        let walls = match (&audio.occluder, at, sound.occludable) {
            (Some(o), Some(p), true) => o.between(listener_at, p),
            _ => Occlusion::NONE,
        };
        let shape = sound.occlusion.and(walls);
        let entity = spawn_voice(
            &mut commands,
            handle,
            &placed,
            id,
            false,
            sound.volume,
            None,
            shape,
            None,
            audio.listening.hrtf,
            carried.and(at),
        );
        playing.push((entity, priority, id, sound.bank.clone()));
        if let Some(name) = &sound.bank {
            audio.bank_last.insert(name.clone(), now);
        }
        probe.waiting.insert(entity, asked);
        if audio.log.on() {
            let after = atten.map_or(String::from("-"), |a| format!("{a:.1}dB"));
            let line = format!(
                "{now:.3} play id={id} path={} ch={} vol={:.2} pitch={:.2} place={} dist={} atten={after} prio={priority} stolen={}{bank}",
                sound.path,
                sound.channel.name(),
                sound.volume,
                sound.pitch,
                place_text(sound.place, at),
                distance.map_or(String::from("-"), |d| format!("{d:.1}")),
                u8::from(stolen),
            );
            audio.log.line(line);
        }
    }
    let n = playing.len();
    audio.voices = list(&live);
    audio.stats.voices = n;
    audio.stats.peak_voices = audio.stats.peak_voices.max(n);
}

/// Start, fade and end the music and the loops.
#[allow(clippy::too_many_arguments)]
fn drive_music_and_loops(
    mut commands: Commands,
    mut audio: ResMut<GoboAudio>,
    server: Res<AssetServer>,
    samples: Res<Assets<AudioSample>>,
    time: Res<Time<Real>>,
    mut tracks: Query<(Entity, &mut MusicTrack, Option<&SampleEffects>)>,
    mut loop_sounds: Query<(
        Entity,
        &mut LoopSound,
        Option<&SampleEffects>,
        &mut PlaybackSettings,
    )>,
    mut transforms: Query<&mut Transform>,
    mut volumes: Query<&mut VolumeNode>,
) {
    let dt = time.delta_secs();
    let now = time.elapsed_secs();
    // music: fade the old tracks out, start the new one
    if let Some(fade) = audio.stop_music.take() {
        for (_, mut t, _) in &mut tracks {
            t.target = 0.0;
            t.fade = fade;
        }
    }
    if let Some(req) = audio.music.take() {
        for (_, mut t, _) in &mut tracks {
            t.target = 0.0;
            t.fade = req.fade;
        }
        let start = if req.fade > 0.0 { 0.0 } else { 1.0 };
        let handle = handle_of(&mut audio, &server, &req.path);
        let id = audio.next_voice;
        audio.next_voice += 1;
        let sound = Sound::new(&req.path).on(Channel::Music);
        let e = spawn_voice(
            &mut commands,
            handle,
            &sound,
            id,
            true,
            start,
            None,
            Occlusion::NONE,
            None,
            false,
            None,
        );
        commands.entity(e).insert(MusicTrack {
            level: start,
            target: 1.0,
            fade: req.fade,
        });
        audio.log.line(format!(
            "{now:.3} music id={id} path={} fade={:.2}",
            req.path, req.fade
        ));
    }
    // the fade of every track (the bus volume is the bus's own)
    for (e, mut t, effects) in &mut tracks {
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
        if let Some(effects) = effects
            && let Some(mut v) = volumes.iter_effects_mut(effects).matched().next()
        {
            let want = amp(t.level);
            if v.volume != want {
                v.volume = want;
            }
        }
    }
    // the looping effects: follow the volume, the pitch and the place; fade out and end what was stopped
    for (id, point) in std::mem::take(&mut audio.loop_moves) {
        for (e, l, ..) in &loop_sounds {
            if l.id == id
                && let Ok(mut t) = transforms.get_mut(e)
            {
                t.translation = point;
            }
        }
        if let Some(l) = audio.loops.get_mut(&id) {
            l.sound.place = Place::At(point);
        }
    }
    let mut have = Vec::new();
    for (e, mut l, effects, mut settings) in &mut loop_sounds {
        have.push(l.id);
        let Some(state) = audio.loops.get(&l.id) else {
            commands.entity(e).despawn();
            continue;
        };
        if l.level != state.target {
            let step = if state.fade <= 0.0 {
                1.0
            } else {
                dt / state.fade
            };
            l.level = if l.level < state.target {
                (l.level + step).min(state.target)
            } else {
                (l.level - step).max(state.target)
            };
        }
        if l.level <= 0.0 && state.target <= 0.0 {
            let id = l.id;
            commands.entity(e).despawn();
            audio.loops.remove(&id);
            continue;
        }
        if let Some(effects) = effects
            && let Some(mut v) = volumes.iter_effects_mut(effects).matched().next()
        {
            let want = amp((state.sound.volume * l.level).max(LOOP_FLOOR));
            if v.volume != want {
                v.volume = want;
            }
        }
        let speed = f64::from(state.sound.pitch);
        if settings.speed != speed {
            settings.speed = speed;
        }
    }
    let gone: Vec<u64> = audio
        .loops
        .iter()
        .filter(|(id, l)| !have.contains(id) && l.target <= 0.0)
        .map(|(id, _)| *id)
        .collect();
    for id in gone {
        audio.loops.remove(&id);
    }
    let starts: Vec<(u64, Sound)> = audio
        .loops
        .iter()
        .filter(|(id, l)| !have.contains(id) && l.target > 0.0)
        .map(|(id, l)| (*id, l.sound.clone()))
        .collect();
    for (id, sound) in starts {
        let handle = handle_of(&mut audio, &server, &sound.path);
        let from = if sound.random_start {
            random_second(&audio, &samples, &sound.path)
        } else {
            None
        };
        let voice_id = audio.next_voice;
        audio.next_voice += 1;
        let placed = here(&sound, audio.listener_at);
        let at = match placed.place {
            Place::At(p) => Some(p),
            _ => None,
        };
        let walls = match (&audio.occluder, at, sound.occludable) {
            (Some(o), Some(p), true) => o.between(audio.listener_at, p),
            _ => Occlusion::NONE,
        };
        let e = spawn_voice(
            &mut commands,
            handle,
            &placed,
            voice_id,
            true,
            sound.volume,
            from,
            sound.occlusion.and(walls),
            Some(id),
            audio.listening.hrtf,
            None,
        );
        commands.entity(e).insert(LoopSound { id, level: 1.0 });
        audio.log.line(format!(
            "{now:.3} loop id={voice_id} loop={id} path={} ch={} vol={:.2} pitch={:.2}{}",
            sound.path,
            sound.channel.name(),
            sound.volume,
            sound.pitch,
            bank_text(&sound)
        ));
    }
}

/// Where each looping effect is in its file (for the music director, which switches tracks on the bar).
fn read_playheads(mut audio: ResMut<GoboAudio>, loops: Query<(&LoopSound, &Sampler)>) {
    let mut now = HashMap::new();
    for (l, sampler) in &loops {
        if let Some(t) = sampler.try_playhead_seconds() {
            now.insert(l.id, t.0);
        }
    }
    audio.playheads = now;
}

/// Hold back the voices with a place: what the game put on them and what the walls between them and the listener do, gliding to the target.
fn shape_voices(
    audio: Res<GoboAudio>,
    time: Res<Time<Real>>,
    mut voices: Query<
        (
            Entity,
            &mut VoiceShape,
            &GlobalTransform,
            Option<&SampleEffects>,
        ),
        Without<Dropping>,
    >,
    mut nodes: Query<&mut SpatialBasicNode>,
    mut heads: Query<&mut HrtfNode>,
    mut walls_db: Query<&mut VolumeNode>,
    hrtf: Query<(), With<HrtfVoice>>,
) {
    let k = (time.delta_secs() / 0.35).min(1.0);
    for (entity, mut shape, at, effects) in &mut voices {
        if shape.fresh {
            // the transform of a new voice is not propagated yet: the start already used what the world said
            shape.fresh = false;
            continue;
        }
        let (explicit, cutoff, occludable) = match shape.loop_id.and_then(|id| audio.loops.get(&id))
        {
            Some(l) => (l.sound.occlusion, l.sound.cutoff_hz, l.sound.occludable),
            None => (shape.explicit, shape.cutoff_hz, shape.occludable),
        };
        let walls = match (&audio.occluder, occludable) {
            (Some(o), true) => o.between(audio.listener_at, shape.real.unwrap_or(at.translation())),
            _ => Occlusion::NONE,
        };
        let want = explicit.and(walls);
        let want_hz = want.hz.min(cutoff);
        let now = shape.now;
        let db_now = now.db + (want.db - now.db) * k;
        let hz_now = (now.hz.ln() + (want_hz.ln() - now.hz.ln()) * k)
            .exp()
            .clamp(20.0, OPEN_HZ);
        shape.now = Occlusion {
            db: db_now,
            hz: hz_now,
        };
        let Some(effects) = effects else { continue };
        if hrtf.contains(entity) {
            if let Some(mut node) = heads.iter_effects_mut(effects).matched().next()
                && (node.muffle_cutoff_hz - hz_now).abs() > hz_now * 0.01
            {
                node.muffle_cutoff_hz = hz_now;
            }
            // the second volume node of the voice is the walls' (the first is the voice's own)
            if let Some(mut wall) = walls_db.iter_effects_mut(effects).matched().nth(1) {
                let v = db(db_now);
                if wall.volume != v && (db_now - now.db).abs() > 0.01 {
                    wall.volume = v;
                }
            }
            continue;
        }
        if let Some(mut node) = nodes.iter_effects_mut(effects).matched().next() {
            if (node.muffle_cutoff_hz - hz_now).abs() > hz_now * 0.01 {
                node.muffle_cutoff_hz = hz_now;
            }
            let v = db(db_now);
            if node.volume != v && (db_now - now.db).abs() > 0.01 {
                node.volume = v;
            }
        }
    }
}

/// Fade out and end the voices that were dropped.
fn finish_dropped(
    mut commands: Commands,
    time: Res<Time<Real>>,
    mut dropping: Query<(Entity, &mut Dropping, Option<&SampleEffects>)>,
    mut volumes: Query<&mut VolumeNode>,
) {
    for (e, mut d, effects) in &mut dropping {
        if let Some(effects) = effects
            && let Some(mut v) = volumes.iter_effects_mut(effects).matched().next()
            && v.volume != Volume::SILENT
        {
            v.volume = Volume::SILENT;
        }
        d.left -= time.delta_secs();
        if d.left <= 0.0 {
            commands.entity(e).despawn();
        }
    }
}

/// Is the window in front? (the primary window's word, when there is a window)
fn watch_focus(
    windows: Query<&bevy::window::Window, With<bevy::window::PrimaryWindow>>,
    mut audio: ResMut<GoboAudio>,
) {
    if let Ok(w) = windows.single()
        && audio.focused != w.focused
    {
        audio.focused = w.focused;
    }
}

/// The buses, the mix state and the echo.
#[allow(clippy::too_many_arguments)]
fn apply_mix(
    mut audio: ResMut<GoboAudio>,
    nodes: Res<AudioNodes>,
    time: Res<Time<Real>>,
    mut volumes: Query<&mut VolumeNode>,
    mut filters: Query<&mut FastLowpassNode<2>>,
    mut reverbs: Query<&mut FreeverbNode>,
    mut channel_meters: Query<&mut PeakMeterNode<2>>,
    mut sends: Query<&mut SendNode>,
) {
    let dt = time.delta_secs();
    for c in Channel::ALL {
        if let Ok(mut m) = channel_meters.get_mut(nodes.channel_meters[c.index()])
            && m.enabled != audio.channel_meters_on
        {
            m.enabled = audio.channel_meters_on;
        }
    }
    // master is the main bus (and goes silent with the window when the player asked for that); music has its own joint; the other buses are the volume of their channels
    let mut own = [0.0f32; Bus::COUNT];
    for b in Bus::ALL {
        own[b as usize] = if audio.muted[b as usize] {
            0.0
        } else {
            audio.volume[b as usize]
        };
    }
    let hush = audio.listening.mute_unfocused && !audio.focused;
    let (master, music) = (
        if hush { 0.0 } else { own[Bus::Master as usize] },
        own[Bus::Music as usize],
    );
    let set = |volumes: &mut Query<&mut VolumeNode>, e: Entity, v: Volume| {
        if let Ok(mut n) = volumes.get_mut(e)
            && n.volume != v
        {
            n.volume = v;
        }
    };
    set(&mut volumes, nodes.main, amp(master));
    set(&mut volumes, nodes.sfx_bus, Volume::UNITY_GAIN);
    set(&mut volumes, nodes.music_bus, amp(music));
    // the mix state
    let run = &mut audio.mix;
    run.at = (run.at + dt).min(run.fade.max(0.0));
    let t = if run.fade <= 0.0 {
        1.0
    } else {
        run.at / run.fade
    };
    run.now = run.from.lerp(&run.to, t);
    let now = run.now.clone();
    // the ducks: each goes down while it is triggered (or while its channel plays) and comes back after the hold
    let playing: [bool; Channel::COUNT] = {
        let mut p = [false; Channel::COUNT];
        for v in &audio.voices {
            p[v.channel.index()] = true;
        }
        p
    };
    let mut ducked = [0.0f32; Channel::COUNT];
    for run in audio.ducks.values_mut() {
        if let Some(c) = run.spec.while_playing
            && playing[c.index()]
        {
            run.hold_left = run.hold_left.max(run.spec.hold + run.spec.attack);
        }
        let down = run.hold_left > 0.0;
        run.hold_left = (run.hold_left - dt).max(0.0);
        let rate = if down {
            1.0 / run.spec.attack.max(0.005)
        } else {
            -1.0 / run.spec.release.max(0.005)
        };
        run.level = (run.level + rate * dt).clamp(0.0, 1.0);
        if run.level > 0.0 {
            for (c, db) in &run.spec.channels {
                ducked[c.index()] += db * run.level;
            }
        }
    }
    for d in &mut ducked {
        *d = d.max(-60.0);
    }
    audio.duck_db = ducked;
    for c in Channel::ALL {
        let silenced =
            audio.channel_muted[c.index()] || audio.channel_solo.is_some_and(|only| only != c);
        let bus = if c.bus() == Bus::Music {
            1.0
        } else {
            own[c.bus() as usize]
        };
        let level = if silenced || bus <= 0.0 {
            Volume::SILENT
        } else {
            db(now.channel_db[c.index()]
                + audio.trim_db[c.index()]
                + ducked[c.index()]
                + 20.0 * bus.log10())
        };
        set(&mut volumes, nodes.pools[c.index()], level);
        if let Some(second) = nodes.hrtf_pools[c.index()] {
            set(&mut volumes, second, level);
        }
    }
    for g in Group::ALL {
        if let Ok(mut f) = filters.get_mut(nodes.filters[g as usize]) {
            let hz = now.cutoff_hz[g as usize].clamp(20.0, OPEN_HZ);
            if (f.cutoff_hz - hz).abs() > 0.5 {
                f.cutoff_hz = hz;
            }
        }
    }
    // how much of each channel goes to the echo
    for c in Channel::ALL {
        if let Some(e) = nodes.sends[c.index()]
            && let Ok(mut send) = sends.get_mut(e)
        {
            let want = audio.sends[c.index()].map_or(Volume::SILENT, Volume::Decibels);
            if send.send_volume != want {
                send.send_volume = want;
            }
        }
    }
    // the echo
    let echo = &mut audio.echo;
    echo.at = (echo.at + dt).min(echo.fade.max(0.0));
    let t = if echo.fade <= 0.0 {
        1.0
    } else {
        echo.at / echo.fade
    };
    echo.now = echo.from.lerp(&echo.to, t);
    let e = echo.now;
    set(
        &mut volumes,
        nodes.echo_return,
        db(e.level_db + now.echo_db),
    );
    if let Ok(mut r) = reverbs.get_mut(nodes.echo)
        && (r.room_size != e.room_size || r.damping != e.damping || r.width != e.width)
    {
        r.room_size = e.room_size;
        r.damping = e.damping;
        r.width = e.width;
    }
}

/// Hang the loudness analyser on the limiter while the meters want it, and take it away after.
fn apply_loudness(
    mut commands: Commands,
    mut nodes: ResMut<AudioNodes>,
    mut audio: ResMut<GoboAudio>,
) {
    match (audio.loudness_on, nodes.loudness) {
        (true, None) => {
            let limiter = nodes.limiter;
            let analyser = commands
                .spawn((LoudnessNode::default(), Name::new("loudness")))
                .id();
            commands.entity(limiter).connect(analyser);
            nodes.loudness = Some(analyser);
        }
        (false, Some(analyser)) => {
            commands.entity(analyser).despawn();
            nodes.loudness = None;
            audio.meters.momentary_lufs = f32::NEG_INFINITY;
            audio.meters.short_term_lufs = f32::NEG_INFINITY;
        }
        _ => {}
    }
}

/// Read the meters.
fn read_meters(
    mut audio: ResMut<GoboAudio>,
    nodes: Res<AudioNodes>,
    peaks: Query<&AudioState<PeakMeterState<2>>>,
    loud: Query<&AudioState<LoudnessState>>,
) {
    for g in Group::ALL {
        if let Ok(state) = peaks.get(nodes.meters[g as usize]) {
            audio.meters.group_peak_db[g as usize] = state.0.peak_gain_db(-90.0);
        }
    }
    if audio.channel_meters_on {
        for c in Channel::ALL {
            if let Ok(state) = peaks.get(nodes.channel_meters[c.index()]) {
                audio.meters.channel_peak_db[c.index()] = state.0.peak_gain_db(-90.0);
            }
        }
    }
    if let Some(state) = nodes.loudness.and_then(|e| loud.get(e).ok()) {
        audio.meters.momentary_lufs = state.0.momentary() as f32;
        audio.meters.short_term_lufs = state.0.short_term() as f32;
        audio.meters.true_peak_db = state.0.true_peak(0).max(state.0.true_peak(1)) as f32;
    }
}

/// Count the time from asking for a sound to its first block on the audio thread.
fn probe_latency(
    mut audio: ResMut<GoboAudio>,
    mut probe: ResMut<Probe>,
    samplers: Query<&Sampler>,
) {
    let mut done = Vec::new();
    for (e, asked) in &probe.waiting {
        if let Ok(s) = samplers.get(*e)
            && s.is_playing()
        {
            audio
                .stats
                .latency_ms
                .push(asked.elapsed().as_secs_f32() * 1000.0);
            done.push(*e);
        }
    }
    for e in done {
        probe.waiting.remove(&e);
    }
    let over = audio.stats.latency_ms.len().saturating_sub(256);
    if over > 0 {
        audio.stats.latency_ms.drain(..over);
    }
    // a sound that ended before it was seen playing (a very short one) is forgotten
    if probe.waiting.len() > 256 {
        probe.waiting.clear();
    }
}

/// Put the listener where the rig says (the active camera by default).
fn update_listener(
    mut audio: ResMut<GoboAudio>,
    globals: Query<&GlobalTransform, Without<GoboListener>>,
    cameras: Query<(&Camera, &GlobalTransform), Without<GoboListener>>,
    mut listener: Query<(&mut Transform, &mut GlobalTransform), With<GoboListener>>,
) {
    let Ok((mut t, mut g)) = listener.single_mut() else {
        return;
    };
    let camera = cameras
        .iter()
        .filter(|(c, _)| c.is_active)
        .map(|(_, g)| *g)
        .next();
    let rig = audio.listener;
    let head = rig
        .head
        .and_then(|e| globals.get(e).ok())
        .map(|g| g.translation() + rig.offset);
    let facing = rig
        .facing
        .and_then(|e| globals.get(e).ok())
        .map(|g| g.rotation());
    let position = head.or(camera.map(|c| c.translation()));
    let rotation = facing.or(camera.map(|c| c.rotation()));
    if let Some(p) = position {
        t.translation = p;
        audio.listener_at = p;
    }
    audio.camera_at = camera.map(|c| c.translation()).unwrap_or(audio.listener_at);
    if let Some(r) = rotation {
        t.rotation = r;
        audio.listener_rot = r;
    }
    *g = GlobalTransform::from(*t);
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

/// Frames of one block of the audio device.
pub(crate) const DEVICE_BLOCK: u32 = 512;

/// Start the engine: the graph, the voices, the clock of the backend.
pub(crate) fn build(app: &mut App, backend: AudioBackend) {
    app.insert_resource(AudioGraphTemplate::Empty);
    app.init_resource::<Probe>();
    app.add_plugins(SeedlingCorePlugin);
    super::stream::install(app);
    // seedling 0.9 registers the state of the peak meter but not the node itself
    app.register_node::<PeakMeterNode<2>>();
    match backend {
        AudioBackend::Offline => {
            app.add_plugins(super::offline::OfflineBackendPlugin);
        }
        _ => {
            use bevy_seedling::platform::cpal::{CpalConfig, CpalOutputConfig};
            // 512 frames is 10.7 ms at 48 kHz: half the default, and enough for 48 voices (measured in the verdict);
            // `GOBO_AUDIO_BLOCK=1024` goes back to the default, a game's own `AudioStreamConfig` wins over both
            if !app
                .world()
                .contains_resource::<AudioStreamConfig<CpalConfig>>()
            {
                let frames = std::env::var("GOBO_AUDIO_BLOCK")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(DEVICE_BLOCK);
                app.insert_resource(AudioStreamConfig(CpalConfig {
                    output: CpalOutputConfig {
                        desired_block_frames: Some(frames),
                        ..default()
                    },
                    input: None,
                }));
            }
            app.add_plugins(bevy_seedling::platform::cpal::CpalPlatformPlugin);
        }
    }
    app.add_systems(
        PreStartup,
        build_graph.in_set(SeedlingStartupSystems::GraphSetup),
    );
    app.add_systems(
        Update,
        (
            load_preloads,
            spawn_sounds,
            drive_music_and_loops,
            read_playheads,
            shape_voices,
            finish_dropped,
            watch_focus,
            apply_mix,
            apply_loudness,
            read_meters,
            probe_latency,
        )
            .chain()
            .run_if(resource_exists::<AudioNodes>)
            .after(crate::ScriptSet::Update),
    );
    app.add_systems(
        PostUpdate,
        update_listener
            .after(TransformSystems::Propagate)
            .run_if(resource_exists::<AudioNodes>),
    );
}
