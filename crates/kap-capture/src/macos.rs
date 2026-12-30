//! ScreenCaptureKit for the picture, AVCaptureSession for the microphone, AVAssetWriter for the
//! file. Every timestamp is host time in nanoseconds until [`Timeline`] turns it into file time.

mod clicks;

use crate::*;
use block2::RcBlock;
use clicks::{Clicks, Point};
use dispatch2::{DispatchQueue, DispatchRetained};
use kap_core::Error;
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, Bool, NSObject, ProtocolObject},
};
use objc2_app_kit::NSScreen;
use objc2_av_foundation::*;
use objc2_avf_audio::*;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::*;
use objc2_core_media::*;
use objc2_core_video::{
    CVPixelBuffer, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_foundation::*;
use objc2_screen_capture_kit::*;
use std::{
    collections::HashMap,
    ptr::NonNull,
    sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, mpsc},
    thread::JoinHandle,
    time::Duration,
};

const SECOND: i64 = 1_000_000_000;
const MILLISECOND: i64 = 1_000_000;
/// How often a crash-proof fragment is written, so a crash loses at most this much.
const FRAGMENT_SECONDS: i64 = 5;
/// ScreenCaptureKit sends nothing while the screen is static. Repeating the last frame keeps
/// fragments coming and stops the writer from holding audio back to interleave it.
const REPEAT_AFTER: i64 = SECOND;
const HEARTBEAT: Duration = Duration::from_millis(250);
/// How often the mouse is checked for clicks.
const CLICK_INTERVAL: Duration = Duration::from_millis(10);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_WINDOW_SIZE: f64 = 50.0;
const TRANSPORT_BUILT_IN: i32 = i32::from_be_bytes(*b"bltn");

// ---- Discovery ----

pub fn capabilities() -> Capabilities {
    Capabilities {
        region_selection: true,
        window_list: true,
        highlight_clicks: true,
        record_keys: true,
        pause: true,
    }
}

pub fn permission() -> Permission {
    granted(CGPreflightScreenCaptureAccess())
}

pub fn request_permission() -> Permission {
    granted(CGRequestScreenCaptureAccess())
}

fn granted(access: bool) -> Permission {
    if access {
        Permission::Granted
    } else {
        Permission::Denied
    }
}

pub fn open_permission_settings() -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::other("could not open System Settings"))
    }
}

pub fn displays() -> Result<Vec<Display>> {
    let mut ids = [0; 32];
    let mut count = 0;
    let error = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if error != CGError::Success {
        return Err(Error::other(format!(
            "could not list displays ({})",
            error.0
        )));
    }
    let main = CGMainDisplayID();
    let names = display_names();
    Ok(ids[..count as usize]
        .iter()
        .enumerate()
        .map(|(index, &id)| Display {
            id: id.into(),
            name: names.get(&id).cloned().unwrap_or_else(|| {
                if CGDisplayIsBuiltin(id) {
                    "Built-in Display".into()
                } else {
                    format!("Display {}", index + 1)
                }
            }),
            bounds: from_cg_rect(CGDisplayBounds(id)),
            scale: display_scale(id),
            is_primary: id == main,
        })
        .collect())
}

/// AppKit may only be asked on the main thread, so other threads get what it last said there.
fn display_names() -> HashMap<u32, String> {
    static NAMES: LazyLock<Mutex<HashMap<u32, String>>> = LazyLock::new(Mutex::default);
    let mut names = NAMES.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(mtm) = MainThreadMarker::new() {
        *names = NSScreen::screens(mtm)
            .iter()
            .filter_map(|screen| {
                let id = screen
                    .deviceDescription()
                    .objectForKey(ns_string!("NSScreenNumber"))?
                    .downcast::<NSNumber>()
                    .ok()?
                    .as_u32();
                Some((id, screen.localizedName().to_string()))
            })
            .collect();
    }
    names.clone()
}

fn display_scale(id: u32) -> f64 {
    let mode = CGDisplayCopyDisplayMode(id);
    let points = CGDisplayMode::width(mode.as_deref());
    let pixels = CGDisplayMode::pixel_width(mode.as_deref());
    if points == 0 || pixels == 0 {
        1.0
    } else {
        pixels as f64 / points as f64
    }
}

fn from_cg_rect(rect: CGRect) -> Rect {
    Rect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    }
}

pub fn windows() -> Result<Vec<WindowInfo>> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID)
        .ok_or_else(|| Error::other("could not list windows"))?;
    // SAFETY: CFArray and CFDictionary are toll-free bridged, and the function is documented to
    // return dictionaries with string keys.
    let list = unsafe { &*(&raw const *list).cast::<NSArray<NSDictionary<NSString, AnyObject>>>() };
    let own_pid = f64::from(std::process::id());
    let windows = list
        .iter()
        .filter_map(|window| {
            let pid = dict_number(&window, "kCGWindowOwnerPID")?;
            if dict_number(&window, "kCGWindowLayer")? != 0.0
                || dict_number(&window, "kCGWindowAlpha")? == 0.0
                || pid == own_pid
            {
                return None;
            }
            let bounds = window
                .objectForKey(ns_string!("kCGWindowBounds"))?
                .downcast::<NSDictionary>()
                .ok()?;
            // SAFETY: The bounds dictionary has string keys.
            let bounds = unsafe { bounds.cast_unchecked::<NSString, AnyObject>() };
            let bounds = Rect {
                x: dict_number(bounds, "X")?,
                y: dict_number(bounds, "Y")?,
                width: dict_number(bounds, "Width")?,
                height: dict_number(bounds, "Height")?,
            };
            let info = WindowInfo {
                id: dict_number(&window, "kCGWindowNumber").unwrap_or_default() as u64,
                app_name: dict_string(&window, "kCGWindowOwnerName"),
                title: dict_string(&window, "kCGWindowName"),
                bounds,
            };
            Some((pid as i64, info))
        })
        .collect();
    let mut windows = join_strips(windows);
    windows.retain(|WindowInfo { bounds, .. }| {
        bounds.width >= MIN_WINDOW_SIZE && bounds.height >= MIN_WINDOW_SIZE
    });
    Ok(windows)
}

