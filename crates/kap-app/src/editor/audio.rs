//! Sound output that follows the video clock.

use crate::ui::frame::Source;
use cpal::{
    FromSample, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    collections::VecDeque,
    io::Read,
    process::Child,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct RingState {
    samples: VecDeque<f32>,
    /// Samples that came too late and must be skipped, so sound catches up with the picture.
    owed: usize,
    finished: bool,
    closed: bool,
}

/// Bounded buffer between ffmpeg and the sound card.
#[derive(Default)]
pub struct Ring {
    state: Mutex<RingState>,
    space: Condvar,
}

impl Ring {
    /// Waits for space. Returns false when playback no longer needs the samples.
    fn push(&self, samples: &[f32], capacity: usize) -> bool {
        let mut state = lock(&self.state);
        while state.samples.len() >= capacity && !state.closed {
            state = self
                .space
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if state.closed {
            return false;
        }
        let skip = state.owed.min(samples.len());
        state.owed -= skip;
        state.samples.extend(&samples[skip..]);
        true
    }

    fn finish(&self) {
        lock(&self.state).finished = true;
    }

    fn close(&self) {
        lock(&self.state).closed = true;
        self.space.notify_all();
    }

    fn pop(&self, output: &mut [f32]) {
        let mut state = lock(&self.state);
        let count = output.len().min(state.samples.len());
        for (target, sample) in output.iter_mut().zip(state.samples.drain(..count)) {
            *target = sample;
        }
        output[count..].fill(0.);
        if !state.finished {
            state.owed += output.len() - count;
        }
        drop(state);
        self.space.notify_one();
    }
}

struct Shared {
    /// `f32` bits, 0.0..=1.0.
    volume: AtomicU32,
    playing: AtomicBool,
    ring: Mutex<Option<Arc<Ring>>>,
}

/// The sound card, open as long as the editor. Creating it never fails: without a device there is
/// simply no sound.
pub struct Output {
    shared: Arc<Shared>,
    format: Arc<Mutex<Option<(u16, u32)>>>,
    /// Dropping it ends the thread that owns the stream.
    _stop: mpsc::Sender<()>,
}

impl Output {
    pub fn new(volume: f32) -> Self {
        let shared = Arc::new(Shared {
            volume: AtomicU32::new(volume.to_bits()),
            playing: AtomicBool::new(false),
            ring: Mutex::new(None),
        });
        let format = Arc::new(Mutex::new(None));
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new().name("kap-audio".into()).spawn({
            let (shared, format) = (shared.clone(), format.clone());
            move || match open(shared) {
                Ok((_stream, opened)) => {
                    *lock(&format) = Some(opened);
                    // Returns with an error once the editor is gone.
                    let _ = stopped.recv();
                }
                Err(error) => log::warn!("Playing without sound: {error}"),
            }
        });
        if let Err(error) = thread {
            log::warn!("Playing without sound: {error}");
        }
        Self {
            shared,
            format,
            _stop: stop,
        }
    }

    /// Channels and sample rate once the device is open.
    pub fn format(&self) -> Option<(u16, u32)> {
        *lock(&self.format)
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume
            .store(volume.clamp(0., 1.).to_bits(), Ordering::Relaxed);
    }

    pub fn play(&self, track: Option<&Track>) {
        *lock(&self.shared.ring) = track.map(|track| track.ring.clone());
        self.shared.playing.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Release);
    }
}

fn open(shared: Arc<Shared>) -> Result<(cpal::Stream, (u16, u32)), cpal::Error> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or(cpal::Error::from(cpal::ErrorKind::DeviceNotAvailable))?;
    let supported = device.default_output_config()?;
    let config = supported.config();
    let format = (config.channels, config.sample_rate);
    use cpal::SampleFormat as F;
    let stream = match supported.sample_format() {
        F::F32 => build::<f32>(&device, config, shared),
        F::I16 => build::<i16>(&device, config, shared),
        F::U16 => build::<u16>(&device, config, shared),
        F::I32 => build::<i32>(&device, config, shared),
        F::U8 => build::<u8>(&device, config, shared),
        _ => Err(cpal::ErrorKind::UnsupportedConfig.into()),
    }?;
    stream.play()?;
    Ok((stream, format))
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: Arc<Shared>,
) -> Result<cpal::Stream, cpal::Error> {
    let mut buffer = Vec::new();
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            buffer.resize(data.len(), 0.);
            let ring = shared
                .playing
                .load(Ordering::Acquire)
                .then(|| lock(&shared.ring).clone())
                .flatten();
            match ring {
                Some(ring) => ring.pop(&mut buffer),
                None => buffer.fill(0.),
            }
            let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed));
            for (target, sample) in data.iter_mut().zip(&buffer) {
                *target = T::from_sample(sample * volume);
            }
        },
        |error| log::warn!("Audio output: {error}"),
        None,
    )
}

