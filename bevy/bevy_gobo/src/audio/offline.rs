//! The no-device backend: the audio graph is run by the game's own clock and what comes out can be
//! kept, written to a WAV file and analysed. A test (or a bot) hears nothing, and sees everything.
//!
//! `bevy_seedling` has a mock backend, but it runs in a thread of its own and throws the sound away.
//! This one holds the Firewheel processor in a resource and calls it from the schedule, a block at a
//! time, for as many frames as the clock moved: with `TimeUpdateStrategy::ManualDuration` the render
//! is exact and repeatable.

use audioadapter_buffers::direct::InterleavedSlice;
use bevy::prelude::*;
use bevy_seedling::context::{AudioContext, SampleRate};
use bevy_seedling::platform::initialize_stream;
use bevy_seedling::prelude::{SeedlingStartupSystems, SeedlingSystems};
use firewheel::backend::BackendProcessInfo;
use firewheel::node::StreamStatus;
use firewheel::processor::FirewheelProcessor;
use firewheel::{ActivateInfo, FirewheelContext};
use std::num::{NonZero, NonZeroU32};
use std::path::Path;
use std::sync::Mutex;

/// The rate of the offline render.
pub const OFFLINE_RATE: u32 = 48_000;
/// Frames per block: 256 is 5.3 ms, the size of a device buffer.
pub const BLOCK: usize = 256;
const CHANNELS: usize = 2;

/// The offline backend, once the engine has started it.
#[derive(Resource)]
pub struct OfflineAudio {
    processor: Mutex<FirewheelProcessor>,
    /// Frames rendered since the start.
    pub frames: u64,
    /// Fractions of a frame the clock has run ahead by.
    carry: f64,
    /// The output kept so far (interleaved stereo), when a capture is on.
    capture: Option<Vec<f32>>,
    /// The loudest sample of the last block, both channels.
    pub last_peak: f32,
}

impl OfflineAudio {
    /// Seconds rendered.
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / f64::from(OFFLINE_RATE)
    }

    /// Start keeping the output (what was kept before is lost).
    pub fn start_capture(&mut self) {
        self.capture = Some(Vec::new());
    }

    /// Is a capture going?
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Stop the capture and give back the interleaved stereo samples at [`OFFLINE_RATE`].
    pub fn take_capture(&mut self) -> Vec<f32> {
        self.capture.take().unwrap_or_default()
    }

    /// How many frames the capture holds so far.
    pub fn captured_frames(&self) -> usize {
        self.capture.as_ref().map_or(0, |c| c.len() / CHANNELS)
    }

    /// Run the graph for `frames` frames.
    pub fn render(&mut self, frames: usize) {
        let input = [0f32; BLOCK * CHANNELS];
        let mut output = [0f32; BLOCK * CHANNELS];
        let mut left = frames;
        let mut processor = self.processor.lock().expect("the audio processor");
        while left > 0 {
            let n = left.min(BLOCK);
            let ins =
                InterleavedSlice::new(&input[..n * CHANNELS], CHANNELS, n).expect("input block");
            let mut outs = InterleavedSlice::new_mut(&mut output[..n * CHANNELS], CHANNELS, n)
                .expect("output block");
            processor.process(
                &ins,
                &mut outs,
                BackendProcessInfo {
                    frames: n,
                    process_timestamp: None,
                    duration_since_stream_start: std::time::Duration::from_secs_f64(
                        self.frames as f64 / f64::from(OFFLINE_RATE),
                    ),
                    input_stream_status: StreamStatus::empty(),
                    output_stream_status: StreamStatus::empty(),
                    dropped_frames: 0,
                    process_to_playback_delay: None,
                },
            );
            self.last_peak = output[..n * CHANNELS]
                .iter()
                .fold(0.0f32, |m, s| m.max(s.abs()));
            if let Some(c) = &mut self.capture {
                c.extend_from_slice(&output[..n * CHANNELS]);
            }
            self.frames += n as u64;
            left -= n;
        }
    }

    /// Render `seconds` of audio (the clock of the app is not used).
    pub fn render_seconds(&mut self, seconds: f64) {
        let exact = seconds * f64::from(OFFLINE_RATE) + self.carry;
        let frames = exact.floor();
        self.carry = exact - frames;
        self.render(frames as usize);
    }
}

/// The backend: starts the stream at [`OFFLINE_RATE`] and hands the processor to [`OfflineAudio`].
pub(crate) struct OfflineBackendPlugin;

impl Plugin for OfflineBackendPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostStartup,
            start_stream.in_set(SeedlingStartupSystems::StreamInitialization),
        )
        .add_systems(
            Last,
            drive
                .after(SeedlingSystems::Flush)
                .run_if(resource_exists::<OfflineAudio>),
        );
    }
}

fn start_stream(mut context: ResMut<AudioContext>, mut commands: Commands) {
    let processor = context.with(|c: &mut FirewheelContext| {
        c.activate(ActivateInfo {
            sample_rate: NonZero::new(OFFLINE_RATE).expect("rate"),
            max_block_frames: NonZero::new(BLOCK as u32).expect("block"),
            num_stream_in_channels: CHANNELS as u32,
            num_stream_out_channels: CHANNELS as u32,
            input_to_output_latency_seconds: 0.0,
        })
        .expect("the offline audio stream")
    });
    commands.insert_resource(OfflineAudio {
        processor: Mutex::new(processor),
        frames: 0,
        carry: 0.0,
        capture: None,
        last_peak: 0.0,
    });
    initialize_stream(
        SampleRate::new(NonZeroU32::new(OFFLINE_RATE).expect("rate")),
        commands,
    );
}

/// Run the audio for as long as the clock of the app moved.
fn drive(mut audio: ResMut<OfflineAudio>, time: Res<Time<Real>>) {
    audio.render_seconds(f64::from(time.delta_secs()));
}

/// Write interleaved stereo samples as a 32-bit float WAV (so that a level over 0 dBFS is not clipped by the file).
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
    f.write_all(&3u16.to_le_bytes())?; // IEEE float
    f.write_all(&(CHANNELS as u16).to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * CHANNELS as u32 * 4).to_le_bytes())?;
    f.write_all(&((CHANNELS * 4) as u16).to_le_bytes())?;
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
    let db = |v: f32| {
        if v <= 0.0 {
            f32::NEG_INFINITY
        } else {
            20.0 * v.log10()
        }
    };
    (db(peak), db(rms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_of_a_known_signal() {
        let (peak, rms) = level_db(&[0.5, -0.5, 0.5, -0.5]);
        assert!((peak + 6.0206).abs() < 1e-3 && (rms + 6.0206).abs() < 1e-3);
        assert_eq!(level_db(&[0.0; 8]).0, f32::NEG_INFINITY);
    }

    #[test]
    fn a_wav_has_the_right_header() {
        let dir = std::env::temp_dir().join("gobo_wav_test");
        let path = dir.join("t.wav");
        write_wav(&path, &[0.0, 0.25, -0.25, 1.0], 48_000).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 16);
        assert_eq!(bytes.len(), 44 + 16);
        let _ = std::fs::remove_dir_all(dir);
    }
}
