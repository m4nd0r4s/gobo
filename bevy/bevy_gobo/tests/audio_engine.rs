//! S1 of the sound sessions: the audio engine, headless. The offline backend runs the graph by the
//! clock of the test (16 ms a frame) and keeps what comes out, so a test can *measure* a sound: its
//! level, its side, its fall with distance, what a mix state does to it.
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy_gobo::*;
use std::path::PathBuf;
use std::time::Duration;

const RATE: usize = OFFLINE_RATE as usize;

fn tmp(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("gobo-audio-{}-{name}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A stereo sine: `secs` long, `amp` loud.
fn sine(freq: f32, secs: f32, amp: f32) -> Vec<f32> {
    let n = (secs * RATE as f32) as usize;
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let s = (i as f32 / RATE as f32 * freq * std::f32::consts::TAU).sin() * amp;
        out.push(s);
        out.push(s);
    }
    out
}

/// An app with the engine on the offline backend and the given sounds in its assets (`audio/<name>.wav`).
fn rig(files: &[(&str, Vec<f32>)]) -> App {
    let dir = tmp("rig");
    for (name, samples) in files {
        write_wav(
            &dir.join("assets/audio").join(format!("{name}.wav")),
            samples,
            OFFLINE_RATE,
        )
        .unwrap();
    }
    let mut app = App::new();
    app.insert_resource(AudioBackend::Offline);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
        16,
    )));
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin {
            file_path: dir.join("assets").to_string_lossy().into_owned(),
            ..default()
        },
        bevy::transform::TransformPlugin,
        GoboPlugin,
    ));
    app.finish();
    app.cleanup();
    for (name, _) in files {
        app.world_mut()
            .resource_mut::<GoboAudio>()
            .preload(&format!("audio/{name}.wav"));
    }
    // the engine starts, the sounds are loaded and decoded
    for _ in 0..600 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
        let assets = app.world().resource::<Assets<AudioSample>>();
        if app.world().resource::<GoboAudio>().preloaded(assets) == files.len() {
            break;
        }
    }
    let assets = app.world().resource::<Assets<AudioSample>>();
    assert_eq!(
        app.world().resource::<GoboAudio>().preloaded(assets),
        files.len(),
        "the sounds load"
    );
    app
}

fn step(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
    }
}

fn seconds(app: &mut App, secs: f32) {
    step(app, (secs / 0.016).ceil() as usize);
}

fn audio(app: &mut App) -> Mut<'_, GoboAudio> {
    app.world_mut().resource_mut::<GoboAudio>()
}

fn offline(app: &mut App) -> Mut<'_, OfflineAudio> {
    app.world_mut().resource_mut::<OfflineAudio>()
}

/// Keep what comes out for `secs` and give it back (interleaved stereo).
fn capture(app: &mut App, secs: f32) -> Vec<f32> {
    offline(app).start_capture();
    seconds(app, secs);
    offline(app).take_capture()
}

/// The level of the left and the right channels, as RMS.
fn rms_lr(samples: &[f32]) -> (f32, f32) {
    let (mut l, mut r, mut n) = (0.0f32, 0.0f32, 0usize);
    for f in samples.as_chunks::<2>().0 {
        l += f[0] * f[0];
        r += f[1] * f[1];
        n += 1;
    }
    ((l / n.max(1) as f32).sqrt(), (r / n.max(1) as f32).sqrt())
}

fn rms(samples: &[f32]) -> f32 {
    let (l, r) = rms_lr(samples);
    ((l * l + r * r) / 2.0).sqrt()
}

fn db(v: f32) -> f32 {
    20.0 * v.max(1e-9).log10()
}

#[test]
fn an_effect_plays_through_the_engine_at_its_volume_and_stops_by_itself() {
    let mut app = rig(&[("tone", sine(440.0, 0.5, 0.8))]);
    audio(&mut app).play("audio/tone.wav", 0.5, 1.0);
    let out = capture(&mut app, 1.0);
    let (peak, _) = level_db(&out);
    assert!(
        (peak - db(0.4)).abs() < 1.0,
        "0.8 * 0.5 is -8 dBFS, got {peak}"
    );
    // a 0.5 s sound is over after 0.6 s: the end of the capture is silent
    let tail = &out[out.len() - RATE / 5 * 2..];
    assert!(level_db(tail).0 < -80.0, "the tail is silent");
    assert_eq!(audio(&mut app).stats.voices, 0, "no voice is left");
}

#[test]
fn the_pitch_changes_how_long_a_sound_lasts() {
    let mut app = rig(&[("tone", sine(440.0, 0.8, 0.5))]);
    audio(&mut app).play("audio/tone.wav", 1.0, 2.0);
    let out = capture(&mut app, 1.0);
    // twice as fast: it lasts 0.4 s, the second half of the capture is silent
    assert!(level_db(&out[RATE..]).0 < -60.0, "over after 0.5 s");
    assert!(level_db(&out[..RATE / 2]).0 > -12.0, "and loud before");
}

#[test]
fn a_loop_goes_on_follows_volume_and_fades_out_when_stopped() {
    let mut app = rig(&[("hum", sine(220.0, 0.37, 0.5))]);
    let id = audio(&mut app).play_loop("audio/hum.wav", 1.0, 1.0);
    let first = capture(&mut app, 1.0);
    let before = rms(&first[RATE / 2..]);
    assert!(before > 0.3, "the loop plays: {before}");
    // longer than the file: it loops with no gap
    let second = capture(&mut app, 2.0);
    assert!(
        second.chunks(RATE / 10).all(|c| rms(c) > 0.2),
        "no gap at the loop point"
    );
    assert!(audio(&mut app).is_looping(id));
    // volume
    audio(&mut app).set_loop(id, 0.5, 1.0);
    seconds(&mut app, 0.2);
    let half = capture(&mut app, 0.5);
    assert!(
        (rms(&half) / before - 0.5).abs() < 0.08,
        "half the volume: {} vs {before}",
        rms(&half)
    );
    // stopping fades out over half a second and ends it
    audio(&mut app).stop_loop(id, 0.5);
    assert!(!audio(&mut app).is_looping(id));
    let out = capture(&mut app, 1.0);
    assert!(
        rms(&out[..RATE / 5]) > 2.0 * rms(&out[RATE..RATE + RATE / 5]),
        "it fades"
    );
    assert!(level_db(&out[RATE * 8 / 5..]).0 < -60.0, "and it is gone");
    seconds(&mut app, 0.2);
    assert_eq!(audio(&mut app).loop_count(), 0);
}