/// The sound of one playback run. Dropping it ends ffmpeg.
pub struct Track {
    ring: Arc<Ring>,
    child: Arc<Mutex<Child>>,
}

impl Track {
    pub fn start(
        source: &Source,
        start: f64,
        length: f64,
        (channels, rate): (u16, u32),
    ) -> kap_core::Result<Self> {
        let mut child = source.audio(start, length, channels, rate)?;
        let stdout = child.stdout.take();
        let track = Self {
            ring: Arc::default(),
            child: Arc::new(Mutex::new(child)),
        };
        let (ring, child) = (track.ring.clone(), track.child.clone());
        // Half a second hides scheduling hiccups and keeps memory small.
        let capacity = rate as usize * usize::from(channels) / 2;
        thread::Builder::new()
            .name("kap-audio-read".into())
            .spawn(move || {
                if let Some(stdout) = stdout {
                    read_samples(stdout, |samples| ring.push(samples, capacity));
                }
                ring.finish();
                super::player::reap(&child);
            })?;
        Ok(track)
    }
}

impl Drop for Track {
    fn drop(&mut self) {
        self.ring.close();
        let _ = lock(&self.child).kill();
    }
}

/// Calls `push` with whole samples until it returns false or the input ends.
fn read_samples(mut input: impl Read, mut push: impl FnMut(&[f32]) -> bool) {
    let mut bytes = [0; 16 * 1024];
    let mut kept = 0;
    let mut samples = Vec::with_capacity(bytes.len() / 4);
    loop {
        match input.read(&mut bytes[kept..]) {
            Ok(0) => return,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
            Ok(count) => {
                let length = kept + count;
                let whole = length - length % 4;
                samples.clear();
                samples.extend(
                    bytes[..whole]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                );
                if !push(&samples) {
                    return;
                }
                // A pipe may split a sample.
                bytes.copy_within(whole..length, 0);
                kept = length - whole;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_samples_are_skipped() {
        let ring = Ring::default();
        let mut out = [9.; 4];
        ring.push(&[1., 2.], 100);
        ring.pop(&mut out);
        assert_eq!(out, [1., 2., 0., 0.]);
        // 3 and 4 belonged to the silence above.
        ring.push(&[3.], 100);
        ring.push(&[4., 5., 6.], 100);
        ring.pop(&mut out[..2]);
        assert_eq!(out[..2], [5., 6.]);
    }

    #[test]
    fn closing_wakes_a_full_writer() {
        let ring = Arc::new(Ring::default());
        assert!(ring.push(&[0.; 8], 8));
        let writer = thread::spawn({
            let ring = ring.clone();
            move || ring.push(&[0.; 8], 8)
        });
        ring.close();
        assert!(!writer.join().unwrap());
    }

    #[test]
    fn samples_survive_split_reads() {
        struct Bytewise(Vec<u8>);
        impl Read for Bytewise {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let count = 3.min(self.0.len()).min(out.len());
                out[..count].copy_from_slice(&self.0[..count]);
                self.0.drain(..count);
                Ok(count)
            }
        }
        let bytes = [0.5f32, -1., 0.25]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut all = Vec::new();
        read_samples(Bytewise(bytes), |samples| {
            all.extend_from_slice(samples);
            true
        });
        assert_eq!(all, [0.5, -1., 0.25]);
    }
}