/// Chromium's tabs and toolbar are windows of their own in full screen, above the one with the page
/// and exactly as wide. They become one window, in the place of the frontmost of them.
fn join_strips(windows: Vec<(i64, WindowInfo)>) -> Vec<WindowInfo> {
    let mut windows: Vec<_> = windows.into_iter().map(Some).collect();
    for index in 0..windows.len() {
        let Some((pid, page)) = windows[index].clone() else {
            continue;
        };
        let bounds = page.bounds;
        let strips: Vec<usize> = (0..windows.len())
            .filter(|&other| {
                windows[other].as_ref().is_some_and(|(owner, strip)| {
                    *owner == pid
                        && (strip.bounds.x - bounds.x).abs() < 1.0
                        && (strip.bounds.width - bounds.width).abs() < 1.0
                        && strip.bounds.height < bounds.height / 3.0
                        && strip.bounds.y < bounds.y
                })
            })
            .collect();
        // Upwards from the page, as long as there is no gap.
        let mut top = bounds.y;
        while let Some(higher) = strips
            .iter()
            .filter_map(|&strip| Some(windows[strip].as_ref()?.1.bounds))
            .find(|strip| strip.y < top && strip.y + strip.height > top - 1.0)
        {
            top = higher.y;
        }
        if top == bounds.y {
            continue;
        }
        let mut joined = page;
        joined.bounds.y = top;
        joined.bounds.height += bounds.y - top;
        let mut place = index;
        windows[index] = None;
        for strip in strips {
            if let Some((_, info)) = windows[strip].take_if(|(_, info)| info.bounds.y >= top) {
                place = place.min(strip);
                if joined.title.is_empty() {
                    joined.title = info.title;
                }
            }
        }
        windows[place] = Some((pid, joined));
    }
    windows
        .into_iter()
        .flatten()
        .map(|(_, window)| window)
        .collect()
}

fn dict_number(dict: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<f64> {
    let value = dict.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast_ref::<NSNumber>()?.as_f64())
}

fn dict_string(dict: &NSDictionary<NSString, AnyObject>, key: &str) -> String {
    dict.objectForKey(&NSString::from_str(key))
        .and_then(|value| Some(value.downcast_ref::<NSString>()?.to_string()))
        .unwrap_or_default()
}

/// Built-in microphones first, then by name.
pub fn audio_inputs() -> Result<Vec<AudioInput>> {
    let audio = audio_media_type();
    #[allow(deprecated)] // The replacement needs macOS 14 to name every microphone type.
    let devices = unsafe { AVCaptureDevice::devicesWithMediaType(audio) };
    let default =
        unsafe { AVCaptureDevice::defaultDeviceWithMediaType(audio).map(|d| d.uniqueID()) };
    let mut inputs: Vec<_> = devices
        .iter()
        .map(|device| unsafe {
            let id = device.uniqueID();
            (
                device.transportType() != TRANSPORT_BUILT_IN,
                AudioInput {
                    is_default: default.as_ref() == Some(&id),
                    id: id.to_string(),
                    name: device.localizedName().to_string(),
                },
            )
        })
        .collect();
    inputs.sort_by(|(a_external, a), (b_external, b)| {
        (a_external, a.name.to_lowercase()).cmp(&(b_external, b.name.to_lowercase()))
    });
    Ok(inputs.into_iter().map(|(_, input)| input).collect())
}

fn audio_media_type() -> &'static AVMediaType {
    symbol(unsafe { AVMediaTypeAudio })
}

