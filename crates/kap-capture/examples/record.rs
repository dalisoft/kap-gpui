//! Lists devices, then records the main display or `--display <id>`. Without `--seconds` it only lists.
//!
//! cargo run -p kap-capture --example record -- --seconds 4 --crop 100,100,320,240 --pause 1 --out /tmp/kap.mp4

use kap_capture::{Permission, Recording};
use kap_core::{CaptureOptions, Error, Rect, Result};
use std::{path::PathBuf, thread::sleep, time::Duration};

fn main() -> Result<()> {
    let mut seconds = 0.0;
    let mut pause = 0.0;
    let mut fps = 30;
    let mut display_id = None;
    let mut crop = None;
    let mut audio_input = None;
    let mut show_cursor = true;
    let mut highlight_clicks = false;
    let mut output = PathBuf::from("kap-example.mp4");

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--hide-cursor" => show_cursor = false,
            "--clicks" => highlight_clicks = true,
            _ => {
                let value = args
                    .next()
                    .ok_or_else(|| Error::other(format!("{flag} needs a value")))?;
                match flag.as_str() {
                    "--seconds" => seconds = number(&value)?,
                    "--pause" => pause = number(&value)?,
                    "--fps" => fps = number(&value)? as u32,
                    "--display" => display_id = Some(number(&value)? as u64),
                    "--crop" => crop = Some(rect(&value)?),
                    "--audio" => audio_input = Some(value),
                    "--out" => output = value.into(),
                    _ => return Err(Error::other(format!("unknown option {flag}"))),
                }
            }
        }
    }

    println!("{:?}", kap_capture::capabilities());
    println!("permission: {:?}", kap_capture::permission());
    let displays = kap_capture::displays()?;
    for display in &displays {
        println!("{display:?}");
    }
    for window in kap_capture::windows()? {
        println!("{window:?}");
    }
    let inputs = kap_capture::audio_inputs()?;
    for input in &inputs {
        println!("{input:?}");
    }
    if seconds <= 0.0 {
        return Ok(());
    }
    if kap_capture::permission() == Permission::Denied {
        return Err(Error::PermissionDenied);
    }
    if audio_input.as_deref() == Some("default") {
        audio_input = inputs
            .into_iter()
            .find(|input| input.is_default)
            .map(|input| input.id);
    }

    let display_id = display_id
        .or_else(|| {
            let primary = displays.iter().find(|display| display.is_primary)?;
            Some(primary.id)
        })
        .ok_or_else(|| Error::other("no display is awake"))?;
    let mut recording = kap_capture::start(CaptureOptions {
        display_id,
        crop,
        fps,
        show_cursor,
        highlight_clicks,
        audio_input,
        output,
    })?;
    println!("recording");
    let half = Duration::from_secs_f64(seconds / 2.0);
    run(recording.as_mut(), half)?;
    if pause > 0.0 {
        recording.pause()?;
        println!("paused");
        sleep(Duration::from_secs_f64(pause));
        recording.resume()?;
        println!("resumed");
    }
    run(recording.as_mut(), half)?;
    println!("saved {}", recording.stop()?.display());
    Ok(())
}

fn run(recording: &mut dyn Recording, duration: Duration) -> Result<()> {
    sleep(duration);
    recording.take_failure().map_or(Ok(()), Err)
}

fn number(value: &str) -> Result<f64> {
    value
        .parse()
        .map_err(|_| Error::other(format!("not a number: {value}")))
}

fn rect(value: &str) -> Result<Rect> {
    let parts = value.split(',').map(number).collect::<Result<Vec<_>>>()?;
    let [x, y, width, height] = parts[..] else {
        return Err(Error::other("--crop takes x,y,width,height"));
    };
    Ok(Rect {
        x,
        y,
        width,
        height,
    })
}
