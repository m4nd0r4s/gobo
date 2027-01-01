//! The verdict of the audio engine: memory, CPU and latency, measured on the real engine.
//!
//! ```text
//! cargo run --release -p bevy_gobo --example audio_probe -- <assets dir with audio/*.wav> [device|offline]
//! ```
//!
//! `off` runs the same loop with no engine (the baseline of the idle number).
//! `device` opens the real output (the master volume is at -60 dB: nothing is heard) and runs in real
//! time; `offline` renders as fast as it can and reports the render time per second of audio.
//! Phases: the engine up and idle, the whole `audio/` folder loaded, a 60 s stereo music track loaded
//! and playing, 48 looping voices, then 200 one-shots for the latency.
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy_gobo::*;
use std::time::{Duration, Instant};

fn ps(field: &str) -> String {
    let out = std::process::Command::new("ps")
        .args([
            "-o",
            &format!("{field}="),
            "-p",
            &std::process::id().to_string(),
        ])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn rss_mb() -> f32 {
    ps("rss").parse::<f32>().unwrap_or(0.0) / 1024.0
}

/// CPU seconds the process has used (ps gives hundredths).
fn cpu_secs() -> f64 {
    ps("time").split(':').fold(0.0, |acc, part| {
        acc * 60.0 + part.parse::<f64>().unwrap_or(0.0)
    })
}

struct Probe {
    app: App,
    device: bool,
}

impl Probe {
    /// Run for `secs` of the game's time (real time on the device, as fast as possible offline).
    fn run(&mut self, secs: f32) {
        if self.device {
            let end = Instant::now() + Duration::from_secs_f32(secs);
            while Instant::now() < end {
                let frame = Instant::now();
                self.app.update();
                std::thread::sleep(Duration::from_millis(16).saturating_sub(frame.elapsed()));
            }
        } else {
            for _ in 0..(secs / 0.016).ceil() as usize {
                self.app.update();
            }
        }
    }

    fn audio(&mut self) -> Mut<'_, GoboAudio> {
        self.app.world_mut().resource_mut::<GoboAudio>()
    }

    /// Wait until every preloaded sound is decoded.
    fn wait_loaded(&mut self, want: usize) {
        for _ in 0..4000 {
            self.app.update();
            std::thread::sleep(Duration::from_millis(2));
            let assets = self.app.world().resource::<Assets<AudioSample>>();
            if self.app.world().resource::<GoboAudio>().preloaded(assets) >= want {
                return;
            }
        }
        panic!("the sounds did not load");
    }

    /// Offline only: the time the audio graph alone takes to render 5 s, as a share of real time.
    fn dsp_pct(&mut self) -> f64 {
        let t = Instant::now();
        self.app
            .world_mut()
            .resource_mut::<OfflineAudio>()
            .render_seconds(5.0);
        t.elapsed().as_secs_f64() / 5.0 * 100.0
    }

    /// CPU used by the whole process over `secs`, as a share of one core (offline: render time per audio second).
    fn cpu_over(&mut self, secs: f32) -> f64 {
        if self.device {
            let (a, t) = (cpu_secs(), Instant::now());
            self.run(secs);
            (cpu_secs() - a) / t.elapsed().as_secs_f64() * 100.0
        } else {
            let t = Instant::now();
            self.run(secs);
            t.elapsed().as_secs_f64() / f64::from(secs) * 100.0
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let assets = std::path::PathBuf::from(args.get(1).expect("the assets folder"));
    let mode = args.get(2).map_or("device", String::as_str);
    let device = mode != "offline";
    // an assets root of its own: the folder `audio` of the game and a music track made here
    let root = std::env::temp_dir().join(format!("audio-probe-{}", std::process::id()));
    std::fs::create_dir_all(root.join("probe")).unwrap();
    std::os::unix::fs::symlink(assets.join("audio"), root.join("audio")).unwrap();
    let music: Vec<f32> = (0..44_100 * 60)
        .flat_map(|i| {
            let t = i as f32 / 44_100.0;
            let s = (t * 220.0 * std::f32::consts::TAU).sin() * 0.2
                + (t * 331.0 * std::f32::consts::TAU).sin() * 0.15
                + ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.05;
            [s, s * 0.9]
        })
        .collect();
    write_wav(&root.join("probe/music.wav"), &music, 44_100).unwrap();

    let mut app = App::new();
    app.insert_resource(match mode {
        "offline" => AudioBackend::Offline,
        "off" => AudioBackend::Off,
        _ => AudioBackend::Device,
    });
    if !device {
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
    }
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin {
            file_path: root.to_string_lossy().into_owned(),
            ..default()
        },
        bevy::transform::TransformPlugin,
        GoboPlugin,
    ));
    app.finish();
    app.cleanup();
    let mut p = Probe { app, device };
    p.audio().set_volume(Bus::Master, 0.001);
    println!(
        "mode: {}",
        if device {
            "device (real time, master at -60 dB)"
        } else {
            "offline"
        }
    );

    p.run(2.0);
    if mode == "off" {
        // the cost of this program's own loop, with no engine: what the idle of the others is measured against
        println!(
            "no engine, idle loop: rss {:.1} MB   cpu {:.2} %",
            rss_mb(),
            p.cpu_over(10.0)
        );
        return;
    }
    let rss_up = rss_mb();
    let cpu_idle = p.cpu_over(10.0);
    println!("engine up, idle:        rss {rss_up:7.1} MB   cpu {cpu_idle:5.2} %");
    if !device {
        let dsp = p.dsp_pct();
        println!("  graph alone, idle: {dsp:.2} % of real time");
    }

    let n = p.audio().preload_dir(&assets.join("audio"), "audio");
    p.wait_loaded(n);
    p.run(1.0);
    let rss_sounds = rss_mb();
    println!(
        "{n} sounds loaded:      rss {rss_sounds:7.1} MB   (+{:.1} MB)",
        rss_sounds - rss_up
    );

    p.audio().preload("probe/music.wav");
    p.wait_loaded(n + 1);
    p.audio().play_music("probe/music.wav", 0.0);
    p.run(2.0);
    let rss_music = rss_mb();
    let cpu_music = p.cpu_over(5.0);
    println!(
        "60 s stereo music:      rss {rss_music:7.1} MB   (+{:.1} MB)   cpu {cpu_music:5.2} %",
        rss_music - rss_sounds
    );

    // 48 voices in all: the music is one of them, so 47 loops over the channels that have room
    let names: Vec<String> = std::fs::read_dir(assets.join("audio"))
        .unwrap()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|f| f.ends_with(".wav"))
        .collect();
    let channels = [
        (Channel::Sfx, 12),
        (Channel::Impacts, 12),
        (Channel::Steps, 8),
        (Channel::Voices, 10),
        (Channel::Craft, 4),
        (Channel::Beds, 1),
    ];
    let mut ids = Vec::new();
    let mut k = 0;
    for (channel, count) in channels {
        for _ in 0..count {
            let name = &names[k % names.len()];
            k += 1;
            let at = Vec3::new((k % 7) as f32 - 3.0, 0.0, -((k % 5) as f32) - 2.0);
            let mut sound = Sound::new(&format!("audio/{name}"))
                .on(channel)
                .volume(0.5)
                .pitch(0.9 + (k % 5) as f32 * 0.05);
            if channel.spatial() {
                sound = sound.at(at);
            }
            ids.push(p.audio().loop_sound(sound));
        }
    }
    p.run(2.0);
    let voices = p.audio().stats.voices;
    if !device {
        let dsp = p.dsp_pct();
        println!("  graph alone, {voices} voices: {dsp:.2} % of real time");
    }
    let cpu_48 = p.cpu_over(10.0);
    let rss_48 = rss_mb();
    for id in ids {
        p.audio().stop_loop(id, 0.0);
    }
    p.audio().stop_music(0.0);
    p.run(2.0);
    // the same idle again after the voices: the mean of the two is what the voices are measured against
    let cpu_idle_after = p.cpu_over(10.0);
    let idle = (cpu_idle + cpu_idle_after) / 2.0;
    println!(
        "{voices} voices (music + loops): rss {rss_48:7.1} MB   cpu {cpu_48:5.2} %   idle before/after {cpu_idle:.2}/{cpu_idle_after:.2} %   -> audio alone {:.2} % of a core",
        cpu_48 - idle
    );
    p.run(1.0);

    // latency: a sound every 0.2 s
    p.audio().stats.latency_ms.clear();
    for _ in 0..200 {
        p.audio().play("audio/hit_wood_1.wav", 0.5, 1.0);
        p.run(0.2);
    }
    let lat = p.audio().stats.latency_ms.clone();
    let mut sorted = lat.clone();
    sorted.sort_by(f32::total_cmp);
    let mean = sorted.iter().sum::<f32>() / sorted.len().max(1) as f32;
    let p95 = sorted.get(sorted.len() * 95 / 100).copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    let block = std::env::var("GOBO_AUDIO_BLOCK")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(512.0);
    println!(
        "latency, ask to first block ({} sounds): mean {mean:.1} ms   p95 {p95:.1} ms   max {max:.1} ms",
        lat.len()
    );
    if device {
        println!(
            "plus the device block of {block} frames: {:.1} ms at 48 kHz -> ask to speaker about {:.1} ms (mean) / {:.1} ms (p95)",
            block / 48.0,
            mean + block / 48.0,
            p95 + block / 48.0
        );
    }
    let stats = p.audio().stats.clone();
    println!(
        "peak voices {}  stolen {}  dropped {}",
        stats.peak_voices, stats.stolen, stats.dropped
    );
    let _ = std::fs::remove_dir_all(&root);
}