#[test]
fn music_crossfades_and_the_old_track_goes() {
    let mut app = rig(&[("a", sine(220.0, 1.0, 0.5)), ("b", sine(330.0, 1.0, 0.5))]);
    audio(&mut app).play_music("audio/a.wav", 0.0);
    seconds(&mut app, 0.5);
    audio(&mut app).play_music("audio/b.wav", 1.0);
    seconds(&mut app, 0.5);
    let tracks = |app: &mut App| {
        let mut q = app.world_mut().query::<&MusicTrack>();
        let mut v: Vec<_> = q.iter(app.world()).map(|t| (t.level, t.target)).collect();
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v
    };
    let mid = tracks(&mut app);
    assert_eq!(mid.len(), 2, "both play during the crossfade: {mid:?}");
    assert!(mid[0].0 < 0.7 && mid[1].0 > 0.3);
    seconds(&mut app, 1.5);
    let after = tracks(&mut app);
    assert_eq!(after, vec![(1.0, 1.0)], "the old one is gone");
    assert_eq!(audio(&mut app).music(), Some("audio/b.wav"));
}

#[test]
fn a_sound_has_a_side_and_falls_6_db_for_each_doubling_of_distance() {
    let mut app = rig(&[("tone", sine(300.0, 3.0, 0.5))]);
    // the listener at the origin, looking down -Z (Bevy's forward): +X is on the right
    let head = app
        .world_mut()
        .spawn(Transform::from_xyz(0.0, 0.0, 0.0))
        .id();
    audio(&mut app).set_listener(ListenerRig {
        head: Some(head),
        facing: Some(head),
        offset: Vec3::ZERO,
    });
    seconds(&mut app, 0.1);
    let play = |app: &mut App, at: Vec3| {
        audio(app).play_sound(
            Sound::new("audio/tone.wav")
                .on(Channel::Impacts)
                .at(at)
                .spatial(Spatial {
                    min: 2.0,
                    max: 60.0,
                    rolloff: 1.0,
                    muffle: 0.5,
                }),
        );
        seconds(app, 0.2);
        let out = capture(app, 1.0);
        seconds(app, 2.5);
        out
    };
    let left = play(&mut app, Vec3::new(-3.0, 0.0, 0.0));
    let (l, r) = rms_lr(&left);
    assert!(
        l > r * 1.5,
        "a sound on the left is louder in the left ear: {l} vs {r}"
    );
    let right = play(&mut app, Vec3::new(3.0, 0.0, 0.0));
    let (l, r) = rms_lr(&right);
    assert!(r > l * 1.5, "and on the right in the right: {l} vs {r}");
    // straight ahead: the same in both
    let near = play(&mut app, Vec3::new(0.0, 0.0, -4.0));
    let far = play(&mut app, Vec3::new(0.0, 0.0, -8.0));
    let (l, r) = rms_lr(&near);
    assert!((l / r - 1.0).abs() < 0.05, "ahead it is centred");
    let drop = db(rms(&far)) - db(rms(&near));
    assert!(
        (drop + 6.0).abs() < 1.0,
        "doubling the distance (4 m to 8 m) is -6 dB, got {drop}"
    );
    // out of earshot: not played
    let before = audio(&mut app).stats.dropped;
    audio(&mut app).play_sound(
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(0.0, 0.0, -200.0))
            .spatial(Spatial {
                min: 2.0,
                max: 60.0,
                rolloff: 1.0,
                muffle: 0.5,
            }),
    );
    seconds(&mut app, 0.1);
    assert_eq!(audio(&mut app).stats.dropped, before + 1);
}

#[test]
fn the_listener_follows_the_head_and_turns_with_the_camera() {
    let mut app = rig(&[("tone", sine(300.0, 3.0, 0.5))]);
    let head = app
        .world_mut()
        .spawn(Transform::from_xyz(5.0, 1.0, 0.0))
        .id();
    // the camera is far away and turned to look along +X: what is ahead of it is to the east
    let cam = app
        .world_mut()
        .spawn(Transform::from_xyz(-20.0, 8.0, 0.0).looking_to(Vec3::X, Vec3::Y))
        .id();
    audio(&mut app).set_listener(ListenerRig {
        head: Some(head),
        offset: Vec3::new(0.0, 0.5, 0.0),
        facing: Some(cam),
    });
    seconds(&mut app, 0.1);
    let at = audio(&mut app).listener_at();
    assert!(
        (at - Vec3::new(5.0, 1.5, 0.0)).length() < 1e-3,
        "the ears are on the head, not the camera: {at}"
    );
    // a sound to the south of the head (+Z) while looking east: it is on the right
    audio(&mut app).play_sound(
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(5.0, 1.0, 3.0)),
    );
    seconds(&mut app, 0.2);
    let out = capture(&mut app, 0.5);
    let (l, r) = rms_lr(&out);
    assert!(
        r > l * 1.5,
        "looking east, the south is on the right: {l} vs {r}"
    );
}

