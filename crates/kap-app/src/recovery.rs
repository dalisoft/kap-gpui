//! Offers what a crash left behind.
use crate::{dialog, editor, recorder, state::AppState};
use gpui::{App, AppContext as _};
use kap_core::history::{ActiveRecording, History, PastRecording, Recovery};

const TITLE: &str = "Kap didn’t shut down correctly.";

/// Returns whether there was something to recover.
pub fn check(cx: &mut App) -> bool {
    let history = AppState::global(cx).history.clone();
    // Blocks only after a crash, when the file has to be probed.
    let recovery = history.update(cx, |history, cx| {
        let recovery = history.recover();
        cx.notify();
        recovery
    });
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
