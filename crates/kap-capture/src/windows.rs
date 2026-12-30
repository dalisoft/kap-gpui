//! Windows 10 and later: discovery through Win32 and COM, recording with ffmpeg. Its ddagrab
//! uses Desktop Duplication; gdigrab is the slower fallback that works everywhere.
//!
//! "Logical" follows GPUI: physical pixels divided by the scale of the monitor they are on.

use crate::{
    AudioInput, Capabilities, CaptureOptions, Display, Permission, Recording, WindowInfo,
    child::{self, CaptureChild, Region, SegmentedRecording, Source, Spec},
};
use kap_core::{Error, Rect, Result};
use std::{
    ffi::OsString,
    io,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::OnceLock,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Dxgi::{
                Common::{DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED},
                CreateDXGIFactory1, IDXGIFactory1,
            },
            Gdi::{
                EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
                MONITORINFOEXW, MonitorFromWindow,
            },
        },
        Media::{
            Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eConsole},
            DirectShow::ICreateDevEnum,
            MediaFoundation::{CLSID_AudioInputDeviceCategory, CLSID_SystemDeviceEnum},
        },
        System::{
            Com::{
                CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance,
                CoInitializeEx, CoTaskMemFree, CoUninitialize, CreateBindCtx, IMoniker,
                StructuredStorage::IPropertyBag,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::{
                CREATE_NO_WINDOW, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
            Variant::VARIANT,
        },
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
                SetThreadDpiAwarenessContext,
            },
            WindowsAndMessaging::{
                EnumWindows, GWL_EXSTYLE, GetClassNameW, GetWindowLongPtrW, GetWindowTextW,
                GetWindowThreadProcessId, IsIconic, IsWindowVisible, MONITORINFOF_PRIMARY,
                USER_DEFAULT_SCREEN_DPI, WS_EX_TOOLWINDOW,
            },
        },
    },
    core::{BOOL, BSTR, PCWSTR, PWSTR, w},
};

pub fn capabilities() -> Capabilities {
    Capabilities {
        region_selection: true,
        window_list: true,
        highlight_clicks: false,
        record_keys: false,
        pause: true,
    }
}

/// Windows has no permission for recording the screen.
pub fn permission() -> Permission {
    Permission::Granted
}

pub fn request_permission() -> Permission {
    Permission::Granted
}

pub fn open_permission_settings() -> Result<()> {
    Ok(())
}

fn failed(error: windows::core::Error) -> Error {
    Error::other(format!("Windows reported an error: {error}"))
}

/// Runs `work` on a thread of its own that sees physical pixels and may use COM. The caller's
/// thread may already have other settings for both, which can't always be changed.
fn on_system_thread<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                // SAFETY: both calls only affect this new thread, and COM is released after the
                // objects that `work` created are gone.
                unsafe {
                    SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                    CoInitializeEx(None, COINIT_MULTITHREADED)
                        .ok()
                        .map_err(failed)?;
                }
                let result = work();
                unsafe { CoUninitialize() };
                result
            })
            .join()
            .unwrap_or_else(|_| Err(Error::other("a Windows system call panicked")))
    })
}

fn from_wide(text: &[u16]) -> String {
    let end = text
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

struct Monitor {
    handle: HMONITOR,
    /// Like `\\.\DISPLAY1`.
    device: String,
    area: Region,
    scale: f64,
    is_primary: bool,
}

/// Call on a DPI aware thread.
fn monitors() -> Result<Vec<Monitor>> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        // SAFETY: `list` is the vector below, which outlives the enumeration.
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only runs during this call.
    unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&raw mut handles as isize)) }
        .ok()
        .map_err(failed)?;
    // A monitor may be unplugged while we ask about it.
    Ok(handles.into_iter().filter_map(describe_monitor).collect())
}