#[test]
fn a_mix_state_lowers_and_muffles_the_world_with_a_fade() {
    let mut app = rig(&[("bright", {
        // a low tone and a high one together
        let low = sine(200.0, 6.0, 0.25);
        let high = sine(6000.0, 6.0, 0.25);
        low.iter().zip(&high).map(|(a, b)| a + b).collect()
    })]);
    let head = app.world_mut().spawn(Transform::default()).id();
    audio(&mut app).set_listener(ListenerRig {
        head: Some(head),
        facing: Some(head),
        offset: Vec3::ZERO,
    });
    audio(&mut app).play_sound(
        Sound::new("audio/bright.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(0.0, 0.0, -1.0)),
    );
    seconds(&mut app, 0.3);
    let open = capture(&mut app, 0.5);
    // the notebook: the world 6 dB down and muffled at 1.8 kHz, in 1 s
    assert!(audio(&mut app).set_state("notebook", 1.0));
    seconds(&mut app, 0.5);
    let mid = audio(&mut app).mix_now().channel_db[Channel::Impacts.index()];
    assert!(mid < -2.0 && mid > -5.0, "half way down: {mid}");
    seconds(&mut app, 1.0);
    let closed = capture(&mut app, 0.5);
    // the 6 kHz is gone: more than the 6 dB
    let drop = db(rms(&closed)) - db(rms(&open));
    assert!(
        drop < -8.0,
        "the notebook takes more than 8 dB off a bright sound: {drop}"
    );
    // and back
    audio(&mut app).set_state("normal", 0.2);
    seconds(&mut app, 0.6);
    let back = capture(&mut app, 0.5);
    assert!(
        (db(rms(&back)) - db(rms(&open))).abs() < 1.0,
        "normal gives the sound back"
    );
}

#[test]
fn the_buses_scale_what_already_plays_and_master_silences_all() {
    let mut app = rig(&[("hum", sine(220.0, 1.0, 0.5))]);
    audio(&mut app).play_loop("audio/hum.wav", 1.0, 1.0);
    seconds(&mut app, 0.3);
    let full = rms(&capture(&mut app, 0.3));
    audio(&mut app).set_volume(Bus::Sfx, 0.5);
    seconds(&mut app, 0.3);
    let half = rms(&capture(&mut app, 0.3));
    assert!(
        (half / full - 0.5).abs() < 0.06,
        "the bus reaches a sound that plays: {half} vs {full}"
    );
    audio(&mut app).set_muted(Bus::Master, true);
    seconds(&mut app, 0.3);
    assert!(
        level_db(&capture(&mut app, 0.3)).0 < -80.0,
        "a muted master is silence"
    );
}

#[test]
fn the_output_never_goes_over_the_limit() {
    let mut app = rig(&[("loud", sine(200.0, 2.0, 1.0))]);
    for _ in 0..8 {
        audio(&mut app).play("audio/loud.wav", 1.0, 1.0);
    }
    seconds(&mut app, 0.2);
    let out = capture(&mut app, 1.0);
    let (peak, _) = level_db(&out);
    assert!(
        peak <= 0.1,
        "eight full-scale sounds at once stay under 0 dBFS: {peak}"
    );
}

#[test]
fn more_than_48_voices_drops_the_least_important_and_keeps_the_hero() {
    let mut app = rig(&[("long", sine(200.0, 5.0, 0.05))]);
    // 60 sounds over seven channels (each pool holds its own number)
    for c in [
        Channel::Sfx,
        Channel::Impacts,
        Channel::Steps,
        Channel::Voices,
        Channel::Craft,
        Channel::Beds,
        Channel::Spots,
    ] {
        for _ in 0..c.voices() {
            audio(&mut app).play_sound(Sound::new("audio/long.wav").on(c));
        }
    }
    seconds(&mut app, 0.3);
    let stats = audio(&mut app).stats.clone();
    assert!(
        stats.voices <= MAX_VOICES,
        "at most 48 voices: {}",
        stats.voices
    );
    assert!(stats.peak_voices <= MAX_VOICES);
    assert!(
        stats.dropped + stats.stolen >= 12,
        "the 12 over the cap were dropped or stole: {stats:?}"
    );
    // a hero sound is more important than all of these: it plays
    let before = audio(&mut app).stats.stolen;
    audio(&mut app).play_sound(Sound::new("audio/long.wav").on(Channel::Hero));
    seconds(&mut app, 0.2);
    assert_eq!(
        audio(&mut app).stats.stolen,
        before + 1,
        "it took a voice from a bed"
    );
    let hero = {
        let mut q = app.world_mut().query::<&GoboVoice>();
        q.iter(app.world())
            .filter(|v| v.channel == Channel::Hero)
            .count()
    };
    assert_eq!(hero, 1);
}

#[test]
fn every_sound_asked_for_is_in_the_log() {
    let mut app = rig(&[("tone", sine(440.0, 0.3, 0.5))]);
    let log = tmp("log").join("sound.log");
    audio(&mut app).log_to(&log);
    audio(&mut app).play("audio/tone.wav", 0.5, 1.0);
    audio(&mut app).play_sound(
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(1.0, 0.0, -3.0)),
    );
    let id = audio(&mut app).play_loop("audio/tone.wav", 0.2, 1.0);
    seconds(&mut app, 0.2);
    audio(&mut app).stop_loop(id, 0.0);
    seconds(&mut app, 0.2);
    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "one line per sound: {text}");
    assert!(
        lines[0].contains("play") && lines[0].contains("ch=Sfx") && lines[0].contains("vol=0.50")
    );
    assert!(
        lines[1].contains("ch=Impacts")
            && lines[1].contains("place=(1.0,0.0,-3.0)")
            && lines[1].contains("dist=")
    );
    assert!(lines.iter().any(|l| l.contains("loop")));
}

#[test]
fn the_meters_see_what_plays() {
    let mut app = rig(&[("hum", sine(220.0, 1.0, 0.5))]);
    audio(&mut app).set_loudness(true);
    audio(&mut app).play_loop("audio/hum.wav", 1.0, 1.0);
    seconds(&mut app, 1.5);
    let m = audio(&mut app).meters.clone();
    assert!(
        m.group_peak_db[Group::Hero as usize][0] > -12.0,
        "the hero group carries it: {m:?}"
    );
    assert!(
        m.group_peak_db[Group::World as usize][0] < -80.0,
        "and the world's is silent"
    );
    assert!(
        m.momentary_lufs > -30.0 && m.momentary_lufs < 0.0,
        "loudness is read: {}",
        m.momentary_lufs
    );
}

