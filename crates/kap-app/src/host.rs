//! Clipboard, notifications and file manager access for plugins and exports.
use async_channel::Sender;
use gpui::{App, ClipboardItem, SystemNotification};
use std::path::{Path, PathBuf};

enum Request {
    Copy(String),
    Notify { title: String, body: String },
    OpenUrl(String),
    Reveal(PathBuf),
}

/// Hands requests from any thread to the UI thread, in order.
pub struct AppHost {
    requests: Sender<Request>,
}

impl AppHost {
    pub fn new(cx: &mut App) -> Self {
        let (requests, incoming) = async_channel::unbounded();
        cx.spawn(async move |cx| {
            while let Ok(request) = incoming.recv().await {
                cx.update(|cx| match request {
                    Request::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                    Request::Notify { title, body } => notify(title, body, cx),
                    Request::OpenUrl(url) => cx.open_url(&url),
                    Request::Reveal(path) => cx.reveal_path(&path),
                });
            }
        })
        .detach();
        Self { requests }
    }

    fn send(&self, request: Request) {
        // Fails only while the app is shutting down.
        let _ = self.requests.try_send(request);
    }
}

impl kap_plugins::Host for AppHost {
    fn copy_to_clipboard(&self, text: &str) {
        self.send(Request::Copy(text.into()));
    }
    fn notify(&self, title: &str, body: &str) {
        self.send(Request::Notify {
            title: title.into(),
            body: body.into(),
        });
    }
    fn open_url(&self, url: &str) {
        self.send(Request::OpenUrl(url.into()));
    }
    fn reveal(&self, path: &Path) {
        self.send(Request::Reveal(path.into()));
    }
}

/// Posts a system notification. macOS delivers them only for a bundled app.
pub fn notify(title: impl Into<String>, body: impl Into<String>, cx: &App) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let (title, body) = (title.into(), body.into());
    log::info!("{title}: {body}");
    cx.show_system_notification(SystemNotification {
        // Unique, so one notification never replaces another.
        tag: format!("kap-{}", NEXT.fetch_add(1, Ordering::Relaxed)).into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use kap_plugins::Host as _;

    #[gpui::test]
    fn requests_from_other_threads_reach_the_app(cx: &mut gpui::TestAppContext) {
        let host = cx.update(|cx| {
            cx.set_app_identity("test", "Kap");
            AppHost::new(cx)
        });
        std::thread::spawn(move || {
            host.copy_to_clipboard("hello");
            host.open_url("https://getkap.co");
            host.notify("Kap", "Done");
        })
        .join()
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("hello".into())
        );
        assert_eq!(cx.opened_url().as_deref(), Some("https://getkap.co"));
        assert_eq!(cx.shown_system_notifications().len(), 1);
    }
}