/// AVFoundation's constants are weakly linked, but all the ones used here predate macOS 13.
fn symbol<T: ?Sized>(value: Option<&'static T>) -> &'static T {
    value.expect("AVFoundation constant is missing")
}

// ---- Geometry and timing ----

/// The recorded area in whole pixels with even sides, as H.264 requires, inside the display.
#[derive(Debug, PartialEq)]
struct PixelRect {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

fn pixel_rect(display: &Rect, scale: f64, crop: Option<Rect>) -> Result<PixelRect> {
    let axis = |start: f64, length: f64, display: f64| {
        let limit = (display * scale).round().max(0.0);
        let from = (start * scale).round().clamp(0.0, limit);
        let to = ((start + length) * scale).round().clamp(0.0, limit);
        (from as usize, (to - from).max(0.0) as usize & !1)
    };
    let crop = crop.unwrap_or(Rect {
        x: 0.0,
        y: 0.0,
        ..*display
    });
    let (x, width) = axis(crop.x, crop.width, display.width);
    let (y, height) = axis(crop.y, crop.height, display.height);
    if width == 0 || height == 0 {
        return Err(Error::other("the selected area is outside the display"));
    }
    Ok(PixelRect {
        x,
        y,
        width,
        height,
    })
}

/// Generous for screen content, which rarely uses it, so text survives the later export.
fn bit_rate(width: usize, height: usize, fps: u32) -> i64 {
    ((width * height) as i64 * i64::from(fps) / 4).clamp(10_000_000, 200_000_000)
}

/// Apple's hardware encoders refuse H.264 above 4096x2304, and in software 5120x2880 reaches only
/// about 30 fps. Every Apple Silicon Mac encodes H.265 of that size in hardware; Intel Macs may not.
fn needs_hevc(width: usize, height: usize) -> bool {
    cfg!(target_arch = "aarch64") && (width > 4096 || height > 2304)
}

/// Maps host time to file time, leaving pauses out.
#[derive(Debug, Default)]
struct Timeline {
    start: i64,
    /// The last pause has no end while the recording is paused.
    pauses: Vec<(i64, Option<i64>)>,
}

impl Timeline {
    /// `None` before the recording and inside a pause.
    fn map(&self, time: i64) -> Option<i64> {
        let mut skipped = 0;
        for &(from, to) in &self.pauses {
            if time <= from {
                break;
            }
            let to = to.filter(|&to| time >= to)?;
            skipped += to - from;
        }
        (time >= self.start).then_some(time - self.start - skipped)
    }

    fn paused_at(&self) -> Option<i64> {
        self.pauses
            .last()
            .and_then(|&(from, to)| to.is_none().then_some(from))
    }

    fn pause(&mut self, now: i64) {
        if self.paused_at().is_none() {
            self.pauses.push((now, None));
        }
    }

    fn resume(&mut self, now: i64) {
        if let Some((from, to @ None)) = self.pauses.last_mut() {
            *to = Some(now.max(*from));
        }
    }
}

fn nanoseconds(time: CMTime) -> i64 {
    let (value, timescale) = (time.value, time.timescale);
    if timescale <= 0 {
        return 0;
    }
    (i128::from(value) * i128::from(SECOND) / i128::from(timescale)) as i64
}

fn cm_time(nanoseconds: i64) -> CMTime {
    unsafe { CMTime::new(nanoseconds, SECOND as i32) }
}

fn now() -> i64 {
    unsafe { nanoseconds(CMClock::host_time_clock().time()) }
}

// ---- Writer ----

struct Writer {
    writer: Retained<AVAssetWriter>,
    video: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    audio: Option<Retained<AVAssetWriterInput>>,
    /// The microphone session's clock, known once it runs.
    audio_clock: Option<Retained<CMClock>>,
    frame_duration: i64,
    /// Set by the first frame.
    timeline: Option<Timeline>,
    last_frame: Option<CFRetained<CVPixelBuffer>>,
    /// File time of the last written frame.
    last_time: i64,
    /// `last_frame` has not been written because the encoder was busy.
    pending: bool,
    clicks: Option<Clicks>,
    /// The circle around a click that belongs to `last_frame`.
    circle: Option<Point>,
    /// Host time at which the recording ended on its own.
    ended_at: Option<i64>,
    failure: Option<Error>,
}

impl Writer {
    fn new(
        options: &CaptureOptions,
        width: usize,
        height: usize,
        audio_channels: Option<u32>,
    ) -> Result<Self> {
        let path = options
            .output
            .to_str()
            .ok_or_else(|| Error::other("the output path is not valid UTF-8"))?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        unsafe {
            let writer = AVAssetWriter::initWithURL_fileType_error(
                AVAssetWriter::alloc(),
                &url,
                symbol(AVFileTypeMPEG4),
            )
            .map_err(|error| ns_error("could not create the recording", &error))?;
            writer.setMovieFragmentInterval(cm_time(FRAGMENT_SECONDS * SECOND));

            let video = AVAssetWriterInput::initWithMediaType_outputSettings(
                AVAssetWriterInput::alloc(),
                symbol(AVMediaTypeVideo),
                Some(&video_settings(width, height, options.fps)),
            );
            video.setExpectsMediaDataInRealTime(true);
            let adaptor = AVAssetWriterInputPixelBufferAdaptor::initWithAssetWriterInput_sourcePixelBufferAttributes(
                AVAssetWriterInputPixelBufferAdaptor::alloc(),
                &video,
                None,
            );
            add_input(&writer, &video)?;

            let audio = audio_channels
                .map(|channels| {
                    let input = AVAssetWriterInput::initWithMediaType_outputSettings(
                        AVAssetWriterInput::alloc(),
                        audio_media_type(),
                        Some(&aac_settings(channels)),
                    );
                    input.setExpectsMediaDataInRealTime(true);
                    add_input(&writer, &input).map(|()| input)
                })
                .transpose()?;

            if !writer.startWriting() {
                return Err(writer_error(&writer));
            }
            writer.startSessionAtSourceTime(cm_time(0));
            Ok(Self {
                writer,
                video,
                adaptor,
                audio,
                audio_clock: None,
                frame_duration: SECOND / i64::from(options.fps),
                timeline: None,
                last_frame: None,
                last_time: -1,
                pending: false,
                clicks: None,
                circle: None,
                ended_at: None,
                failure: None,
            })
        }
    }

    fn fail(&mut self, error: Error) {
        if self.ended_at.is_none() {
            self.ended_at = Some(now());
            self.failure = Some(error);
        }
    }

    fn push_frame(&mut self, frame: CFRetained<CVPixelBuffer>, time: i64) {
        // Kept even while paused: a screen that then stays static sends nothing on resume.
        self.last_frame = Some(frame);
        if self.ended_at.is_some() {
            return;
        }
        let timeline = self.timeline.get_or_insert_with(|| Timeline {
            start: time,
            pauses: Vec::new(),
        });
        self.circle = self.clicks.as_ref().and_then(|clicks| clicks.at(time));
        if let Some(time) = timeline.map(time) {
            self.write_last_frame(time);
        }
    }

    fn follow_clicks(&mut self, now: i64) {
        if let Some(clicks) = &mut self.clicks {
            clicks.sample(now);
            self.follow(now);
        }
    }

    /// A click on a static screen brings no new frame, so the last one is written again.
    fn follow(&mut self, now: i64) {
        let circle = self.clicks.as_ref().and_then(|clicks| clicks.at(now));
        if circle == self.circle || self.ended_at.is_some() {
            return;
        }
        // Otherwise the screen is moving, and the next frame shows it.
        if let Some(time) = self.timeline.as_ref().and_then(|line| line.map(now))
            && time - self.last_time >= 2 * self.frame_duration
        {
            self.circle = circle;
            self.write_last_frame(time);
        }
    }

    fn write_last_frame(&mut self, time: i64) {
        let Some(frame) = &self.last_frame else {
            return;
        };
        if !unsafe { self.video.isReadyForMoreMediaData() } {
            self.pending = true;
            return;
        }
        // A repeated frame may have been stamped later than a new one still on its way.
        let time = if self.last_time < 0 {
            time
        } else {
            time.max(self.last_time + MILLISECOND)
        };
        let highlighted = match (&mut self.clicks, self.circle) {
            (Some(clicks), Some(center)) => clicks.draw(frame, center),
            _ => None,
        };
        let frame = highlighted.as_ref().unwrap_or(frame);
        let written = unsafe {
            self.adaptor
                .appendPixelBuffer_withPresentationTime(frame, cm_time(time))
        };
        if written {
            self.last_time = time;
            self.pending = false;
        } else {
            self.fail(writer_error(&self.writer));
        }
    }

    fn push_audio(&mut self, sample: &CMSampleBuffer) {
        let (Some(input), Some(clock), Some(timeline), None) = (
            &self.audio,
            &self.audio_clock,
            &self.timeline,
            self.ended_at,
        ) else {
            return;
        };
        unsafe {
            let host = CMSyncConvertTime(
                sample.presentation_time_stamp(),
                clock,
                &CMClock::host_time_clock(),
            );
            let from = nanoseconds(host);
            let duration = nanoseconds(sample.duration());
            let (Some(time), Some(end)) = (timeline.map(from), timeline.map(from + duration))
            else {
                return;
            };
            // Drops a buffer spanning a whole pause, and any the busy encoder can't take.
            if end - time != duration || !input.isReadyForMoreMediaData() {
                return;
            }
            let mut timing = std::mem::zeroed::<CMSampleTimingInfo>();
            let mut copy = std::ptr::null_mut();
            if sample.sample_timing_info(0, NonNull::from(&mut timing)) != 0 {
                return;
            }
            timing.presentationTimeStamp = cm_time(time);
            timing.decodeTimeStamp = kCMTimeInvalid;
            let status = CMSampleBuffer::create_copy_with_new_timing(
                None,
                sample,
                1,
                &timing,
                NonNull::from(&mut copy),
            );
            let Some(copy) = NonNull::new(copy).filter(|_| status == 0) else {
                return;
            };
            if !input.appendSampleBuffer(&CFRetained::from_raw(copy)) {
                self.fail(writer_error(&self.writer));
            }
        }
    }

    fn heartbeat(&mut self, now: i64) {
        if self.ended_at.is_some() {
            return;
        }
        if unsafe { self.writer.status() } == AVAssetWriterStatus::Failed {
            self.fail(writer_error(&self.writer));
        } else if let Some(time) = self.timeline.as_ref().and_then(|line| line.map(now))
            && (self.pending || time - self.last_time >= REPEAT_AFTER)
        {
            self.write_last_frame(time);
        }
    }

    fn resume(&mut self, now: i64) {
        let Some(timeline) = &mut self.timeline else {
            return;
        };
        timeline.resume(now);
        self.circle = self.clicks.as_ref().and_then(|clicks| clicks.at(now));
        if let (Some(time), None) = (timeline.map(now), self.ended_at) {
            self.write_last_frame(time);
        }
    }

    /// Call after capture has stopped. `now` is when the user asked to stop.
    fn finish(&mut self, now: i64) -> Result<()> {
        let end = self.timeline.as_ref().and_then(|timeline| {
            let end = self.ended_at.unwrap_or(now);
            timeline.map(timeline.paused_at().map_or(end, |paused| paused.min(end)))
        });
        unsafe {
            if self.writer.status() != AVAssetWriterStatus::Writing {
                return Err(writer_error(&self.writer));
            }
            let Some(end) = end else {
                self.writer.cancelWriting();
                return Err(Error::other("no frame was recorded"));
            };
            let last = end - self.frame_duration;
            // Otherwise the last frame already sits where it should, give or take jitter.
            if self.pending || last > self.last_time + self.frame_duration / 2 {
                for _ in 0..100 {
                    if self.video.isReadyForMoreMediaData() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                self.write_last_frame(last);
            }
            self.video.markAsFinished();
            if let Some(audio) = &self.audio {
                audio.markAsFinished();
            }
            self.writer
                .endSessionAtSourceTime(cm_time(end.max(self.last_time + MILLISECOND)));
            let (done, finished) = mpsc::channel();
            self.writer
                .finishWritingWithCompletionHandler(&RcBlock::new(move || {
                    let _ = done.send(());
                }));
            // No timeout: giving up on a slow disk would throw the recording away.
            let _ = finished.recv();
            if self.writer.status() == AVAssetWriterStatus::Completed {
                Ok(())
            } else {
                Err(writer_error(&self.writer))
            }
        }
    }
}

fn add_input(writer: &AVAssetWriter, input: &AVAssetWriterInput) -> Result<()> {
    unsafe {
        if !writer.canAddInput(input) {
            return Err(Error::other("the encoder rejected the recording settings"));
        }
        writer.addInput(input);
    }
    Ok(())
}

type Settings = Retained<NSDictionary<NSString, AnyObject>>;

fn dictionary<const N: usize>(entries: [(&NSString, Retained<AnyObject>); N]) -> Settings {
    let keys = entries.each_ref().map(|(key, _)| *key);
    let values = entries.each_ref().map(|(_, value)| &**value);
    NSDictionary::from_slices(&keys, &values)
}

fn int(value: i64) -> Retained<AnyObject> {
    NSNumber::new_i64(value).into()
}

fn boolean(value: bool) -> Retained<AnyObject> {
    NSNumber::new_bool(value).into()
}

fn string(value: &NSString) -> Retained<AnyObject> {
    value.copy().into()
}

fn video_settings(width: usize, height: usize, fps: u32) -> Settings {
    unsafe {
        let (codec, profile) = if needs_hevc(width, height) {
            // The value of `kVTProfileLevel_HEVC_Main_AutoLevel`.
            (
                symbol(AVVideoCodecTypeHEVC),
                ns_string!("HEVC_Main_AutoLevel"),
            )
        } else {
            (
                symbol(AVVideoCodecTypeH264),
                symbol(AVVideoProfileLevelH264HighAutoLevel),
            )
        };
        let compression = dictionary([
            (
                symbol(AVVideoAverageBitRateKey),
                int(bit_rate(width, height, fps)),
            ),
            (symbol(AVVideoProfileLevelKey), string(profile)),
            (
                symbol(AVVideoExpectedSourceFrameRateKey),
                int(i64::from(fps)),
            ),
            // Short enough to keep scrubbing in the editor quick.
            (symbol(AVVideoMaxKeyFrameIntervalDurationKey), int(2)),
            (symbol(AVVideoAllowFrameReorderingKey), boolean(false)),
        ]);
        let color = dictionary([
            (
                symbol(AVVideoColorPrimariesKey),
                string(symbol(AVVideoColorPrimaries_ITU_R_709_2)),
            ),
            (
                symbol(AVVideoTransferFunctionKey),
                string(symbol(AVVideoTransferFunction_ITU_R_709_2)),
            ),
            (
                symbol(AVVideoYCbCrMatrixKey),
                string(symbol(AVVideoYCbCrMatrix_ITU_R_709_2)),
            ),
        ]);
        dictionary([
            (symbol(AVVideoCodecKey), string(codec)),
            (symbol(AVVideoWidthKey), int(width as i64)),
            (symbol(AVVideoHeightKey), int(height as i64)),
            (symbol(AVVideoCompressionPropertiesKey), compression.into()),
            (symbol(AVVideoColorPropertiesKey), color.into()),
            // Allowed rather than required, so that recording still works without it.
            (
                symbol(AVVideoEncoderSpecificationKey),
                dictionary([(
                    ns_string!("EnableHardwareAcceleratedVideoEncoder"),
                    boolean(true),
                )])
                .into(),
            ),
        ])
    }
}

fn aac_settings(channels: u32) -> Settings {
    unsafe {
        dictionary([
            (
                symbol(AVFormatIDKey),
                int(i64::from(u32::from_be_bytes(*b"aac "))),
            ),
            (symbol(AVSampleRateKey), int(48_000)),
            (symbol(AVNumberOfChannelsKey), int(i64::from(channels))),
            (
                symbol(AVEncoderBitRateKey),
                int(if channels == 1 { 128_000 } else { 256_000 }),
            ),
        ])
    }
}

fn pcm_settings(channels: u32) -> Settings {
    unsafe {
        dictionary([
            (
                symbol(AVFormatIDKey),
                int(i64::from(u32::from_be_bytes(*b"lpcm"))),
            ),
            (symbol(AVSampleRateKey), int(48_000)),
            (symbol(AVNumberOfChannelsKey), int(i64::from(channels))),
            (symbol(AVLinearPCMBitDepthKey), int(16)),
            (symbol(AVLinearPCMIsFloatKey), boolean(false)),
            (symbol(AVLinearPCMIsBigEndianKey), boolean(false)),
            (symbol(AVLinearPCMIsNonInterleaved), boolean(false)),
        ])
    }
}

fn ns_error(context: &str, error: &NSError) -> Error {
    if unsafe { error.domain().isEqualToString(SCStreamErrorDomain) }
        && error.code() == SCStreamErrorCode::UserDeclined.0
    {
        return Error::PermissionDenied;
    }
    let reason = error.localizedFailureReason();
    Error::other(format!(
        "{context}: {}{} ({} {})",
        error.localizedDescription(),
        reason.map(|r| format!(" {r}")).unwrap_or_default(),
        error.domain(),
        error.code()
    ))
}

fn writer_error(writer: &AVAssetWriter) -> Error {
    match unsafe { writer.error() } {
        Some(error) => ns_error("could not write the recording", &error),
        None => Error::other("could not write the recording"),
    }
}

// ---- Capture ----

struct Shared {
    writer: Mutex<Writer>,
    /// Wakes `start` on the first frame or a failure, and the heartbeat on stop.
    changed: Condvar,
}

// SAFETY: AVAssetWriter and its inputs may be used from any thread but not concurrently, which
// the mutex guarantees. CoreMedia and CoreVideo objects are thread-safe.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Writer> {
        self.writer
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and Tap does not implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Shared>]
    #[name = "KapCaptureTap"]
    struct Tap;

    unsafe impl NSObjectProtocol for Tap {}

    unsafe impl SCStreamOutput for Tap {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn video_sample(&self, _: &SCStream, sample: &CMSampleBuffer, _: SCStreamOutputType) {
            autoreleasepool(|_| {
                if !is_complete(sample) {
                    return;
                }
                let Some(frame) = (unsafe { sample.image_buffer() }) else {
                    return;
                };
                let time = nanoseconds(unsafe { sample.presentation_time_stamp() });
                self.ivars().lock().push_frame(frame, time);
                self.ivars().changed.notify_all();
            });
        }
    }

    unsafe impl SCStreamDelegate for Tap {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _: &SCStream, error: &NSError) {
            self.ivars()
                .lock()
                .fail(ns_error("screen recording stopped", error));
            self.ivars().changed.notify_all();
        }
    }

    unsafe impl AVCaptureAudioDataOutputSampleBufferDelegate for Tap {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn audio_sample(&self, _: &AVCaptureOutput, sample: &CMSampleBuffer, _: &AVCaptureConnection) {
            autoreleasepool(|_| self.ivars().lock().push_audio(sample));
        }
    }
);