#[test]
fn an_echo_adds_a_tail_that_open_air_does_not_have() {
    let mut app = rig(&[("click", {
        let mut v = vec![0.0f32; RATE / 10 * 2];
        for s in v.iter_mut().take(200) {
            *s = 0.8;
        }
        v
    })]);
    let head = app.world_mut().spawn(Transform::default()).id();
    audio(&mut app).set_listener(ListenerRig {
        head: Some(head),
        facing: Some(head),
        offset: Vec3::ZERO,
    });
    let hit = |app: &mut App| {
        audio(app).play_sound(
            Sound::new("audio/click.wav")
                .on(Channel::Impacts)
                .at(Vec3::new(0.0, 0.0, -1.5)),
        );
        seconds(app, 0.1);
        let out = capture(app, 1.5);
        // the energy after the click is over (from 0.3 s on)
        rms(&out[RATE * 3 / 10 * 2..])
    };
    let dry = hit(&mut app);
    audio(&mut app).set_echo(
        EchoSettings {
            room_size: 0.9,
            damping: 0.4,
            width: 1.0,
            level_db: 0.0,
        },
        0.0,
    );
    seconds(&mut app, 0.2);
    let wet = hit(&mut app);
    assert!(dry < 1e-4, "open air has no tail: {dry}");
    assert!(wet > dry * 20.0 + 1e-4, "a cave rings: {wet} vs {dry}");
}

#[test]
fn the_render_is_the_same_every_time() {
    let run = || {
        let mut app = rig(&[("tone", sine(440.0, 0.4, 0.5))]);
        audio(&mut app).play_sound(
            Sound::new("audio/tone.wav")
                .on(Channel::Impacts)
                .at(Vec3::new(2.0, 0.0, -2.0)),
        );
        capture(&mut app, 0.5)
    };
    let a = run();
    let b = run();
    assert_eq!(a.len(), b.len());
    let worst = a
        .iter()
        .zip(&b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max);
    assert!(
        worst < 1e-4,
        "two renders of the same thing differ by {worst}"
    );
}

#[test]
fn a_bank_keeps_its_own_voice_rules_and_shows_in_the_voice_list_and_the_log() {
    let mut app = rig(&[("long", sine(220.0, 2.0, 0.2))]);
    let log = tmp("bank-log").join("sound.log");
    audio(&mut app).log_to(&log);
    let limit = Some(VoiceLimit {
        max: 2,
        min_interval: 0.0,
        steal_oldest: true,
    });
    for _ in 0..4 {
        audio(&mut app).play_sound(Sound::new("audio/long.wav").from_bank("test.long", "1", limit));
        step(&mut app, 2);
    }
    step(&mut app, 4);
    let ours: Vec<_> = audio(&mut app)
        .voices
        .iter()
        .filter(|v| v.bank.as_deref() == Some("test.long"))
        .cloned()
        .collect();
    assert_eq!(ours.len(), 2, "two at once, the oldest ones went: {ours:?}");
    assert_eq!(audio(&mut app).stats.stolen, 2);
    // the other way: the new sound is not played
    let mut app = rig(&[("long", sine(220.0, 2.0, 0.2))]);
    audio(&mut app).log_to(&log);
    let drop_new = Some(VoiceLimit {
        max: 1,
        min_interval: 0.0,
        steal_oldest: false,
    });
    for _ in 0..3 {
        audio(&mut app).play_sound(Sound::new("audio/long.wav").from_bank(
            "test.once",
            "",
            drop_new,
        ));
        step(&mut app, 2);
    }
    step(&mut app, 4);
    assert_eq!(audio(&mut app).voices.len(), 1);
    assert_eq!(audio(&mut app).stats.limited, 2);
    // a minimum interval: the second start inside it is not played, one after it is
    let mut app = rig(&[("long", sine(220.0, 2.0, 0.2))]);
    audio(&mut app).log_to(&log);
    let spaced = Some(VoiceLimit {
        max: 0,
        min_interval: 0.3,
        steal_oldest: true,
    });
    audio(&mut app).play_sound(Sound::new("audio/long.wav").from_bank("test.spaced", "a", spaced));
    seconds(&mut app, 0.1);
    audio(&mut app).play_sound(Sound::new("audio/long.wav").from_bank("test.spaced", "b", spaced));
    seconds(&mut app, 0.1);
    assert_eq!(audio(&mut app).voices.len(), 1, "the second came too soon");
    seconds(&mut app, 0.3);
    audio(&mut app).play_sound(Sound::new("audio/long.wav").from_bank("test.spaced", "c", spaced));
    seconds(&mut app, 0.1);
    assert_eq!(audio(&mut app).voices.len(), 2);
    audio(&mut app).stop_music(0.0);
    step(&mut app, 2);
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(
        text.contains("bank=test.spaced var=a")
            && text.contains("limited")
            && text.contains("too soon"),
        "{text}"
    );
}

