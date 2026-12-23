//! Offers what a crash left behind.
use crate::{cropper, dialog, editor, recorder, state::AppState};
use gpui::{App, AppContext as _};
use kap_core::history::{ActiveRecording, History, PastRecording, Recovery};

const TITLE: &str = "Kap didn’t shut down correctly.";

/// Returns whether a crash left a recording, which is then checked in the background.
pub fn check(cx: &mut App) -> bool {
    let history = AppState::global(cx).history.clone();
    let Some(active) = history.read(cx).active() else {
        return false;
    };
    let output = active.options.output.clone();
    // Joining the parts of a long video and decoding all of it takes a while, so it works on its
    // own instance of the same file. Nothing may be recorded meanwhile, as when repairing.
    recorder::set_repairing(true, cx);
    let path = history.read(cx).path().to_path_buf();
    cx.spawn(async move |cx| {
        let (joined, recovery, checked) = cx
            .background_spawn(async move {
                let mut history = History::load(path);
                let joined = kap_capture::recover(&output);
                // Without the file, the check would forget the recording while its parts remain.
                let recovery = match joined {
                    Ok(_) => history.recover(),
                    Err(_) => Ok(Recovery::None),
                };
                (joined, recovery, history)
            })
            .await;
        cx.update(|cx| {
            history.update(cx, |history, cx| {
                *history = checked;
                cx.notify();
            });
            recorder::set_repairing(false, cx);
            if let Err(error) = joined {
                dialog::error(
                    "Kap could not restore the interrupted recording.",
                    error.to_string(),
                    cx,
                );
            }
            // As if there had been nothing to check, unless something else was opened.
            if !offer(recovery, cx) && !crate::launched_hidden() && cx.windows().is_empty() {
                cropper::open(cx);
            }
        });
    })
    .detach();
    true
}

/// Returns whether there was something to offer.
fn offer(recovery: kap_core::Result<Recovery>, cx: &mut App) -> bool {
    match recovery {
        Ok(Recovery::None) => false,
        Ok(Recovery::Playable(recording)) => {
            offer_recording(
                TITLE,
                "It looks like Kap crashed during a recording. The recording was saved and can be \
                 played.",
                recording,
                cx,
            );
            true
        }
        Ok(Recovery::Corrupt(active)) => {
            offer_repair(active, cx);
            true
        }
        Err(error) => {
            log::error!("Could not check for an interrupted recording: {error}");
            false
        }
    }
}

fn offer_recording(
    title: &'static str,
    detail: &'static str,
    recording: PastRecording,
    cx: &mut App,
) {
    let answer = dialog::ask(title, detail, &["Close", "Show File", "Open in Editor"], cx);
    cx.spawn(async move |cx| {
        let answer = answer.await;
        cx.update(|cx| match answer {
            Some(1) => cx.reveal_path(&recording.file),
            Some(2) => editor::open(recording.file, Some(recording.name), cx),
            _ => {}
        });
    })
    .detach();
}

fn offer_repair(active: ActiveRecording, cx: &mut App) {
    let answer = dialog::ask(
        TITLE,
        "It looks like Kap crashed during a recording. The file was found but can’t be played. \
         Kap can try to repair it.",
        &["Close", "Show File", "Repair"],
        cx,
    );
    cx.spawn(async move |cx| {
        let answer = answer.await;
        match answer {
            Some(1) => cx.update(|cx| cx.reveal_path(&active.options.output)),
            Some(2) => repair(active, cx).await,
            _ => {}
        }
    })
    .detach();
}

async fn repair(active: ActiveRecording, cx: &mut gpui::AsyncApp) {
    let history = cx.update(|cx| {
        recorder::set_repairing(true, cx);
        AppState::global(cx).history.clone()
    });
    // Copying a long video takes a while, so it works on its own instance of the same file.
    let path = history.read_with(cx, |history, _| history.path().to_path_buf());
    let (result, repaired) = cx
        .background_spawn(async move {
            let mut history = History::load(path);
            (history.repair(&active), history)
        })
        .await;
    cx.update(|cx| {
        history.update(cx, |history, cx| {
            *history = repaired;
            cx.notify();
        });
        recorder::set_repairing(false, cx);
        match result {
            Ok(recording) => offer_recording(
                "The recording was repaired.",
                "You can now edit and export it.",
                recording,
                cx,
            ),
            Err(error) => {
                dialog::error("Kap could not repair the recording.", error.to_string(), cx)
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capture_backend::fake::Fake, state};
    use kap_core::CaptureOptions;
    use recorder::{Phase, Target};

    #[gpui::test]
    fn launching_does_not_wait_for_the_check(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            state::init_for_test(cx);
            recorder::init_with(std::sync::Arc::new(Fake::default()), cx);
            assert!(!check(cx), "nothing was left behind");

            let output = cx.global::<state::TestFolder>().0.path().join("left.mp4");
            std::fs::write(&output, "damaged").unwrap();
            let active = ActiveRecording {
                options: CaptureOptions {
                    display_id: 0,
                    crop: None,
                    fps: 30,
                    show_cursor: true,
                    highlight_clicks: false,
                    audio_input: None,
                    output,
                },
                name: None,
                date: 0,
            };
            let history = AppState::global(cx).history.clone();
            history.update(cx, |history, _| history.set_active(active).unwrap());
            assert!(check(cx));
            assert!(cx.windows().is_empty(), "the check has not run yet");
            recorder::start(Target::default(), cx);
            assert_eq!(recorder::phase(cx), Phase::Idle, "the history is in use");
        });
        cx.run_until_parked();
        cx.update(|cx| {
            // Kept for a repair, or because there is no FFmpeg to check it with.
            assert!(AppState::global(cx).history.read(cx).active().is_some());
            recorder::start(Target::default(), cx);
            assert_eq!(recorder::phase(cx), Phase::Starting);
        });
    }
}
