//! Decoding video frames with ffmpeg into images GPUI can draw. Blocking; never call on the UI
//! thread.

use crate::editor::dimensions::Dimensions;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use kap_core::{
    Error, Result,
    ffmpeg::{command, ffmpeg_path},
    hw::Backend,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// BGRA pixels as an image. `None` if the buffer doesn't match the size.
pub fn render_image(size: Dimensions, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    // GPUI stores BGRA in this type too, so the channels are deliberately not swapped.
    let buffer = RgbaImage::from_raw(size.width, size.height, bgra)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

/// A video to decode, plus whether this machine's hardware decoder may be used. Clones share the
/// software fallback, so a decoder that failed once isn't tried for every frame.
#[derive(Clone, Debug)]
pub struct Source {
    pub file: PathBuf,
    hardware: Option<Backend>,
    hardware_failed: Arc<AtomicBool>,
}

impl Source {
    /// Runs hardware detection, so call it in the background.
    pub fn new(file: PathBuf, allow_hardware: bool) -> Self {
        Self {
            file,
            hardware: allow_hardware
                .then(|| kap_core::hw::detect().decode)
                .flatten(),
            hardware_failed: Default::default(),
        }
    }

    pub fn uses_hardware(&self) -> bool {
        self.hardware.is_some() && !self.hardware_failed.load(Ordering::Relaxed)
    }

    pub fn disable_hardware(&self) {
        self.hardware_failed.store(true, Ordering::Relaxed);
    }

    fn hardware_args(&self) -> &'static [&'static str] {
        match self.hardware {
            Some(_) if !self.uses_hardware() => &[],
            Some(Backend::VideoToolbox) => &["-hwaccel", "videotoolbox"],
            Some(Backend::Nvenc) => &["-hwaccel", "cuda"],
            Some(Backend::Vaapi) => &["-hwaccel", "vaapi"],
            Some(Backend::QuickSync | Backend::Amf) if cfg!(windows) => &["-hwaccel", "d3d11va"],
            Some(Backend::QuickSync | Backend::Amf) => &["-hwaccel", "vaapi"],
            None => &[],
        }
    }

    /// `-ss` goes before `-i`: ffmpeg jumps to the keyframe before `start` and decodes up to the
    /// exact time.
    fn input(&self, start: f64) -> Result<Command> {
        let mut command = command(ffmpeg_path()?);
        command
            .args(["-hide_banner", "-nostdin", "-loglevel", "error"])
            .args(self.hardware_args())
            .args(["-ss", &format!("{:.6}", start.max(0.))])
            .arg("-i")
            .arg(&self.file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(command)
    }

    /// Raw BGRA frames at a constant `fps`, the first one showing `start`.
    pub fn video(&self, start: f64, length: f64, fps: f64, size: Dimensions) -> Result<Child> {
        let mut command = self.input(start)?;
        command
            .args(["-t", &format!("{length:.6}")])
            .args(["-map", "0:v:0", "-an", "-sn", "-dn"])
            .args([
                "-vf",
                &format!(
                    "fps={fps:.4}:start_time=0,scale={}:{}:flags=bilinear",
                    size.width, size.height
                ),
            ])
            .args(["-pix_fmt", "bgra", "-f", "rawvideo", "pipe:1"]);
        Ok(command.spawn()?)
    }

    /// Interleaved 32-bit float samples.
    pub fn audio(&self, start: f64, length: f64, channels: u16, rate: u32) -> Result<Child> {
        let mut command = command(ffmpeg_path()?);
        command
            .args(["-hide_banner", "-nostdin", "-loglevel", "error"])
            .args(["-ss", &format!("{:.6}", start.max(0.))])
            .arg("-i")
            .arg(&self.file)
            .args(["-t", &format!("{length:.6}")])
            .args(["-map", "0:a:0", "-vn", "-sn", "-dn"])
            .args(["-ac", &channels.to_string(), "-ar", &rate.to_string()])
            .args(["-f", "f32le", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        Ok(command.spawn()?)
    }

    fn still_once(&self, start: f64, size: Dimensions, last: bool) -> Result<Option<Vec<u8>>> {
        let mut command = self.input(start)?;
        command.args(["-map", "0:v:0", "-an", "-sn", "-dn"]);
        if !last {
            command.args(["-frames:v", "1"]);
        }
        command
            .args([
                "-vf",
                &format!("scale={}:{}:flags=bilinear", size.width, size.height),
                "-fps_mode",
                "passthrough",
            ])
            .args(["-pix_fmt", "bgra", "-f", "rawvideo", "pipe:1"]);
        let mut child = command.spawn()?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::other("ffmpeg has no output"))?;
        let mut found = None;
        let mut buffer = vec![0; size.width as usize * size.height as usize * 4];
        while stdout.read_exact(&mut buffer).is_ok() {
            if last {
                // Keep reading: only the final frame is wanted.
                found.get_or_insert_with(Vec::new).clone_from(&buffer);
            } else {
                found = Some(std::mem::take(&mut buffer));
                break;
            }
        }
        drop(stdout);
        let _ = child.kill();
        let _ = child.wait();
        Ok(found)
    }

    /// The frame shown at `time`.
    pub fn still(&self, time: f64, size: Dimensions) -> Result<Arc<RenderImage>> {
        let had_hardware = self.uses_hardware();
        let mut pixels = self.still_once(time, size, false)?;
        if pixels.is_none() && had_hardware {
            pixels = self.still_once_software(time, size)?;
        }
        // Screen recordings may hold one frame for long, so nothing starts after `time`. The frame
        // on screen is then the last one before it.
        for back in [2., 30., f64::INFINITY] {
            if pixels.is_some() {
                break;
            }
            pixels = self.still_once((time - back).max(0.), size, true)?;
        }
        pixels
            .and_then(|pixels| render_image(size, pixels))
            .ok_or_else(|| Error::other("The video has no readable frame here"))
    }

    fn still_once_software(&self, time: f64, size: Dimensions) -> Result<Option<Vec<u8>>> {
        let software = Self {
            hardware: None,
            ..self.clone()
        };
        let pixels = software.still_once(time, size, false)?;
        if pixels.is_some() {
            log::warn!("Hardware video decoding failed, using software");
            self.disable_hardware();
        }
        Ok(pixels)
    }
}

/// Thumbnail for a list, at most `max` pixels on its longer side.
pub fn thumbnail(file: &Path, max: u32) -> Result<Arc<RenderImage>> {
    let info = kap_core::ffmpeg::probe(file)?;
    let size = Dimensions {
        width: info.width,
        height: info.height,
    }
    .fit(max, max);
    Source::new(file.into(), false).still(0., size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_needs_matching_buffer() {
        let size = Dimensions {
            width: 2,
            height: 2,
        };
        assert!(render_image(size, vec![0; 16]).is_some());
        assert!(render_image(size, vec![0; 15]).is_none());
    }
}