fn describe_monitor(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `cbSize` tells that the larger structure was passed.
    if !unsafe { GetMonitorInfoW(handle, (&raw mut info).cast()) }.as_bool() {
        return None;
    }
    Some(Monitor {
        handle,
        device: from_wide(&info.szDevice),
        area: region(info.monitorInfo.rcMonitor),
        scale: monitor_scale(handle),
        is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

fn monitor_scale(monitor: HMONITOR) -> f64 {
    let (mut x, mut y) = (0, 0);
    // SAFETY: both pointers are valid for the call.
    match unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
        Ok(()) if x > 0 => f64::from(x) / f64::from(USER_DEFAULT_SCREEN_DPI),
        _ => 1.0,
    }
}

fn region(rect: RECT) -> Region {
    Region {
        x: rect.left,
        y: rect.top,
        width: u32::try_from(rect.right - rect.left).unwrap_or(0),
        height: u32::try_from(rect.bottom - rect.top).unwrap_or(0),
    }
}

fn logical(area: Region, scale: f64) -> Rect {
    Rect {
        x: f64::from(area.x) / scale,
        y: f64::from(area.y) / scale,
        width: f64::from(area.width) / scale,
        height: f64::from(area.height) / scale,
    }
}

/// `\\.\DISPLAY2` becomes "Display 2".
fn display_name(device: &str) -> String {
    match device.strip_prefix(r"\\.\DISPLAY") {
        Some(number) => format!("Display {number}"),
        None => device.to_owned(),
    }
}

/// The ids are `HMONITOR`s, like GPUI's.
pub fn displays() -> Result<Vec<Display>> {
    on_system_thread(|| {
        Ok(monitors()?
            .into_iter()
            .map(|monitor| Display {
                id: monitor.handle.0 as u64,
                name: display_name(&monitor.device),
                bounds: logical(monitor.area, monitor.scale),
                scale: monitor.scale,
                is_primary: monitor.is_primary,
            })
            .collect())
    })
}

pub fn windows() -> Result<Vec<WindowInfo>> {
    unsafe extern "system" fn collect(window: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the vector below, which outlives the enumeration.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    on_system_thread(|| {
        // Top-level windows come front to back.
        let mut handles: Vec<HWND> = Vec::new();
        // SAFETY: the callback only runs during this call.
        unsafe { EnumWindows(Some(collect), LPARAM(&raw mut handles as isize)) }.map_err(failed)?;
        Ok(handles.into_iter().filter_map(describe_window).collect())
    })
}

fn describe_window(window: HWND) -> Option<WindowInfo> {
    // SAFETY: a window handle that is no longer valid makes these calls fail, nothing worse.
    unsafe {
        if !IsWindowVisible(window).as_bool()
            || IsIconic(window).as_bool()
            || GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
        {
            return None;
        }
        // Windows on other virtual desktops and suspended store apps are "visible" but cloaked.
        if window_attribute::<u32>(window, DWMWA_CLOAKED).is_some_and(|cloaked| cloaked != 0) {
            return None;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        if process == 0 || process == std::process::id() {
            return None;
        }
        let mut class = [0; 256];
        let length = usize::try_from(GetClassNameW(window, &mut class)).unwrap_or(0);
        // The desktop itself.
        if ["Progman", "WorkerW"].contains(&from_wide(&class[..length]).as_str()) {
            return None;
        }
        let mut title = [0; 512];
        let length = usize::try_from(GetWindowTextW(window, &mut title)).unwrap_or(0);
        if length == 0 {
            return None;
        }
        // Unlike GetWindowRect, without the invisible borders for resizing.
        let area = region(window_attribute(window, DWMWA_EXTENDED_FRAME_BOUNDS)?);
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let scale = monitor_scale(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST));
        Some(WindowInfo {
            id: window.0 as u64,
            app_name: process_name(process).unwrap_or_default(),
            title: from_wide(&title[..length]),
            bounds: logical(area, scale),
        })
    }
}

fn window_attribute<T: Default>(
    window: HWND,
    attribute: windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE,
) -> Option<T> {
    let mut value = T::default();
    // SAFETY: DWM checks the size, and callers ask for the type that the attribute has.
    unsafe {
        DwmGetWindowAttribute(
            window,
            attribute,
            (&raw mut value).cast(),
            size_of::<T>() as u32,
        )
    }
    .ok()?;
    Some(value)
}

/// The name of the program without `.exe`.
fn process_name(process: u32) -> Option<String> {
    let mut path = [0; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the handle is closed on every path, and `length` is the size of the buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(handle);
        result.ok()?;
    }
    let path = PathBuf::from(from_wide(&path[..length as usize]));
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

/// DirectShow devices, because ffmpeg records through DirectShow. The ids are the "alternative
/// names" that its dshow input accepts; unlike the friendly names they are unique.
pub fn audio_inputs() -> Result<Vec<AudioInput>> {
    on_system_thread(|| {
        let default = default_endpoint().unwrap_or_default();
        // SAFETY: plain COM calls on a thread that initialized COM.
        unsafe {
            let devices: ICreateDevEnum =
                CoCreateInstance(&CLSID_SystemDeviceEnum, None, CLSCTX_INPROC_SERVER)
                    .map_err(failed)?;
            let mut monikers = None;
            devices
                .CreateClassEnumerator(&CLSID_AudioInputDeviceCategory, &mut monikers, 0)
                .map_err(failed)?;
            // None when there is no device in the category.
            let Some(monikers) = monikers else {
                return Ok(Vec::new());
            };
            let mut inputs = Vec::new();
            loop {
                let mut moniker = [None];
                let _ = monikers.Next(&mut moniker, None);
                let [Some(moniker)] = moniker else {
                    return Ok(inputs);
                };
                match describe_audio(&moniker) {
                    Ok((id, name)) => inputs.push(AudioInput {
                        is_default: is_endpoint(&id, &default),
                        id,
                        name,
                    }),
                    Err(error) => log::warn!("skipping an audio input: {error}"),
                }
            }
        }
    })
}

fn describe_audio(moniker: &IMoniker) -> windows::core::Result<(String, String)> {
    // SAFETY: plain COM calls; the display name is freed with the allocator it came from.
    unsafe {
        let context = CreateBindCtx(0)?;
        let id = moniker.GetDisplayName(&context, None)?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0.cast()));
        let properties: IPropertyBag = moniker.BindToStorage(&context, None)?;
        let mut name = VARIANT::default();
        properties.Read(w!("FriendlyName"), &mut name, None)?;
        Ok((dshow_id(&text?), BSTR::try_from(&name)?.to_string()))
    }
}

/// ffmpeg separates device names with colons, so it replaces those inside of them.
fn dshow_id(moniker_name: &str) -> String {
    moniker_name.replace(':', "_")
}

/// The id of the default recording device, like `{0.0.1.00000000}.{guid}`.
fn default_endpoint() -> windows::core::Result<String> {
    // SAFETY: plain COM calls; the id is freed with the allocator it came from.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let id = devices
            .GetDefaultAudioEndpoint(eCapture, eConsole)?
            .GetId()?;
        let text = id.to_string();
        CoTaskMemFree(Some(id.0.cast()));
        Ok(text?)
    }
}

/// DirectShow names a device by the same GUID that ends the id of its endpoint.
fn is_endpoint(dshow_id: &str, endpoint: &str) -> bool {
    endpoint.rsplit_once('.').is_some_and(|(_, guid)| {
        dshow_id
            .to_ascii_lowercase()
            .ends_with(&guid.to_ascii_lowercase())
    })
}

/// Starts a child without a console window, in a job that Windows ends together with Kap.
pub(crate) fn spawn(mut command: Command) -> io::Result<Child> {
    let child = command.creation_flags(CREATE_NO_WINDOW.0).spawn()?;
    match job() {
        // SAFETY: both handles are open.
        Some(job) => {
            if let Err(error) =
                unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) }
            {
                log::warn!("a recorder may outlive Kap: {error}");
            }
        }
        None => log::warn!("a recorder may outlive Kap: there is no job object"),
    }
    Ok(child)
}

