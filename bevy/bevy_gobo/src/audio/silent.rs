//! The build with no audio engine (cargo feature `audio` off): the few names the rest of the crate and the games use, with nothing behind them.
//! `GoboAudio` keeps its books (`books_only`), so scripts that play sounds run and the log says what they asked for.
use bevy::prelude::*;
use std::path::Path;

/// A sound file as an asset (never loaded here).
#[derive(Asset, TypePath)]
pub struct AudioSample;

/// The listener's entity.
#[derive(Component)]
pub struct GoboListener;

/// Every voice the engine plays carries this (no voice exists without the engine).
#[derive(Component, Clone, Debug)]
pub struct GoboVoice {
    pub id: u64,
    pub channel: super::Channel,
    pub priority: i32,
    pub path: String,
    pub bank: Option<String>,
}

/// The ending of a file the loader streams.
pub const STEM_EXTENSION: &str = "stem.ogg";
/// The rate of the offline render.
pub const OFFLINE_RATE: u32 = 48_000;
/// Frames per block.
pub const BLOCK: usize = 256;

/// The offline backend does not exist without the engine.
#[derive(Resource)]
pub struct OfflineAudio {
    pub frames: u64,
}

/// A stem that cannot be read without the engine.
pub struct StreamedOgg;

/// Write interleaved stereo samples as a 32-bit float WAV.
pub fn write_wav(path: &Path, samples: &[f32], rate: u32) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let data_len = (samples.len() * 4) as u32;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&3u16.to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * 8).to_le_bytes())?;
    f.write_all(&8u16.to_le_bytes())?;
    f.write_all(&32u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    for s in samples {
        f.write_all(&s.to_le_bytes())?;
    }
    f.flush()
}

/// The level of a stretch of interleaved stereo samples: `(peak, rms)` in dBFS (`-inf` for silence).
pub fn level_db(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (f32::NEG_INFINITY, f32::NEG_INFINITY);
    }
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    let db = |v: f32| if v <= 0.0 { f32::NEG_INFINITY } else { 20.0 * v.log10() };
    (db(peak), db(rms))
}