#[test]
fn a_channel_has_its_own_meter_and_can_be_muted_or_heard_alone() {
    let mut app = rig(&[("tone", sine(440.0, 1.0, 0.5))]);
    audio(&mut app).set_channel_meters(true);
    // two channels at the same time
    audio(&mut app).play_sound(Sound::new("audio/tone.wav").on(Channel::Impacts));
    audio(&mut app).play_sound(Sound::new("audio/tone.wav").on(Channel::Hero));
    seconds(&mut app, 0.4);
    let (impacts, hero) = {
        let a = audio(&mut app);
        (
            a.meters.channel_peak_db[Channel::Impacts.index()][0],
            a.meters.channel_peak_db[Channel::Hero.index()][0],
        )
    };
    assert!(
        impacts > -20.0 && hero > -20.0,
        "both channels show their sound: {impacts} / {hero}"
    );
    assert!(
        audio(&mut app).meters.channel_peak_db[Channel::Steps.index()][0] < -80.0,
        "an idle channel shows nothing"
    );
    // the Impacts channel by hand: muted, then the Hero heard alone
    audio(&mut app).channel_muted[Channel::Impacts.index()] = true;
    audio(&mut app).play_sound(Sound::new("audio/tone.wav").on(Channel::Impacts));
    seconds(&mut app, 0.4);
    let muted = audio(&mut app).meters.channel_peak_db[Channel::Impacts.index()][0];
    assert!(muted < -60.0, "a muted channel is silent: {muted}");
    audio(&mut app).channel_muted[Channel::Impacts.index()] = false;
    audio(&mut app).channel_solo = Some(Channel::Hero);
    audio(&mut app).play_sound(Sound::new("audio/tone.wav").on(Channel::Impacts));
    audio(&mut app).play_sound(Sound::new("audio/tone.wav").on(Channel::Hero));
    seconds(&mut app, 0.4);
    let (impacts, hero) = {
        let a = audio(&mut app);
        (
            a.meters.channel_peak_db[Channel::Impacts.index()][0],
            a.meters.channel_peak_db[Channel::Hero.index()][0],
        )
    };
    assert!(
        impacts < -60.0 && hero > -20.0,
        "solo: impacts {impacts}, hero {hero}"
    );
    // a voice with a place says where it is
    audio(&mut app).channel_solo = None;
    audio(&mut app).play_sound(
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(3.0, 0.0, 4.0)),
    );
    step(&mut app, 4);
    let at = audio(&mut app)
        .voices
        .iter()
        .filter_map(|v| v.at)
        .find(|p| p.x > 1.0);
    assert_eq!(at, Some(Vec3::new(3.0, 0.0, 4.0)));
}

/// A wall that holds back everything that is on the right (x > 0) of the listener.
struct Wall(std::sync::Mutex<Occlusion>);

impl Occluder for Wall {
    fn between(&self, _listener: Vec3, source: Vec3) -> Occlusion {
        if source.x > 0.0 {
            *self.0.lock().unwrap()
        } else {
            Occlusion::NONE
        }
    }
}

#[test]
fn a_loop_on_a_world_channel_follows_its_volume() {
    // the beds are a world channel (with a place in the engine): their loops used to keep the level they started at
    let mut app = rig(&[("hum", sine(220.0, 0.37, 0.5))]);
    let id = audio(&mut app).loop_sound(Sound::new("audio/hum.wav").on(Channel::Beds).volume(1.0));
    seconds(&mut app, 0.5);
    let full = rms(&capture(&mut app, 1.0));
    assert!(full > 0.05, "the bed plays: {full}");
    audio(&mut app).set_loop(id, 0.25, 1.0);
    seconds(&mut app, 0.3);
    let quarter = rms(&capture(&mut app, 1.0));
    assert!(
        (db(quarter) - db(full) + 12.0).abs() < 1.5,
        "a quarter of the volume is 12 dB less: {} dB against {} dB",
        db(quarter),
        db(full)
    );
}

#[test]
fn a_loop_that_starts_silent_comes_up_when_it_is_given_a_volume() {
    let mut app = rig(&[("hum", sine(220.0, 0.37, 0.5))]);
    let id = audio(&mut app).loop_sound(Sound::new("audio/hum.wav").on(Channel::Beds).volume(0.0));
    seconds(&mut app, 0.5);
    assert!(rms(&capture(&mut app, 0.5)) < 0.001, "it is silent");
    audio(&mut app).set_loop(id, 1.0, 1.0);
    seconds(&mut app, 0.3);
    assert!(rms(&capture(&mut app, 0.5)) > 0.05, "and it comes up");
}

#[test]
fn walls_between_the_listener_and_a_sound_take_its_level_and_its_highs_and_a_loop_follows_them() {
    let mut app = rig(&[("high", sine(4000.0, 0.5, 0.5))]);
    let wall = std::sync::Arc::new(Wall(std::sync::Mutex::new(Occlusion::NONE)));
    audio(&mut app).set_occluder(wall.clone());
    let place = Vec3::new(3.0, 0.0, 0.0);
    let id = audio(&mut app).loop_sound(
        Sound::new("audio/high.wav")
            .on(Channel::Beds)
            .at(place)
            .occludable(true),
    );
    seconds(&mut app, 0.5);
    let open = rms(&capture(&mut app, 1.0));
    assert!(open > 0.01, "heard in the open: {open}");
    // a wall comes up: 12 dB less and nothing above 800 Hz (the tone is at 4 kHz)
    *wall.0.lock().unwrap() = Occlusion::new(-12.0, 800.0);
    seconds(&mut app, 1.0);
    let behind = rms(&capture(&mut app, 1.0));
    assert!(
        db(behind) < db(open) - 25.0,
        "behind the wall: {} dB against {} dB",
        db(behind),
        db(open)
    );
    let shaped = audio(&mut app)
        .voices
        .iter()
        .find(|v| v.path.ends_with("high.wav"))
        .map(|v| v.shaped)
        .unwrap();
    assert!(
        (shaped.db + 12.0).abs() < 0.5 && (shaped.hz - 800.0).abs() < 20.0,
        "the voice says what holds it back: {shaped:?}"
    );
    // the game puts its own on a loop (a room: -6 dB) and takes the wall away
    *wall.0.lock().unwrap() = Occlusion::NONE;
    audio(&mut app).set_loop_shape(id, Occlusion::new(-6.0, OPEN_HZ), OPEN_HZ);
    seconds(&mut app, 1.0);
    let held = rms(&capture(&mut app, 1.0));
    assert!(
        (db(held) - db(open) + 6.0).abs() < 1.5,
        "-6 dB: {} dB against {} dB",
        db(held),
        db(open)
    );
    // and its own cut-off
    audio(&mut app).set_loop_shape(id, Occlusion::NONE, 800.0);
    seconds(&mut app, 1.0);
    assert!(
        db(rms(&capture(&mut app, 1.0))) < db(open) - 10.0,
        "a low cut-off takes the highs (the filter is a gentle one)"
    );
    // a sound that is not `occludable` is not asked of the walls
    let free = audio(&mut app).loop_sound(Sound::new("audio/high.wav").on(Channel::Beds).at(place));
    *wall.0.lock().unwrap() = Occlusion::new(-30.0, 300.0);
    audio(&mut app).stop_loop(id, 0.05);
    seconds(&mut app, 1.0);
    let still = rms(&capture(&mut app, 1.0));
    assert!(
        db(still) > db(open) - 3.0,
        "no walls for it: {} dB against {} dB",
        db(still),
        db(open)
    );
    let _ = free;
}