impl Tap {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        unsafe { msg_send![super(this), init] }
    }
}

/// Idle, blank and suspended samples carry no new picture.
fn is_complete(sample: &CMSampleBuffer) -> bool {
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return false;
    };
    // SAFETY: Toll-free bridged; CoreMedia documents an array of string-keyed dictionaries.
    let attachments =
        unsafe { &*(&raw const *attachments).cast::<NSArray<NSDictionary<NSString, AnyObject>>>() };
    attachments
        .firstObject()
        .and_then(|info| info.objectForKey(unsafe { SCStreamFrameInfoStatus }))
        .and_then(|status| Some(status.downcast_ref::<NSNumber>()?.as_isize()))
        == Some(SCFrameStatus::Complete.0)
}

struct Microphone {
    device: Retained<AVCaptureDevice>,
    channels: u32,
}

impl Microphone {
    fn open(id: &str) -> Result<Self> {
        ensure_microphone_access()?;
        unsafe {
            let device = AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id))
                .ok_or_else(|| Error::other("the selected microphone is not connected"))?;
            let format = device.activeFormat().formatDescription();
            let description = CMAudioFormatDescriptionGetStreamBasicDescription(&format);
            let channels = description
                .as_ref()
                .map_or(1, |format| format.mChannelsPerFrame)
                .clamp(1, 2);
            Ok(Self { device, channels })
        }
    }

    fn start(&self, tap: &Tap, queue: &DispatchQueue) -> Result<Retained<AVCaptureSession>> {
        unsafe {
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&self.device)
                .map_err(|error| ns_error("could not open the microphone", &error))?;
            let output = AVCaptureAudioDataOutput::new();
            output.setAudioSettings(Some(&pcm_settings(self.channels)));
            output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(tap)), Some(queue));
            let session = AVCaptureSession::new();
            if !session.canAddInput(&input) || !session.canAddOutput(&output) {
                return Err(Error::other("could not use the microphone"));
            }
            session.addInput(&input);
            session.addOutput(&output);
            session.startRunning();
            if !session.isRunning() {
                return Err(Error::other("the microphone did not start"));
            }
            Ok(session)
        }
    }
}

