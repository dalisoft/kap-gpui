//! The HTTP client shared by plugins and the npm installer.

use crate::runtime::{Emitter, Payload};
use bytes::Bytes;
use futures_core::Stream;
use kap_core::{CancelToken, Error, Result};
use reqwest::{Client, Method, Url, header::HeaderMap};
use serde::Deserialize;
use std::{
    error::Error as _,
    pin::Pin,
    sync::{OnceLock, mpsc as std_mpsc},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    runtime::Runtime,
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    task::AbortHandle,
};

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("kap-http")
            .enable_all()
            .build()
            .expect("could not start the HTTP threads")
    })
}

fn client() -> std::result::Result<&'static Client, String> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            // Fails when the app already chose a provider, which is fine.
            // `ring` is deprecated for its lack of post-quantum key exchange. The alternative,
            // aws-lc-rs, needs CMake and NASM to build on Windows.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            Client::builder()
                // Redirects are up to the caller, as in Node.
                .redirect(reqwest::redirect::Policy::none())
                // Node plugins read status texts, which HTTP/2 doesn't have.
                .http1_only()
                .connect_timeout(Duration::from_secs(30))
                .build()
                .map_err(|error| chain(&error))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        let next = error.to_string();
        if !text.contains(&next) {
            text.push_str(": ");
            text.push_str(&next);
        }
        source = error.source();
    }
    text
}

/// Node's error code for a failed request.
fn code(error: &reqwest::Error) -> &'static str {
    let text = chain(error).to_lowercase();
    let mut source = error.source();
    while let Some(error) = source {
        if let Some(error) = error.downcast_ref::<std::io::Error>() {
            use std::io::ErrorKind as K;
            match error.kind() {
                K::ConnectionRefused => return "ECONNREFUSED",
                K::ConnectionReset | K::ConnectionAborted | K::UnexpectedEof => {
                    return "ECONNRESET";
                }
                K::BrokenPipe => return "EPIPE",
                K::TimedOut => return "ETIMEDOUT",
                K::HostUnreachable => return "EHOSTUNREACH",
                K::NetworkUnreachable => return "ENETUNREACH",
                _ => {}
            }
        }
        source = error.source();
    }
    if error.is_timeout() {
        "ETIMEDOUT"
    } else if text.contains("dns") || text.contains("lookup") {
        "ENOTFOUND"
    } else if text.contains("certificate") {
        "UNABLE_TO_VERIFY_LEAF_SIGNATURE"
    } else {
        "ECONNRESET"
    }
}

pub enum Body {
    None,
    Full(Vec<u8>),
    Streamed,
}

/// A request a plugin started. Dropping it closes the connection.
pub struct Request {
    body: Option<UnboundedSender<Bytes>>,
    demand: UnboundedSender<()>,
    task: AbortHandle,
}

impl Request {
    pub fn write(&self, bytes: Vec<u8>) {
        if let Some(body) = &self.body {
            let _ = body.send(bytes.into());
        }
    }

    pub fn end(&mut self) {
        self.body = None;
    }

    /// Asks for the next part of the response.
    pub fn read(&self) {
        let _ = self.demand.send(());
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Tells the plugin when a part was taken, so it doesn't read a whole file into memory.
struct BodyStream {
    parts: UnboundedReceiver<Bytes>,
    emitter: Emitter,
    taken: bool,
}

impl Stream for BodyStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        // Being asked again means that the previous part went to the connection.
        if std::mem::take(&mut self.taken) {
            self.emitter.send("drain", Payload::None);
        }
        let part = self.parts.poll_recv(context);
        self.taken = matches!(part, Poll::Ready(Some(_)));
        part.map(|part| part.map(Ok))
    }
}

#[derive(Deserialize)]
struct Options {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
}

