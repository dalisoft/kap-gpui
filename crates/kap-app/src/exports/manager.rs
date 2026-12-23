//! Owns all exports, independent of any window.

use super::{
    ExportRequest,
    pipeline::{Engine, Job, Output, Update},
    queue::{ExportId, Queue, Run, Status},
};
use crate::{state, ui::frame};
use futures::{StreamExt, channel::mpsc};
use gpui::{AppContext, Context, RenderImage, SharedString, Task};
use kap_core::{CancelToken, Progress, Result};
use std::sync::Arc;
use tempfile::TempDir;

pub struct Export {
    pub id: ExportId,
    pub request: ExportRequest,
    pub message: SharedString,
    /// `None` while the length is unknown.
    pub fraction: Option<f32>,
    pub output: Option<Output>,
    pub error: Option<SharedString>,
    pub thumbnail: Option<Arc<RenderImage>>,
    cancel: CancelToken,
    /// Keeps the converted file for copying and dragging.
    _dir: Option<Arc<TempDir>>,
}

impl Export {
    pub fn file_name(&self) -> String {
        self.output
            .as_ref()
            .and_then(|output| output.file.file_name())
            .map_or_else(
                || {
                    super::save::candidate(
                        &self.request.title,
                        self.request.options.format.extension(),
                        0,
                    )
                },
                |name| name.to_string_lossy().into_owned(),
            )
    }
}

impl Export {
    /// The name with the format's id, as in `Kapture.hevc`: Kap 3 tells the MP4 formats apart so.
    pub fn title_with_format(&self) -> SharedString {
        let name = self.file_name();
        let extension = self.request.options.format.extension();
        let stem = name
            .strip_suffix(extension)
            .and_then(|name| name.strip_suffix('.'))
            .unwrap_or(&name);
        format!("{stem}.{}", self.request.options.format.id()).into()
    }
}

enum Event {
    Update(Run, Update),
    Done(Run, Result<Output>),
}

pub struct ExportManager {
    queue: Queue,
    /// Newest first.
    exports: Vec<Export>,
    engine: Arc<dyn Engine>,
    events: mpsc::UnboundedSender<Event>,
    _pump: Task<()>,
}

fn describe(progress: &Progress) -> SharedString {
    let label = if progress.label.is_empty() {
        "Converting"
    } else {
        progress.label.trim_end_matches('…')
    };
    match &progress.eta {
        Some(eta) if !eta.is_empty() => format!("{label} — {eta} remaining").into(),
        _ => format!("{label}…").into(),
    }
}