fn ensure_microphone_access() -> Result<()> {
    let audio = audio_media_type();
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
    let allowed = match status {
        AVAuthorizationStatus::Authorized => true,
        AVAuthorizationStatus::NotDetermined => {
            let (reply, answer) = mpsc::channel();
            let handler = RcBlock::new(move |allowed: Bool| {
                let _ = reply.send(allowed.as_bool());
            });
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler)
            };
            // No timeout: the user is reading the prompt.
            answer.recv().unwrap_or(false)
        }
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::other(
            "Kap cannot access the microphone. Allow Kap to use the microphone in System \
             Settings, then try again.",
        ))
    }
}

/// Hands an object from a completion handler to the waiting thread.
struct Transfer<T>(T);
// SAFETY: Only used for immutable ScreenCaptureKit snapshots and errors, moved once.
unsafe impl<T> Send for Transfer<T> {}

fn wait<T>(receiver: &mpsc::Receiver<Transfer<T>>) -> Result<T> {
    receiver
        .recv_timeout(REPLY_TIMEOUT)
        .map(|Transfer(value)| value)
        .map_err(|_| Error::other("macOS did not answer the screen recording request"))
}

type ContentReply = std::result::Result<Retained<SCShareableContent>, Option<Retained<NSError>>>;

/// Listing every window takes a while, so the caller can do other work before it waits.
fn request_shareable_content() -> mpsc::Receiver<Transfer<ContentReply>> {
    let (reply, answer) = mpsc::channel();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = unsafe { Retained::retain(content) }
                .ok_or_else(|| unsafe { Retained::retain(error) });
            let _ = reply.send(Transfer(result));
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, false, &handler,
        );
    }
    answer
}