pub fn start(options: &str, body: Body, emitter: Emitter) -> std::result::Result<Request, String> {
    let options: Options = serde_json::from_str(options).map_err(|error| error.to_string())?;
    let url = Url::parse(&options.url).map_err(|_| format!("Invalid URL: {}", options.url))?;
    let method = Method::from_bytes(options.method.as_bytes())
        .map_err(|_| format!("Invalid method: {}", options.method))?;
    let mut headers = HeaderMap::new();
    for (name, value) in &options.headers {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("Invalid header name: {name}"))?;
        // Header text is Latin-1 in Node.
        let value: Vec<u8> = value
            .chars()
            .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
            .collect();
        let value = reqwest::header::HeaderValue::from_bytes(&value)
            .map_err(|_| format!("Invalid value of header {name}"))?;
        // The client frames the body itself.
        if name != reqwest::header::TRANSFER_ENCODING && name != reqwest::header::CONNECTION {
            headers.append(name, value);
        }
    }
    let mut request = client()?.request(method, url).headers(headers);
    let mut sender = None;
    match body {
        Body::None => {}
        Body::Full(bytes) => request = request.body(bytes),
        Body::Streamed => {
            let (parts, receiver) = unbounded_channel();
            sender = Some(parts);
            request = request.body(reqwest::Body::wrap_stream(BodyStream {
                parts: receiver,
                emitter: emitter.clone(),
                taken: false,
            }));
        }
    }
    let (demand, demands) = unbounded_channel();
    let task = runtime()
        .spawn(run(request, emitter, demands))
        .abort_handle();
    Ok(Request {
        body: sender,
        demand,
        task,
    })
}

async fn run(
    request: reqwest::RequestBuilder,
    emitter: Emitter,
    mut demands: UnboundedReceiver<()>,
) {
    let mut response = match request.send().await {
        Ok(response) => response,
        Err(error) => return emitter.error(&chain(&error), Some(code(&error))),
    };
    let headers: Vec<(&str, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            let text = value.as_bytes().iter().map(|byte| *byte as char).collect();
            (name.as_str(), text)
        })
        .collect();
    let status_text = response
        .extensions()
        .get::<hyper::ext::ReasonPhrase>()
        .map(|text| String::from_utf8_lossy(text.as_bytes()).into_owned());
    let head = serde_json::json!({
        "status": response.status().as_u16(),
        "statusText": status_text,
        "headers": headers,
    });
    emitter.send("response", Payload::Text(head.to_string()));
    while demands.recv().await.is_some() {
        match response.chunk().await {
            Ok(Some(bytes)) => emitter.send("data", Payload::Bytes(bytes.into())),
            Ok(None) => return emitter.send("end", Payload::None),
            Err(error) => return emitter.error(&chain(&error), Some(code(&error))),
        }
    }
}

/// Downloads a document. Waits without blocking the HTTP threads, so it may be called anywhere.
pub fn fetch(url: &str, accept: &str, limit: usize, cancel: &CancelToken) -> Result<Vec<u8>> {
    let failed = |reason: String| Error::other(format!("could not load {url}: {reason}"));
    let request = client()
        .map_err(failed)?
        .get(url)
        .header("accept", accept)
        // Generic on purpose: no user, machine or app identity.
        .header("user-agent", "npm-client")
        .timeout(Duration::from_secs(300));
    let (sender, result) = std_mpsc::channel();
    let task = runtime().spawn(async move {
        let _ = sender.send(download(request, limit).await);
    });
    loop {
        match result.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => return result.map_err(failed),
            Err(std_mpsc::RecvTimeoutError::Timeout) if !cancel.is_canceled() => {}
            Err(std_mpsc::RecvTimeoutError::Timeout) => {
                task.abort();
                return Err(Error::Canceled);
            }
            Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                return Err(failed("the download stopped".into()));
            }
        }
    }
}

async fn download(
    request: reqwest::RequestBuilder,
    limit: usize,
) -> std::result::Result<Vec<u8>, String> {
    let mut request = request;
    for _ in 0..5 {
        let next = request.try_clone();
        let mut response = request.send().await.map_err(|error| chain(&error))?;
        let status = response.status();
        if status.is_redirection()
            && let Some(location) = response.headers().get("location")
            && let Some(next) = next
        {
            let location = location.to_str().map_err(|error| error.to_string())?;
            let url = response.url().join(location).map_err(|e| e.to_string())?;
            if response.url().scheme() == "https" && url.scheme() != "https" {
                return Err("redirected to an insecure address".into());
            }
            let (client, built) = next.build_split();
            let mut built = built.map_err(|error| chain(&error))?;
            *built.url_mut() = url;
            request = reqwest::RequestBuilder::from_parts(client, built);
            continue;
        }
        if !status.is_success() {
            return Err(format!("the server answered {status}"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| chain(&error))? {
            if body.len() + chunk.len() > limit {
                return Err("the file is too large".into());
            }
            body.extend_from_slice(&chunk);
        }
        return Ok(body);
    }
    Err("too many redirects".into())
}