/// Never closed, so Windows closes it when Kap ends in any way, which kills what is inside.
fn job() -> Option<HANDLE> {
    // A number, because `HANDLE` can't be shared between threads.
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the information class matches the structure and its size.
        let job = unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
            .ok()?;
            job
        };
        Some(job.0 as isize)
    });
    job.map(|job| HANDLE(job as *mut _))
}

/// The number ddagrab needs for a monitor, if it can record it as it is.
///
/// It looks at the first graphics adapter only, and frames of rotated monitors come unrotated.
fn duplication_output(monitor: HMONITOR) -> Option<u32> {
    // SAFETY: plain COM calls.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter = factory.EnumAdapters1(0).ok()?;
        for index in 0.. {
            let description = adapter.EnumOutputs(index).ok()?.GetDesc().ok()?;
            if description.Monitor == monitor {
                let is_upright = [DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED]
                    .contains(&description.Rotation);
                return is_upright.then_some(index);
            }
        }
        None
    }
}

/// What ffmpeg records the screen with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grabber {
    /// `output` counts the outputs of the first adapter. `x` and `y` are relative to it.
    Duplication {
        output: u32,
        x: i32,
        y: i32,
    },
    Gdi,
}

struct DesktopSource {
    ffmpeg: PathBuf,
    grabber: Grabber,
    /// In physical pixels of the virtual screen.
    region: Region,
    options: CaptureOptions,
}