// ---- S8: buses, ducking, head model, focus ----

#[test]
fn each_bus_scales_its_own_channels_and_leaves_the_others() {
    let mut app = rig(&[("hum", sine(220.0, 1.0, 0.4))]);
    let head = app.world_mut().spawn(Transform::default()).id();
    audio(&mut app).set_listener(ListenerRig {
        head: Some(head),
        facing: Some(head),
        offset: Vec3::ZERO,
    });
    // the four buses a slider moves, one channel each, played alone
    let cases = [
        (Bus::Sfx, Channel::Hero),
        (Bus::Interface, Channel::Interface),
        (Bus::Voices, Channel::Voices),
        (Bus::Ambience, Channel::Beds),
        (Bus::Music, Channel::Music),
    ];
    for (bus, channel) in cases {
        let mut sound = Sound::new("audio/hum.wav").on(channel);
        if channel.spatial() {
            sound = sound.at(Vec3::new(0.0, 0.0, -2.0)).spatial(Spatial {
                min: 2.0,
                max: 60.0,
                rolloff: 1.0,
                muffle: 0.5,
            });
        }
        let id = audio(&mut app).loop_sound(sound);
        seconds(&mut app, 0.4);
        let full = rms(&capture(&mut app, 0.3));
        assert!(full > 0.01, "{channel:?} plays");
        audio(&mut app).set_volume(bus, 0.5);
        seconds(&mut app, 0.3);
        let half = rms(&capture(&mut app, 0.3));
        assert!(
            (half / full - 0.5).abs() < 0.06,
            "the {bus:?} bus halves {channel:?}: {half} vs {full}"
        );
        // another bus does not touch it
        audio(&mut app).set_volume(bus, 1.0);
        let other = if bus == Bus::Voices {
            Bus::Interface
        } else {
            Bus::Voices
        };
        audio(&mut app).set_volume(other, 0.0);
        seconds(&mut app, 0.3);
        let same = rms(&capture(&mut app, 0.3));
        assert!(
            (same / full - 1.0).abs() < 0.06,
            "the {other:?} bus leaves {channel:?} alone: {same} vs {full}"
        );
        audio(&mut app).set_volume(other, 1.0);
        audio(&mut app).stop_loop(id, 0.05);
        seconds(&mut app, 0.4);
    }
    // the volumes are kept by name, six of them
    assert_eq!(Bus::ALL.len(), 6);
    assert_eq!(Channel::Beds.bus(), Bus::Ambience);
}

#[test]
fn a_duck_goes_down_holds_and_comes_back_and_ducks_add_up() {
    let mut app = rig(&[
        ("hum", sine(220.0, 1.0, 0.4)),
        ("hit", sine(900.0, 0.2, 0.1)),
    ]);
    audio(&mut app).play_loop("audio/hum.wav", 1.0, 1.0);
    audio(&mut app).define_duck(
        "hurt",
        DuckSpec::new(0.05, 0.6, 0.5).lower(Channel::Sfx, -8.0),
    );
    seconds(&mut app, 0.4);
    let before = rms(&capture(&mut app, 0.3));
    assert!(audio(&mut app).duck("hurt"));
    assert!(!audio(&mut app).duck("no such duck"));
    seconds(&mut app, 0.25);
    let during = rms(&capture(&mut app, 0.3));
    let drop = db(during) - db(before);
    assert!((drop + 8.0).abs() < 1.0, "the duck takes 8 dB: {drop}");
    assert_eq!(audio(&mut app).ducking().len(), 1);
    assert!((audio(&mut app).duck_db[Channel::Sfx.index()] + 8.0).abs() < 0.2);
    // it holds for 0.6 s and is back after the release
    seconds(&mut app, 1.6);
    let after = rms(&capture(&mut app, 0.3));
    assert!(
        (db(after) - db(before)).abs() < 0.3,
        "it comes back: {}",
        db(after) - db(before)
    );
    assert!(audio(&mut app).ducking().is_empty());
    // two ducks add; the floor is -60
    audio(&mut app).define_duck(
        "deep",
        DuckSpec::new(0.02, 1.0, 0.1).lower(Channel::Sfx, -50.0),
    );
    audio(&mut app).duck("hurt");
    audio(&mut app).duck("deep");
    seconds(&mut app, 0.3);
    assert!(
        (audio(&mut app).duck_db[Channel::Sfx.index()] + 58.0).abs() < 0.5,
        "-8 and -50 add: {}",
        audio(&mut app).duck_db[Channel::Sfx.index()]
    );
    audio(&mut app).define_duck(
        "deeper",
        DuckSpec::new(0.02, 1.0, 0.1).lower(Channel::Sfx, -50.0),
    );
    audio(&mut app).duck("deeper");
    seconds(&mut app, 0.3);
    assert!(audio(&mut app).duck_db[Channel::Sfx.index()] >= -60.0);
}

