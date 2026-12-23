//! Playback without a browser: ffmpeg decodes at display size, a reader thread keeps a few frames
//! ready, and the window shows the newest one whose time has come.

use super::{
    audio::{Output, Track},
    dimensions::Dimensions,
    timeline::Trim,
};
use crate::ui::frame::{Source, render_image};
use gpui::{Context, RenderImage, Task, Window};
use std::{
    io::Read,
    process::Child,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, TryRecvError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

/// Frames decoded ahead. At 1800 x 1012 one frame is 7 MB.
const QUEUE: usize = 4;
/// Starting the next loop this early hides ffmpeg's start-up time.
const PREROLL: f64 = 0.6;
/// Wait for the window size to settle before decoding at the new one.
const RESIZE_DELAY: Duration = Duration::from_millis(250);

/// Collects a finished child so it doesn't stay behind as a zombie.
pub(super) fn reap(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = child.kill();
    let _ = child.wait();
}

struct TimedFrame {
    /// Seconds in the video.
    time: f64,
    image: Arc<RenderImage>,
}

/// One uninterrupted stretch of playback. Dropping it stops its processes and threads.
struct Session {
    start: f64,
    frames: Receiver<TimedFrame>,
    next: Option<TimedFrame>,
    track: Option<Track>,
    tried_sound: bool,
    child: Arc<Mutex<Child>>,
    /// Set by the reader once at least one frame arrived.
    has_frame: Arc<AtomicBool>,
    is_over: bool,
    used_hardware: bool,
}

impl Session {
    fn start(
        source: &Source,
        start: f64,
        end: f64,
        fps: f64,
        size: Dimensions,
        audio: Option<(u16, u32)>,
    ) -> kap_core::Result<Self> {
        let length = (end - start).max(0.001);
        let used_hardware = source.uses_hardware();
        let mut child = source.video(start, length, fps, size)?;
        let stdout = child.stdout.take();
        let (sender, frames) = sync_channel(QUEUE);
        // Built before the thread starts, so an error below still ends the child.
        let session = Self {
            start,
            frames,
            next: None,
            tried_sound: audio.is_some(),
            track: audio.and_then(|format| {
                Track::start(source, start, length, format)
                    .inspect_err(|error| log::warn!("Playing without sound: {error}"))
                    .ok()
            }),
            child: Arc::new(Mutex::new(child)),
            has_frame: Arc::default(),
            is_over: false,
            used_hardware,
        };
        let (child, has_frame) = (session.child.clone(), session.has_frame.clone());
        thread::Builder::new()
            .name("kap-video-read".into())
            .spawn(move || {
                if let Some(stdout) = stdout {
                    read_frames(stdout, start, fps, size, &sender, &has_frame);
                }
                drop(sender);
                reap(&child);
            })?;
        Ok(session)
    }

    fn is_ready(&mut self) -> bool {
        self.fill();
        self.next.is_some() || self.is_over
    }

    fn failed(&self) -> bool {
        self.is_over && !self.has_frame.load(Ordering::Acquire)
    }

    fn fill(&mut self) {
        if self.next.is_none() && !self.is_over {
            match self.frames.try_recv() {
                Ok(frame) => self.next = Some(frame),
                Err(TryRecvError::Disconnected) => self.is_over = true,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    /// The newest frame due at `time`; older ones are skipped.
    fn take_due(&mut self, time: f64) -> Option<Arc<RenderImage>> {
        let mut due = None;
        loop {
            self.fill();
            // Half a millisecond absorbs rounding between the clock and frame times.
            match self.next.take_if(|frame| frame.time <= time + 0.0005) {
                Some(frame) => due = Some(frame.image),
                None => return due,
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The reader notices the closed pipe or channel, then collects the child.
        let _ = self
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill();
    }
}

fn read_frames(
    mut input: impl Read,
    start: f64,
    fps: f64,
    size: Dimensions,
    sender: &SyncSender<TimedFrame>,
    has_frame: &AtomicBool,
) {
    let length = size.width as usize * size.height as usize * 4;
    for index in 0u32.. {
        let mut pixels = vec![0; length];
        if input.read_exact(&mut pixels).is_err() {
            return;
        }
        let Some(image) = render_image(size, pixels) else {
            return;
        };
        has_frame.store(true, Ordering::Release);
        let time = start + f64::from(index) / fps;
        if sender.send(TimedFrame { time, image }).is_err() {
            return;
        }
    }
}

/// Shows single frames on demand. While one is decoding only the newest request is remembered, so
/// scrubbing never works through a backlog.
#[derive(Default)]
struct Stills {
    pending: Option<f64>,
    running: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Paused,
    /// Waiting for the first frame.
    Starting,
    /// The clock showed `at` at `since`.
    Playing {
        since: Instant,
        at: f64,
    },
}

pub struct Player {
    pub source: Source,
    video_size: Dimensions,
    fps: f64,
    has_audio: bool,
    pub trim: Trim,
    time: f64,
    state: State,
    size: Dimensions,
    wanted_size: Dimensions,
    resize: Option<Task<()>>,
    session: Option<Session>,
    /// The start of the trimmed range, ready before the current run ends.
    preroll: Option<Session>,
    image: Option<Arc<RenderImage>>,
    stills: Stills,
    output: Option<Output>,
    muted: bool,
    volume: f32,
    pub error: Option<String>,
}

impl Player {
    pub fn new(
        source: Source,
        info: &kap_core::VideoInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // The atlas belongs to the window, so give the last frame back with it.
        cx.on_release_in(window, |player, window, _| {
            if let Some(image) = player.image.take() {
                let _ = window.drop_image(image);
            }
        })
        .detach();
        let video_size = Dimensions {
            width: info.width,
            height: info.height,
        };
        let fps = if info.fps.is_finite() && info.fps >= 1. {
            info.fps.min(120.)
        } else {
            30.
        };
        let size = video_size.fit(900, 900);
        Self {
            source,
            video_size,
            fps,
            has_audio: info.has_audio,
            trim: Trim::new(info.duration),
            time: 0.,
            state: State::Paused,
            size,
            wanted_size: size,
            resize: None,
            session: None,
            preroll: None,
            image: None,
            stills: Stills::default(),
            output: info.has_audio.then(|| Output::new(1.)),
            muted: false,
            volume: 1.,
            error: None,
        }
    }

    pub fn image(&self) -> Option<Arc<RenderImage>> {
        self.image.clone()
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    pub fn has_audio(&self) -> bool {
        self.has_audio
    }

    pub fn is_playing(&self) -> bool {
        self.state != State::Paused
    }

    pub fn is_muted(&self) -> bool {
        self.muted || !self.has_audio
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.muted = muted;
        self.apply_volume(cx);
    }

    pub fn set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.volume = volume.clamp(0., 1.);
        self.muted = self.volume == 0.;
        self.apply_volume(cx);
    }

    fn apply_volume(&mut self, cx: &mut Context<Self>) {
        if let Some(output) = &self.output {
            output.set_volume(if self.muted { 0. } else { self.volume });
        }
        cx.notify();
    }

    fn show(&mut self, image: Arc<RenderImage>, window: &mut Window) {
        if let Some(old) = self.image.replace(image) {
            // Every frame is a new image; without this the texture atlas grows forever.
            let _ = window.drop_image(old);
        }
    }

    /// Last moment that still has a frame.
    fn last_frame(&self) -> f64 {
        (self.trim.duration - 1. / self.fps).max(0.)
    }

    fn begin(&mut self, start: f64) -> Option<Session> {
        let audio = self.output.as_ref().and_then(Output::format);
        match Session::start(
            &self.source,
            start,
            self.trim.end,
            self.fps,
            self.size,
            audio,
        ) {
            Ok(session) => {
                self.error = None;
                Some(session)
            }
            Err(error) => {
                self.error = Some(error.to_string());
                None
            }
        }
    }

    pub fn play(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            return;
        }
        // At the end, play from the start again.
        if self.time >= self.trim.end - 0.5 / self.fps || self.time < self.trim.start {
            self.time = self.trim.start;
            self.session = None;
        }
        self.stills.pending = None;
        self.resume(cx);
    }

    /// Runs on from `self.time`, reusing the decoder if it is still there.
    fn resume(&mut self, cx: &mut Context<Self>) {
        if self.session.is_none() {
            self.session = self.begin(self.time);
        }
        self.state = if self.session.is_some() {
            State::Starting
        } else {
            State::Paused
        };
        cx.notify();
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        self.state = State::Paused;
        if let Some(output) = &self.output {
            output.pause();
        }
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.is_playing() {
            self.pause(cx);
        } else {
            self.play(cx);
        }
    }

    /// Decoders started for another position, range or size are useless now.
    fn discard_sessions(&mut self) {
        self.session = None;
        self.preroll = None;
        if let Some(output) = &self.output {
            output.pause();
        }
    }

    /// Jumps inside the trimmed range and keeps playing if it was.
    pub fn seek(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.time = self.trim.clamp(time);
        self.discard_sessions();
        if self.is_playing() {
            self.resume(cx);
        } else {
            self.request_still(window, cx);
        }
        cx.notify();
    }

    pub fn step(&mut self, frames: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.pause(cx);
        self.seek(self.time + frames / self.fps, window, cx);
    }

    pub fn set_trim_start(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.trim.set_start(time);
        self.pause(cx);
        self.seek(self.trim.start, window, cx);
    }

    pub fn set_trim_end(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.trim.set_end(time);
        self.pause(cx);
        self.seek(self.trim.end, window, cx);
    }

    pub fn request_still(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stills.pending = Some(self.time.min(self.last_frame()));
        if self.stills.running.is_none() {
            self.next_still(window, cx);
        }
    }

    fn next_still(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(time) = self.stills.pending.take() else {
            self.stills.running = None;
            return;
        };
        let (source, size) = (self.source.clone(), self.size);
        self.stills.running = Some(crate::ui::window::background(
            window,
            cx,
            move || source.still(time, size),
            |player, result, window, cx| {
                // Playback may have started meanwhile and owns the picture then.
                if !player.is_playing() {
                    match result {
                        Ok(image) => {
                            player.show(image, window);
                            player.error = None;
                        }
                        Err(error) => player.error = Some(error.to_string()),
                    }
                }
                player.next_still(window, cx);
                cx.notify();
            },
        ));
    }

    /// Tells the player how many device pixels it covers.
    pub fn set_view_size(
        &mut self,
        width: u32,
        height: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = self.video_size.fit(width, height);
        if size == self.wanted_size {
            return;
        }
        self.wanted_size = size;
        self.resize = Some(cx.spawn_in(window, async move |player, cx| {
            cx.background_executor().timer(RESIZE_DELAY).await;
            let _ = player.update_in(cx, |player, window, cx| {
                player.size = player.wanted_size;
                let time = player.time;
                player.seek(time, window, cx);
            });
        }));
    }

    /// Opening the sound card can take longer than the first frame. Starting the sound late is fine:
    /// the ring skips what was missed.
    fn attach_sound(&mut self) {
        let (Some(output), Some(session)) = (&self.output, &mut self.session) else {
            return;
        };
        let Some(format) = output.format().filter(|_| !session.tried_sound) else {
            return;
        };
        session.tried_sound = true;
        let length = self.trim.end - self.time;
        if length > 0.1 {
            match Track::start(&self.source, self.time, length, format) {
                Ok(track) => {
                    output.play(Some(&track));
                    session.track = Some(track);
                }
                Err(error) => log::warn!("Playing without sound: {error}"),
            }
        }
    }

    /// Advances to the current clock time. Called once per drawn frame while playing.
    pub fn tick(&mut self, now: Instant, window: &mut Window, cx: &mut Context<Self>) {
        if self.state == State::Starting {
            let Some(session) = &mut self.session else {
                return;
            };
            if !session.is_ready() {
                return;
            }
            if session.failed() && session.used_hardware {
                log::warn!("Hardware video decoding failed, using software");
                self.source.disable_hardware();
                self.discard_sessions();
                self.resume(cx);
                return;
            }
            self.state = State::Playing {
                since: now,
                at: self.time,
            };
            if let Some(output) = &self.output {
                output.play(session.track.as_ref());
            }
        }
        let State::Playing { since, at } = self.state else {
            return;
        };
        self.time = at + now.saturating_duration_since(since).as_secs_f64();
        self.attach_sound();
        if let Some(image) = self
            .session
            .as_mut()
            .and_then(|session| session.take_due(self.time))
        {
            self.show(image, window);
        }
        if self.time >= self.trim.end {
            let start = self.trim.start;
            self.time = start;
            self.session = self.preroll.take().filter(|session| session.start == start);
            if let Some(output) = &self.output {
                output.pause();
            }
            self.resume(cx);
            // With a ready preroll the loop continues within this very frame.
            if self.session.as_mut().is_some_and(Session::is_ready) {
                self.tick(now, window, cx);
            }
        } else if self.preroll.is_none() && self.trim.end - self.time < PREROLL {
            self.preroll = self.begin(self.trim.start);
        }
    }
}

/// Small frames for the time under the pointer.
pub struct Preview {
    source: Source,
    pub size: Dimensions,
    image: Option<Arc<RenderImage>>,
    stills: Stills,
    last_frame: f64,
}

impl Preview {
    pub fn new(
        source: Source,
        info: &kap_core::VideoInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release_in(window, |preview, window, _| {
            if let Some(image) = preview.image.take() {
                let _ = window.drop_image(image);
            }
        })
        .detach();
        Self {
            source,
            size: Dimensions {
                width: info.width,
                height: info.height,
            }
            .fit(264, 176),
            image: None,
            stills: Stills::default(),
            last_frame: (info.duration - 1. / info.fps.max(1.)).max(0.),
        }
    }

    pub fn image(&self) -> Option<Arc<RenderImage>> {
        self.image.clone()
    }

    pub fn request(&mut self, time: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.stills.pending = Some(time.min(self.last_frame));
        if self.stills.running.is_none() {
            self.next(window, cx);
        }
    }

    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(time) = self.stills.pending.take() else {
            self.stills.running = None;
            return;
        };
        let (source, size) = (self.source.clone(), self.size);
        self.stills.running = Some(crate::ui::window::background(
            window,
            cx,
            move || source.still(time, size),
            |preview, result, window, cx| {
                if let Ok(image) = result
                    && let Some(old) = preview.image.replace(image)
                {
                    let _ = window.drop_image(old);
                }
                preview.next(window, cx);
                cx.notify();
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Dimensions = Dimensions {
        width: 2,
        height: 1,
    };

    #[test]
    fn frames_get_times_and_partial_ones_are_dropped() {
        let (sender, frames) = sync_channel(8);
        let has_frame = AtomicBool::new(false);
        read_frames(
            [7u8; 8 * 3 + 5].as_slice(),
            2.,
            10.,
            SIZE,
            &sender,
            &has_frame,
        );
        drop(sender);
        let times: Vec<f64> = frames.iter().map(|frame| frame.time).collect();
        assert_eq!(times, [2., 2.1, 2.2]);
        assert!(has_frame.into_inner());
    }

    #[test]
    fn reader_stops_when_nobody_listens() {
        let (sender, frames) = sync_channel(1);
        drop(frames);
        // Endless input: returns only because the channel is closed.
        read_frames(
            std::io::repeat(0),
            0.,
            30.,
            SIZE,
            &sender,
            &AtomicBool::default(),
        );
    }
}