impl DesktopSource {
    fn start(&self, grabber: Grabber, output: &Path) -> Result<CaptureChild> {
        CaptureChild::start(Spec::ffmpeg(
            &self.ffmpeg,
            grab_args(grabber, self.region, &self.options, output),
        ))
    }
}

impl Source for DesktopSource {
    fn start_segment(&mut self, output: &Path) -> Result<CaptureChild> {
        let mut grabber = self.grabber;
        let child = with_fallback(&mut grabber, |grabber| self.start(grabber, output));
        self.grabber = grabber;
        child
    }
}

/// Tries `grabber`, then GDI. GDI is kept only once it worked: if it fails too, the cause was
/// probably something else, like an unplugged microphone, and the rest of the recording should
/// not be left with the slower grabber.
fn with_fallback<T>(
    grabber: &mut Grabber,
    mut start: impl FnMut(Grabber) -> Result<T>,
) -> Result<T> {
    if *grabber != Grabber::Gdi {
        match start(*grabber) {
            Ok(started) => return Ok(started),
            // For example in remote sessions, or when too many programs duplicate already.
            Err(error) => log::warn!("Desktop Duplication failed, trying GDI: {error}"),
        }
    }
    let started = start(Grabber::Gdi)?;
    *grabber = Grabber::Gdi;
    Ok(started)
}

pub fn start(options: CaptureOptions) -> Result<Box<dyn Recording>> {
    start_with(options, &kap_core::ffmpeg::ffmpeg_path()?)
}

fn start_with(options: CaptureOptions, ffmpeg: &Path) -> Result<Box<dyn Recording>> {
    let (region, grabber) = on_system_thread(|| {
        let monitor = monitors()?
            .into_iter()
            .find(|monitor| monitor.handle.0 as u64 == options.display_id)
            .ok_or_else(|| Error::other("the selected display is no longer connected"))?;
        let region = child::physical_region(monitor.area, monitor.scale, options.crop)?;
        let grabber = match duplication_output(monitor.handle) {
            Some(output) => Grabber::Duplication {
                output,
                x: region.x - monitor.area.x,
                y: region.y - monitor.area.y,
            },
            None => Grabber::Gdi,
        };
        Ok((region, grabber))
    })?;
    let output = options.output.clone();
    let source = DesktopSource {
        ffmpeg: ffmpeg.to_owned(),
        grabber,
        region,
        options,
    };
    Ok(Box::new(SegmentedRecording::start(
        Box::new(source),
        ffmpeg.to_owned(),
        output,
    )?))
}