fn completion_error(context: &str, error: Option<Retained<NSError>>) -> Error {
    error.map_or_else(|| Error::other(context), |error| ns_error(context, &error))
}

/// Runs a ScreenCaptureKit call that reports through an optional error.
fn complete(
    context: &str,
    call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<()> {
    let (reply, answer) = mpsc::channel();
    call(&RcBlock::new(move |error: *mut NSError| {
        let _ = reply.send(Transfer(unsafe { Retained::retain(error) }));
    }));
    match wait(&answer)? {
        None => Ok(()),
        error => Err(completion_error(context, error)),
    }
}

/// Leaves out Kap itself, including windows it opens later.
fn content_filter(
    content: &SCShareableContent,
    display_id: u64,
) -> Result<Retained<SCContentFilter>> {
    unsafe {
        let display = content
            .displays()
            .iter()
            .find(|display| u64::from(display.displayID()) == display_id)
            .ok_or_else(|| Error::other("the selected display is not connected"))?;
        let own_pid = std::process::id();
        let own: Vec<_> = content
            .applications()
            .iter()
            .filter(|app| app.processID() as u32 == own_pid)
            .collect();
        Ok(
            SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::from_retained_slice(&own),
                &NSArray::new(),
            ),
        )
    }
}

/// A tenth shorter than a frame. With the exact length, a refresh that comes slightly early is
/// skipped and leaves a gap of two frames.
fn minimum_frame_interval(fps: u32) -> CMTime {
    unsafe { CMTime::new(9, fps.saturating_mul(10).min(i32::MAX as u32) as i32) }
}

