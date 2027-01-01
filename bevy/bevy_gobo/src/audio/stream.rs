//! Streamed music: an OGG file that stays compressed in memory and is decoded a little at a time, as the sampler asks.
//!
//! Firewheel keeps a sample decoded: a minute of stereo is 23 MB at 48 kHz (43 MB measured in the process, S1), so four stems of a track
//! are out of the budget. A file whose name ends in `.stem.ogg` is loaded by [`StemLoader`] instead of the usual loader: the asset is
//! the bytes of the file (about a tenth of a megabyte per ten seconds) and a decoder that goes forward as the playhead does. The
//! sampler asks for the frames in order; when a loop begins again (`start_frame` goes back) the decoder is opened again.
//! A file of another rate than the engine's is resampled here, linearly, which is enough for music baked at the engine's rate
//! (the offline render and the usual device are both 48 kHz).

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::prelude::*;
use bevy_seedling::context::SampleRate;
use bevy_seedling::sample::AudioSample;
use firewheel::sample_resource::{SampleResource, SampleResourceInfo};
use std::io::Cursor;
use std::num::{NonZeroU32, NonZeroUsize};
use std::ops::Range;
use std::sync::{Arc, Mutex};
use symphonia::core::audio::{Audio, GenericAudioBufferRef};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;

/// The ending of a file the loader streams.
pub const STEM_EXTENSION: &str = "stem.ogg";

/// The decoder going forward through one file.
struct Reading {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    /// Decoded frames waiting (planar), starting at source frame `first`.
    queue: [Vec<f32>; 2],
    first: u64,
}

impl Reading {
    fn open(bytes: &Arc<[u8]>) -> Result<(Reading, u32, usize, Option<u64>), String> {
        let source = Cursor::new(bytes.clone());
        let stream = MediaSourceStream::new(Box::new(source), MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        hint.with_extension("ogg");
        let reader = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| e.to_string())?;
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or("no audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or("no audio parameters")?;
        let rate = params.sample_rate.ok_or("unknown sample rate")?;
        let channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(2);
        let frames = track.num_frames;
        let id = track.id;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default().gapless(true))
            .map_err(|e| e.to_string())?;
        Ok((
            Reading {
                reader,
                decoder,
                track: id,
                queue: [Vec::new(), Vec::new()],
                first: 0,
            },
            rate,
            channels,
            frames,
        ))
    }

    /// Decode one more packet into the queue. False when the file is over.
    fn more(&mut self) -> bool {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(Some(p)) => p,
                _ => return false,
            };
            if packet.track_id != self.track {
                continue;
            }
            if let Ok(GenericAudioBufferRef::F32(buffer)) = self.decoder.decode(&packet) {
                let mut planes = buffer.iter_planes();
                let left = planes.next();
                let right = planes.next().or(left);
                if let (Some(l), Some(r)) = (left, right) {
                    self.queue[0].extend_from_slice(l);
                    self.queue[1].extend_from_slice(r);
                }
                return true;
            }
        }
    }

    fn queued_to(&self) -> u64 {
        self.first + self.queue[0].len() as u64
    }

    /// Forget the frames before `frame` (they were played).
    fn forget_before(&mut self, frame: u64) {
        if frame > self.first {
            let drop = ((frame - self.first) as usize).min(self.queue[0].len());
            self.queue[0].drain(..drop);
            self.queue[1].drain(..drop.min(self.queue[1].len()));
            self.first += drop as u64;
        }
    }
}

/// A stem: the bytes of an OGG file and the decoder that is reading it.
pub struct StreamedOgg {
    bytes: Arc<[u8]>,
    rate: NonZeroU32,
    source_rate: u32,
    channels: usize,
    /// Length in frames of the stream rate.
    frames: u64,
    /// The decoder and the next frame (of the stream rate) it will give.
    state: Mutex<Option<(Reading, u64)>>,
}

impl StreamedOgg {
    /// Open the file (when the file does not say how long it is, it is read through once, which costs a few milliseconds and keeps nothing).
    pub fn open(bytes: Vec<u8>, rate: NonZeroU32) -> Result<StreamedOgg, String> {
        let bytes: Arc<[u8]> = bytes.into();
        let (mut reading, source_rate, channels, known) = Reading::open(&bytes)?;
        let total = match known {
            Some(n) => n,
            None => {
                let mut n = 0u64;
                while reading.more() {
                    n += reading.queue[0].len() as u64;
                    reading.queue[0].clear();
                    reading.queue[1].clear();
                }
                n
            }
        };
        let frames = (total as f64 * f64::from(rate.get()) / f64::from(source_rate)).round() as u64;
        // the decoder is made when the stem is first read: a stem that is loaded and not playing holds only its bytes
        Ok(StreamedOgg {
            bytes,
            rate,
            source_rate,
            channels: channels.clamp(1, 2),
            frames,
            state: Mutex::new(None),
        })
    }