#[test]
fn a_duck_can_follow_a_channel_for_as_long_as_it_plays() {
    let mut app = rig(&[
        ("hum", sine(220.0, 1.0, 0.4)),
        ("phrase", sine(660.0, 1.0, 0.3)),
    ]);
    audio(&mut app).play_loop("audio/hum.wav", 1.0, 1.0);
    // the stinger lowers what plays under it (here the hero's channel stands for the music) for as long as it sounds
    audio(&mut app).define_duck(
        "stinger",
        DuckSpec::new(0.05, 0.1, 0.4)
            .lower(Channel::Sfx, -6.0)
            .while_playing(Channel::Stingers),
    );
    seconds(&mut app, 0.4);
    let before = rms(&capture(&mut app, 0.3));
    audio(&mut app).play_sound(Sound::new("audio/phrase.wav").on(Channel::Stingers));
    seconds(&mut app, 0.3);
    let during = capture(&mut app, 0.3);
    // the hum alone is ducked 6 dB: take the hum's share by its frequency band is not needed, the phrase is 660 Hz and adds power, so look at the duck instead
    assert!(
        (audio(&mut app).duck_db[Channel::Sfx.index()] + 6.0).abs() < 0.3,
        "ducked while the stinger plays"
    );
    assert!(rms(&during) > 0.0);
    seconds(&mut app, 1.5);
    assert!(
        audio(&mut app).duck_db[Channel::Sfx.index()].abs() < 0.1,
        "and back after it"
    );
    let after = rms(&capture(&mut app, 0.3));
    assert!((db(after) - db(before)).abs() < 0.3);
}

#[test]
fn through_a_head_model_a_sound_keeps_its_side_and_falls_with_distance() {
    let mut app = rig(&[("tone", sine(3000.0, 3.0, 0.5))]);
    let head = app.world_mut().spawn(Transform::default()).id();
    audio(&mut app).set_listener(ListenerRig {
        head: Some(head),
        facing: Some(head),
        offset: Vec3::ZERO,
    });
    audio(&mut app).set_hrtf(true);
    assert!(audio(&mut app).listening().hrtf);
    seconds(&mut app, 0.1);
    let play = |app: &mut App, at: Vec3| {
        audio(app).play_sound(
            Sound::new("audio/tone.wav")
                .on(Channel::Impacts)
                .at(at)
                .spatial(Spatial {
                    min: 2.0,
                    max: 60.0,
                    rolloff: 1.0,
                    muffle: 0.5,
                }),
        );
        seconds(app, 0.3);
        let out = capture(app, 1.0);
        seconds(app, 2.5);
        out
    };
    let left = play(&mut app, Vec3::new(-3.0, 0.0, 0.0));
    let (l, r) = rms_lr(&left);
    assert!(l > r * 1.4, "left through the head model: {l} vs {r}");
    let right = play(&mut app, Vec3::new(3.0, 0.0, 0.0));
    let (l, r) = rms_lr(&right);
    assert!(r > l * 1.4, "right through the head model: {l} vs {r}");
    let near = rms(&play(&mut app, Vec3::new(0.0, 0.0, -4.0)));
    let far = rms(&play(&mut app, Vec3::new(0.0, 0.0, -16.0)));
    assert!(near > 0.001, "ahead it is heard");
    let drop = db(far) - db(near);
    assert!(
        drop < -8.0 && drop > -16.0,
        "four times the distance is about -12 dB through the head model: {drop}"
    );
    // off again: the plain panner takes the next sounds
    audio(&mut app).set_hrtf(false);
    let left = play(&mut app, Vec3::new(-3.0, 0.0, 0.0));
    let (l, r) = rms_lr(&left);
    assert!(l > r * 1.4);
}

#[test]
fn the_window_behind_silences_the_game_only_when_the_player_asked_for_it() {
    let mut app = rig(&[("hum", sine(220.0, 1.0, 0.5))]);
    audio(&mut app).play_loop("audio/hum.wav", 1.0, 1.0);
    seconds(&mut app, 0.3);
    let full = rms(&capture(&mut app, 0.3));
    audio(&mut app).set_focused(false);
    seconds(&mut app, 0.3);
    assert!(
        (rms(&capture(&mut app, 0.3)) / full - 1.0).abs() < 0.05,
        "a window behind changes nothing by default"
    );
    audio(&mut app).set_mute_unfocused(true);
    seconds(&mut app, 0.3);
    assert!(
        level_db(&capture(&mut app, 0.3)).0 < -80.0,
        "behind and asked: silence"
    );
    audio(&mut app).set_focused(true);
    seconds(&mut app, 0.3);
    assert!(
        (rms(&capture(&mut app, 0.3)) / full - 1.0).abs() < 0.05,
        "back in front: back"
    );
}

#[test]
fn a_channel_heard_from_the_camera_is_as_far_as_the_camera_is_and_not_as_far_as_the_ears() {
    let mut app = rig(&[("tone", sine(300.0, 3.0, 0.5))]);
    // the hero: the ears 1.6 m over the feet. The camera is behind and above, looking at him (down -Z), and turns the listener
    let hero = app
        .world_mut()
        .spawn(Transform::from_xyz(0.0, 0.0, 0.0))
        .id();
    app.world_mut().spawn((
        Camera::default(),
        Transform::from_xyz(0.0, 3.0, 6.0).looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ));
    audio(&mut app).set_listener(ListenerRig {
        head: Some(hero),
        offset: Vec3::new(0.0, 1.6, 0.0),
        facing: None,
    });
    seconds(&mut app, 0.1);
    let cam = audio(&mut app).camera_at();
    assert!(
        (cam - Vec3::new(0.0, 3.0, 6.0)).length() < 1e-3,
        "the engine knows where the camera is: {cam}"
    );
    let spatial = Spatial {
        min: 2.0,
        max: 40.0,
        rolloff: 1.0,
        muffle: 0.0,
    };
    let play = |app: &mut App, at: Vec3| {
        audio(app).play_sound(
            Sound::new("audio/tone.wav")
                .on(Channel::Steps)
                .at(at)
                .spatial(spatial),
        );
        seconds(app, 0.2);
        let out = capture(app, 0.8);
        let voices = audio(app).voices.clone();
        seconds(app, 2.5);
        (out, voices)
    };
    // the feet, heard from the ears: inside the minimum distance, no loss
    let (ears, _) = play(&mut app, Vec3::ZERO);
    audio(&mut app).define_vantage(Channel::Steps, Vantage::Camera(1000.0));
    let (camera, voices) = play(&mut app, Vec3::ZERO);
    let drop = db(rms(&camera)) - db(rms(&ears));
    let want = -20.0 * (Vec3::new(0.0, 3.0, 6.0).length() / 2.0).log10();
    assert!(
        (drop - want).abs() < 1.5,
        "from the camera the feet are {:.1} m away: {want:.1} dB under what the ears give, got {drop:.1}",
        Vec3::new(0.0, 3.0, 6.0).length()
    );
    // the voice list says where the sound is (the feet), and how far it is from where it is heard
    let v = voices.first().expect("the step is in the voice list");
    assert!(
        v.at.unwrap().length() < 1e-3,
        "the voice is at the feet: {:?}",
        v.at
    );
    // the side is the camera's: a step to the right of the camera's view is on the right
    let (right, _) = play(&mut app, Vec3::new(4.0, 0.0, 0.0));
    let (l, r) = rms_lr(&right);
    assert!(
        r > l * 1.5,
        "to the right of the camera it is on the right: {l} vs {r}"
    );
}