fn grab_args(
    grabber: Grabber,
    region: Region,
    options: &CaptureOptions,
    output: &Path,
) -> Vec<OsString> {
    let cursor = u8::from(options.show_cursor).to_string();
    let fps = options.fps.to_string();
    let size = format!("{}x{}", region.width, region.height);
    // The devices use different clocks. Stamping both with the time of arrival lets ffmpeg line
    // up their start times.
    let wall_clock = ["-use_wallclock_as_timestamps", "1"];

    let mut args = child::ffmpeg_global_args();
    if options.audio_input.is_some() {
        args.extend(child::args(wall_clock));
    }
    args.extend(match grabber {
        Grabber::Duplication { output, x, y } => child::args([
            "-f",
            "lavfi",
            "-i",
            &format!(
                "ddagrab=output_idx={output}:draw_mouse={cursor}:framerate={fps}:\
                 video_size={size}:offset_x={x}:offset_y={y},hwdownload,format=bgra"
            ),
        ]),
        Grabber::Gdi => child::args([
            "-f",
            "gdigrab",
            "-draw_mouse",
            &cursor,
            "-framerate",
            &fps,
            "-video_size",
            &size,
            "-offset_x",
            &region.x.to_string(),
            "-offset_y",
            &region.y.to_string(),
            "-i",
            "desktop",
        ]),
    });
    if let Some(audio) = &options.audio_input {
        args.extend(child::args(wall_clock));
        args.extend(child::args([
            "-isync",
            "0",
            "-f",
            "dshow",
            // In milliseconds. The default of many devices is half a second.
            "-audio_buffer_size",
            "50",
            "-i",
            &format!("audio={audio}"),
        ]));
    }
    args.extend(child::ffmpeg_output_args(
        options.fps,
        options.audio_input.is_some(),
        output,
    ));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> CaptureOptions {
        CaptureOptions {
            display_id: 1,
            crop: None,
            fps: 60,
            show_cursor: true,
            highlight_clicks: false,
            audio_input: None,
            output: "out.mp4".into(),
        }
    }

    const REGION: Region = Region {
        x: -1910,
        y: 20,
        width: 640,
        height: 480,
    };

    fn has(args: &[OsString], pair: [&str; 2]) -> bool {
        args.windows(2).any(|args| args == pair)
    }

    #[test]
    fn duplication_uses_offsets_inside_the_output() {
        let grabber = Grabber::Duplication {
            output: 1,
            x: 10,
            y: 20,
        };
        let args = grab_args(grabber, REGION, &options(), Path::new("a.mp4"));
        assert!(has(
            &args,
            [
                "-i",
                "ddagrab=output_idx=1:draw_mouse=1:framerate=60:video_size=640x480:\
                 offset_x=10:offset_y=20,hwdownload,format=bgra"
            ]
        ));
    }

    #[test]
    fn gdi_uses_offsets_on_the_virtual_screen() {
        let mut options = options();
        options.audio_input = Some(r"@device_cm_{1}\wave_{2}".into());
        options.show_cursor = false;
        let args = grab_args(Grabber::Gdi, REGION, &options, Path::new("a.mp4"));
        for pair in [
            ["-offset_x", "-1910"],
            ["-offset_y", "20"],
            ["-draw_mouse", "0"],
            ["-i", "desktop"],
            ["-f", "dshow"],
            ["-i", r"audio=@device_cm_{1}\wave_{2}"],
        ] {
            assert!(has(&args, pair), "{pair:?}");
        }
    }

    #[test]
    fn gdi_is_kept_only_once_it_worked() {
        let duplication = Grabber::Duplication {
            output: 0,
            x: 0,
            y: 0,
        };
        let mut grabber = duplication;
        let failed = || Error::other("failed");

        let none: Result<()> = with_fallback(&mut grabber, |_| Err(failed()));
        assert!(none.is_err());
        assert_eq!(grabber, duplication);

        let used = with_fallback(&mut grabber, |tried| match tried {
            Grabber::Gdi => Ok(tried),
            _ => Err(failed()),
        });
        assert_eq!(used.unwrap(), Grabber::Gdi);
        assert_eq!(grabber, Grabber::Gdi);
    }

    #[test]
    fn names_and_ids() {
        assert_eq!(display_name(r"\\.\DISPLAY2"), "Display 2");
        assert_eq!(
            dshow_id(r"@device:cm:{A}\wave:{B}"),
            r"@device_cm_{A}\wave_{B}"
        );
        assert!(is_endpoint(
            r"@device_cm_{A}\wave_{0F1E}",
            "{0.0.1.00000000}.{0f1e}"
        ));
        assert!(!is_endpoint(r"@device_cm_{A}\wave_{0F1E}", ""));
        assert_eq!(from_wide(&[72, 105, 0, 33]), "Hi");
    }
}