fn stream_configuration(
    options: &CaptureOptions,
    area: &PixelRect,
    scale: f64,
) -> Retained<SCStreamConfiguration> {
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(area.width);
        config.setHeight(area.height);
        config.setSourceRect(CGRect::new(
            CGPoint::new(area.x as f64 / scale, area.y as f64 / scale),
            CGSize::new(area.width as f64 / scale, area.height as f64 / scale),
        ));
        config.setMinimumFrameInterval(minimum_frame_interval(options.fps));
        config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        config.setColorMatrix(kCVImageBufferYCbCrMatrix_ITU_R_709_2);
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setQueueDepth(8);
        config.setShowsCursor(options.show_cursor);
        config
    }
}

struct MacRecording {
    shared: Arc<Shared>,
    stream: Retained<SCStream>,
    microphone: Option<Retained<AVCaptureSession>>,
    /// The stream and the microphone only hold these weakly.
    _tap: Retained<Tap>,
    _queue: DispatchRetained<DispatchQueue>,
    heartbeat: Option<(mpsc::Sender<()>, JoinHandle<()>)>,
    output: PathBuf,
}

// SAFETY: SCStream and AVCaptureSession may be controlled from any thread, one at a time, and the
// methods that do so take `&mut self` or `self`.
unsafe impl Send for MacRecording {}

pub fn start(options: CaptureOptions) -> Result<Box<dyn Recording>> {
    if options.fps == 0 {
        return Err(Error::other("the frame rate must be above zero"));
    }
    if permission() == Permission::Denied {
        return Err(Error::PermissionDenied);
    }
    if options.output.exists() {
        return Err(Error::File {
            path: options.output,
            source: std::io::ErrorKind::AlreadyExists.into(),
        });
    }
    let output = options.output.clone();
    autoreleasepool(|_| begin(options)).inspect_err(|_| {
        // `begin` checked nothing was there, so this is only its own unfinished file.
        let _ = std::fs::remove_file(&output);
    })
}