    /// The seconds the file lasts.
    pub fn seconds(&self) -> f64 {
        self.frames as f64 / f64::from(self.rate.get())
    }

    /// Decode `frames` frames from `start` as left/right pairs (what the audio thread reads, for tests and tools). Shorter at the end of the stem.
    pub fn decode(&self, start: u64, frames: usize) -> Vec<[f32; 2]> {
        let mut left = vec![0.0f32; frames];
        let mut right = vec![0.0f32; frames];
        let n = self.fill_buffers(&mut [&mut left, &mut right], 0..frames, start);
        (0..n).map(|i| [left[i], right[i]]).collect()
    }

    /// The compressed bytes this stem holds in memory.
    pub fn bytes(&self) -> usize {
        self.bytes.len()
    }
}

impl SampleResourceInfo for StreamedOgg {
    fn num_channels(&self) -> NonZeroUsize {
        NonZeroUsize::new(self.channels).expect("channels")
    }
    fn len_frames(&self) -> u64 {
        self.frames
    }
    fn sample_rate(&self) -> Option<NonZeroU32> {
        Some(self.rate)
    }
}

impl SampleResource for StreamedOgg {
    fn fill_buffers(&self, out: &mut [&mut [f32]], range: Range<usize>, start_frame: u64) -> usize {
        if start_frame >= self.frames || range.is_empty() {
            return 0;
        }
        let n = (range.len() as u64).min(self.frames - start_frame) as usize;
        let Ok(mut guard) = self.state.lock() else {
            return 0;
        };
        // the next frame this decoder would give is where the sampler is, or the decoder starts again
        if !matches!(guard.as_ref(), Some((_, next)) if *next == start_frame) {
            let Ok((fresh, ..)) = Reading::open(&self.bytes) else {
                return 0;
            };
            *guard = Some((fresh, 0));
        }
        let Some((reading, next)) = guard.as_mut() else {
            return 0;
        };
        let ratio = f64::from(self.source_rate) / f64::from(self.rate.get());
        // read ahead to the last frame this block needs (and, for a start that is not the beginning, drop what comes before it)
        let first_src = (start_frame as f64 * ratio).floor() as u64;
        let last_src = ((start_frame + n as u64) as f64 * ratio).ceil() as u64 + 2;
        while reading.queued_to() < last_src {
            if !reading.more() {
                break;
            }
            reading.forget_before(first_src);
        }
        let channels = self.channels;
        for i in 0..n {
            let pos = (start_frame + i as u64) as f64 * ratio;
            let whole = pos.floor() as u64;
            let frac = (pos - whole as f64) as f32;
            let at = whole.saturating_sub(reading.first) as usize;
            for (c, buf) in out.iter_mut().enumerate().take(2) {
                let plane = &reading.queue[c.min(channels - 1)];
                let a = plane.get(at).copied().unwrap_or(0.0);
                let b = plane.get(at + 1).copied().unwrap_or(a);
                buf[range.start + i] = if ratio == 1.0 { a } else { a + (b - a) * frac };
            }
        }
        *next = start_frame + n as u64;
        reading.forget_before(((*next as f64) * ratio).floor() as u64);
        n
    }
}

/// Loads `*.stem.ogg` as streamed samples. Registered when the audio stream has started (the rate is the stream's).
#[derive(TypePath)]
pub(crate) struct StemLoader {
    pub(crate) rate: SampleRate,
}

impl AssetLoader for StemLoader {
    type Asset = AudioSample;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        load_context: &mut LoadContext<'_>,
    ) -> Result<AudioSample, std::io::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let rate = self.rate.get();
        let ogg = StreamedOgg::open(bytes, rate)
            .map_err(|e| std::io::Error::other(format!("{}: {e}", load_context.path())))?;
        let original = NonZeroU32::new(ogg.source_rate).unwrap_or(rate);
        Ok(AudioSample::new(ogg, original))
    }

    fn extensions(&self) -> &[&str] {
        &[STEM_EXTENSION]
    }
}

/// Add the loader to the app: promised now (so a load that comes first waits), made when the stream starts.
pub(crate) fn install(app: &mut App) {
    if let Some(server) = app.world().get_resource::<AssetServer>() {
        server.preregister_loader::<StemLoader>(&[STEM_EXTENSION]);
        app.add_observer(register);
    }
}

fn register(_: On<bevy_seedling::context::StreamStartEvent>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let Some(rate) = world.get_resource::<SampleRate>().cloned() else {
            return;
        };
        world
            .resource::<AssetServer>()
            .register_loader(StemLoader { rate });
    });
}