#[test]
fn a_far_camera_is_held_at_the_pull_so_that_the_feet_are_not_out_of_earshot() {
    let mut app = rig(&[("tone", sine(300.0, 3.0, 0.5))]);
    let hero = app
        .world_mut()
        .spawn(Transform::from_xyz(0.0, 0.0, 0.0))
        .id();
    // an orthographic camera 70 m off along the view
    app.world_mut().spawn((
        Camera::default(),
        Transform::from_translation(Vec3::new(0.0, 51.0, 47.6))
            .looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ));
    audio(&mut app).set_listener(ListenerRig {
        head: Some(hero),
        offset: Vec3::new(0.0, 1.6, 0.0),
        facing: None,
    });
    audio(&mut app).define_vantage(Channel::Steps, Vantage::Camera(3.5));
    seconds(&mut app, 0.1);
    let point = audio(&mut app).vantage_point(Channel::Steps);
    let from_ears = (point - audio(&mut app).listener_at()).length();
    assert!(
        (from_ears - 3.5).abs() < 1e-3,
        "the point is 3.5 m from the ears towards the camera: {from_ears}"
    );
    let spatial = Spatial {
        min: 2.0,
        max: 26.0,
        rolloff: 1.0,
        muffle: 0.0,
    };
    audio(&mut app).play_sound(
        Sound::new("audio/tone.wav")
            .on(Channel::Steps)
            .at(Vec3::ZERO)
            .spatial(spatial),
    );
    seconds(&mut app, 0.2);
    let d = audio(&mut app)
        .voices
        .first()
        .and_then(|v| v.distance)
        .expect("the step plays, not out of earshot");
    assert!(
        d > 3.0 && d < 6.0,
        "the feet are some metres from where the step is heard: {d}"
    );
}

#[test]
fn a_sound_on_a_body_is_heard_from_the_camera_too_and_a_bench_can_ask_for_the_ears() {
    let mut app = rig(&[("tone", sine(300.0, 3.0, 0.5))]);
    let hero = app
        .world_mut()
        .spawn(Transform::from_xyz(0.0, 0.0, 0.0))
        .id();
    app.world_mut().spawn((
        Camera::default(),
        Transform::from_translation(Vec3::new(0.0, 51.0, 47.6))
            .looking_at(Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
    ));
    audio(&mut app).set_listener(ListenerRig {
        head: Some(hero),
        offset: Vec3::new(0.0, 1.6, 0.0),
        facing: None,
    });
    // a foe 2 m in front of the hero (inside the full-volume range of a bank, as heard from the ears)
    let foe = app
        .world_mut()
        .spawn(Transform::from_xyz(0.0, 0.0, -2.0))
        .id();
    let spatial = Spatial {
        min: 2.5,
        max: 40.0,
        rolloff: 1.0,
        muffle: 0.0,
    };
    let distance_of = |app: &mut App, sound: Sound| {
        audio(app).play_sound(sound);
        seconds(app, 0.2);
        let d = audio(app)
            .voices
            .last()
            .and_then(|v| v.distance)
            .expect("it plays");
        seconds(app, 3.2);
        d
    };
    // from the ears (the default): 2.3 m, no loss
    let near = distance_of(
        &mut app,
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .following(foe)
            .spatial(spatial),
    );
    assert!(
        near < 2.6,
        "from the ears the foe is about 2 m away: {near}"
    );
    // from the camera: the foe is farther from the point 3.5 m up the view than from the ears, and the voice stays at the foe for the walls
    audio(&mut app).define_vantage(Channel::Impacts, Vantage::Camera(3.5));
    let far = distance_of(
        &mut app,
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .following(foe)
            .spatial(spatial),
    );
    assert!(
        far > 4.0,
        "from the camera the foe is some metres off: {far}"
    );
    // the voice is carried, not parented: the foe walking away does not take it along
    audio(&mut app).play_sound(
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .following(foe)
            .spatial(spatial),
    );
    seconds(&mut app, 0.1);
    app.world_mut()
        .entity_mut(foe)
        .get_mut::<Transform>()
        .unwrap()
        .translation = Vec3::new(30.0, 0.0, -2.0);
    seconds(&mut app, 0.1);
    let v = audio(&mut app)
        .voices
        .last()
        .cloned()
        .expect("it still plays");
    assert!(
        v.distance.unwrap() < 8.0,
        "it stays where the blow was: {:?}",
        v.distance
    );
    seconds(&mut app, 3.2);
    // a bench places its blows for the ears already and asks for them: the channel's view does not move them
    let bench = distance_of(
        &mut app,
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(0.0, 1.6, -1.2))
            .spatial(spatial)
            .heard_from(Vantage::Ears),
    );
    assert!(
        bench < 1.5,
        "a bench blow stays 1.2 m in front of the ears: {bench}"
    );
    let moved = distance_of(
        &mut app,
        Sound::new("audio/tone.wav")
            .on(Channel::Impacts)
            .at(Vec3::new(0.0, 1.6, -1.2))
            .spatial(spatial),
    );
    assert!(
        moved > 3.0,
        "the same place without the request is judged from the camera: {moved}"
    );
}