fn begin(options: CaptureOptions) -> Result<Box<dyn Recording>> {
    let display = options.display_id as u32;
    let bounds = from_cg_rect(CGDisplayBounds(display));
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return Err(Error::other("the selected display is not connected"));
    }
    let scale = display_scale(display);
    let area = pixel_rect(&bounds, scale, options.crop)?;
    // Answered while the microphone and the encoder are being opened.
    let content = request_shareable_content();
    let microphone = options
        .audio_input
        .as_deref()
        .map(Microphone::open)
        .transpose()?;

    let mut writer = Writer::new(
        &options,
        area.width,
        area.height,
        microphone.as_ref().map(|microphone| microphone.channels),
    )?;
    writer.clicks = options
        .highlight_clicks
        .then(|| Clicks::new(&bounds, scale, &area));
    let shared = Arc::new(Shared {
        writer: Mutex::new(writer),
        changed: Condvar::new(),
    });
    let content =
        wait(&content)?.map_err(|error| completion_error("could not list the screens", error))?;
    let filter = content_filter(&content, options.display_id)?;
    let tap = Tap::new(shared.clone());
    let queue = DispatchQueue::new("com.dalisoft.kap.capture", None);

    let config = stream_configuration(&options, &area, scale);
    let stream = unsafe {
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            Some(ProtocolObject::from_ref(&*tap)),
        )
    };
    unsafe {
        stream.addStreamOutput_type_sampleHandlerQueue_error(
            ProtocolObject::from_ref(&*tap),
            SCStreamOutputType::Screen,
            Some(&queue),
        )
    }
    .map_err(|error| ns_error("could not record the screen", &error))?;

    // The microphone is slow to open, so it starts first and waits for the first frame.
    let session = microphone
        .map(|microphone| microphone.start(&tap, &queue))
        .transpose()?;
    if let Some(session) = &session {
        shared.lock().audio_clock = unsafe { session.synchronizationClock() };
    }

    let mut recording = MacRecording {
        shared,
        stream,
        microphone: session,
        _tap: tap,
        _queue: queue,
        heartbeat: None,
        output: options.output,
    };
    // From here on dropping `recording` stops the capture.
    recording.start_stream()?;
    recording.start_heartbeat()?;
    Ok(Box::new(recording))
}

impl MacRecording {
    fn start_stream(&self) -> Result<()> {
        complete("could not record the screen", |done| unsafe {
            self.stream.startCaptureWithCompletionHandler(Some(done))
        })?;
        let (mut writer, _) = self
            .shared
            .changed
            .wait_timeout_while(self.shared.lock(), REPLY_TIMEOUT, |writer| {
                writer.last_time < 0 && writer.ended_at.is_none()
            })
            .unwrap_or_else(|error| error.into_inner());
        if let Some(error) = writer.failure.take() {
            return Err(error);
        }
        if writer.last_time < 0 {
            return Err(Error::other("the screen sent no picture"));
        }
        Ok(())
    }

    fn start_heartbeat(&mut self) -> Result<()> {
        let (stop, stopped) = mpsc::channel::<()>();
        let shared = self.shared.clone();
        let interval = if shared.lock().clicks.is_some() {
            CLICK_INTERVAL
        } else {
            HEARTBEAT
        };
        let thread = std::thread::Builder::new()
            .name("kap-capture".into())
            .spawn(move || {
                while stopped.recv_timeout(interval) == Err(mpsc::RecvTimeoutError::Timeout) {
                    autoreleasepool(|_| {
                        let mut writer = shared.lock();
                        let now = now();
                        writer.follow_clicks(now);
                        writer.heartbeat(now);
                    });
                }
            })?;
        self.heartbeat = Some((stop, thread));
        Ok(())
    }

    fn stop_capture(&mut self) {
        if let Some((stop, thread)) = self.heartbeat.take() {
            drop(stop);
            let _ = thread.join();
        }
        if self.shared.lock().ended_at.is_none()
            && let Err(error) = complete("could not stop the capture", |done| unsafe {
                self.stream.stopCaptureWithCompletionHandler(Some(done))
            })
        {
            log::warn!("{error}");
        }
        if let Some(session) = self.microphone.take() {
            unsafe { session.stopRunning() };
        }
    }
}

impl Recording for MacRecording {
    fn pause(&mut self) -> Result<()> {
        if let Some(timeline) = &mut self.shared.lock().timeline {
            timeline.pause(now());
        }
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        self.shared.lock().resume(now());
        Ok(())
    }

    fn is_paused(&self) -> bool {
        let writer = self.shared.lock();
        writer
            .timeline
            .as_ref()
            .is_some_and(|timeline| timeline.paused_at().is_some())
    }

    fn take_failure(&mut self) -> Option<Error> {
        self.shared.lock().failure.take()
    }

    fn stop(mut self: Box<Self>) -> Result<PathBuf> {
        let now = now();
        autoreleasepool(|_| {
            self.stop_capture();
            self.shared.lock().finish(now)
        })?;
        Ok(std::mem::take(&mut self.output))
    }
}

impl Drop for MacRecording {
    /// Saves a recording that was never stopped, such as during a panic.
    fn drop(&mut self) {
        autoreleasepool(|_| {
            self.stop_capture();
            let mut writer = self.shared.lock();
            if unsafe { writer.writer.status() } == AVAssetWriterStatus::Writing
                && let Err(error) = writer.finish(now())
            {
                log::warn!("{error}");
            }
        });
    }
}

#[cfg(test)]
mod tests;