impl ExportManager {
    pub fn new(engine: Arc<dyn Engine>, cx: &mut Context<Self>) -> Self {
        let (events, mut inbox) = mpsc::unbounded();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(event) = inbox.next().await {
                let updated = this.update(cx, |this, cx| {
                    this.handle(event, cx);
                    // A plugin may report faster than the screen redraws.
                    while let Ok(event) = inbox.try_recv() {
                        this.handle(event, cx);
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        });
        cx.on_app_quit(|this, _| {
            // Ends ffmpeg; nobody is left to read its result.
            for export in &this.exports {
                export.cancel.cancel();
            }
            async {}
        })
        .detach();
        Self {
            queue: Queue::default(),
            exports: Vec::new(),
            engine,
            events,
            _pump: pump,
        }
    }

    pub fn exports(&self) -> &[Export] {
        &self.exports
    }

    pub fn status(&self, id: ExportId) -> Status {
        self.queue.status(id).unwrap_or(Status::Canceled)
    }

    pub fn has_active(&self) -> bool {
        self.queue.has_active()
    }

    fn export(&mut self, id: ExportId) -> Option<&mut Export> {
        self.exports.iter_mut().find(|export| export.id == id)
    }

    pub fn add(&mut self, request: ExportRequest, cx: &mut Context<Self>) -> ExportId {
        let id = self.queue.push();
        let input = request.options.input.clone();
        self.exports.insert(
            0,
            Export {
                id,
                request,
                message: "Waiting…".into(),
                fraction: None,
                output: None,
                error: None,
                thumbnail: None,
                cancel: CancelToken::new(),
                _dir: None,
            },
        );
        let thumbnail = cx.background_spawn(async move { frame::thumbnail(&input, 160) });
        cx.spawn(async move |this, cx| {
            let thumbnail = thumbnail.await;
            let _ = this.update(cx, |this, cx| {
                if let (Some(export), Ok(image)) = (this.export(id), thumbnail) {
                    export.thumbnail = Some(image);
                    cx.notify();
                }
            });
        })
        .detach();
        self.start_next(cx);
        cx.notify();
        id
    }

    fn start_next(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.queue.start_next() else {
            return;
        };
        let settings = state::settings(cx).clone();
        let (engine, events) = (self.engine.clone(), self.events.clone());
        let dir = tempfile::Builder::new().prefix("kap-export-").tempdir();
        let Some(export) = self.export(run.id) else {
            self.queue.finish(run, Status::Failed);
            return;
        };
        let dir = match dir {
            Ok(dir) => Arc::new(dir),
            Err(error) => {
                let _ = events.unbounded_send(Event::Done(run, Err(error.into())));
                return;
            }
        };
        export.message = "Loading…".into();
        export.fraction = None;
        export._dir = Some(dir.clone());
        let job = Arc::new(Job {
            request: export.request.clone(),
            settings,
            cancel: export.cancel.clone(),
            dir,
            engine,
            update: Box::new({
                let events = events.clone();
                move |update| {
                    let _ = events.unbounded_send(Event::Update(run, update));
                }
            }),
            converted: Default::default(),
        });
        cx.background_spawn(async move {
            // A panic in a plugin or decoder must not leave the queue waiting forever.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()))
                .unwrap_or_else(|_| Err(kap_core::Error::other("The export stopped unexpectedly")));
            let _ = events.unbounded_send(Event::Done(run, result));
        })
        .detach();
    }

    fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Update(run, Update::Encoded) => {
                self.queue.release(run);
                self.start_next(cx);
            }
            Event::Update(run, Update::Progress(progress)) => {
                if self.queue.is_current(run)
                    && let Some(export) = self.export(run.id)
                {
                    export.message = describe(&progress);
                    export.fraction = progress
                        .fraction
                        .filter(|fraction| fraction.is_finite())
                        .map(|fraction| fraction.clamp(0., 1.));
                }
            }
            Event::Done(run, result) => {
                self.finish(run, result, cx);
                self.start_next(cx);
            }
        }
    }

    fn finish(&mut self, run: Run, result: Result<Output>, cx: &mut Context<Self>) {
        let status = match &result {
            Ok(_) => Status::Completed,
            Err(error) if error.is_canceled() => Status::Canceled,
            Err(_) => Status::Failed,
        };
        if !self.queue.finish(run, status) {
            return;
        }
        let Some(export) = self.export(run.id) else {
            return;
        };
        export.fraction = None;
        let title = match result {
            Ok(output) => {
                export.message = "Export completed".into();
                let is_saved = output.is_saved;
                export.output = Some(output).filter(|output| !output.file.as_os_str().is_empty());
                if is_saved {
                    "File saved successfully!"
                } else {
                    "Export completed"
                }
            }
            Err(error) if error.is_canceled() => {
                export.message = "Export canceled".into();
                return;
            }
            Err(error) => {
                log::error!("Export failed: {error}");
                export.message = "Export failed".into();
                export.error = Some(error.to_string().into());
                "Export failed"
            }
        };
        let body: SharedString = export.file_name().into();
        // Deferred: asking a window about its focus isn't possible while it is being updated.
        cx.defer(move |cx| {
            if !super::is_window_active(cx) {
                crate::host::notify(title, body, cx);
            }
        });
    }

    pub fn cancel(&mut self, id: ExportId, cx: &mut Context<Self>) {
        if self.queue.cancel(id)
            && let Some(export) = self.export(id)
        {
            export.cancel.cancel();
            export.fraction = None;
            export.message = "Export canceled".into();
            cx.notify();
        }
    }

    pub fn retry(&mut self, id: ExportId, cx: &mut Context<Self>) {
        if self.queue.retry(id)
            && let Some(export) = self.export(id)
        {
            // The old token stays canceled for a worker that is still stopping.
            export.cancel = CancelToken::new();
            export.error = None;
            export.output = None;
            export.fraction = None;
            export.message = "Waiting…".into();
            self.start_next(cx);
            cx.notify();
        }
    }

    /// Takes a finished export off the list. Saved files stay.
    pub fn remove(&mut self, id: ExportId, cx: &mut Context<Self>) {
        if self.queue.remove(id)
            && let Some(at) = self.exports.iter().position(|export| export.id == id)
        {
            let export = self.exports.remove(at);
            if let Some(image) = export.thumbnail {
                cx.defer(move |cx| cx.drop_image(image, None));
            }
            cx.notify();
        }
    }
}
