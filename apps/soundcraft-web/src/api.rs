//! `window.soundcraft`: the page command API (`craft-web-api`, storytold/craft-libs#413) over the
//! app's own control channel, the one the desktop control server drives (`docs/control-protocol.md`).
//!
//! The crate owns the JavaScript side (`request`, `execute`, `commands`, `docInspect`, `uiInspect`,
//! `screenshot`, as promises with a timeout). This module is SoundCraft's part: a [`Request`] that
//! queues a [`ControlRequest`] for the app, which answers it on its next frame, and waits for the
//! reply. SoundCraft's control request has no abandon state, so a call the page gave up on still runs
//! when the app reaches it, as it does for a desktop client that timed out. A `library.load` or
//! `library.preview` call first fetches its sample from the site's `samples/` folder.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, TrySendError, sync_channel};

use craft_web_api::methods::Methods;
use craft_web_api::page::{PageApi, Request};
use serde_json::{Value, json};
use soundcraft_ui_egui::ControlRequest;
use wasm_bindgen::JsCast as _;
use wasm_bindgen_futures::JsFuture;

/// The app id in `window.<app>`.
const APP: &str = "soundcraft";

/// How often a waiting call looks for the app's reply, in milliseconds (about a frame).
const POLL_MS: i32 = 16;

/// How many control requests may wait for the app at once. `craft-web-api` already refuses calls past its own
/// in-flight limit; this bounds the app's queue too, so a flood of calls can't grow it without limit.
const QUEUE: usize = 64;

type Reply = Pin<Box<dyn Future<Output = Value>>>;

/// Put `window.soundcraft` on the page and return the queue the app drains each frame (hand it to
/// `SoundApp::with_control`). An existing `window.soundcraft` keeps the functions it already has.
pub fn install(ctx: egui::Context) -> Receiver<ControlRequest> {
    let (queue, requests) = sync_channel::<ControlRequest>(QUEUE);
    let request: Request = Rc::new(move |method: String, params: Value| -> Reply {
        let send = {
            let (queue, ctx) = (queue.clone(), ctx.clone());
            move |method: String, params: Value| -> Result<Receiver<Value>, Value> {
                let (control, reply) = ControlRequest::new(method, params);
                if let Err(refused) = queue.try_send(control) {
                    let error = match refused {
                        TrySendError::Full(_) => format!("soundcraft is busy: {QUEUE} requests are already waiting for the app"),
                        TrySendError::Disconnected(_) => "the app is not running".to_string(),
                    };
                    return Err(json!({"ok": false, "error": error}));
                }
                ctx.request_repaint();
                Ok(reply)
            }
        };
        // A library sample is fetched from the site before the command that plays it is queued.
        if let Some(file) = library_file(&method, &params) {
            return Box::pin(async move {
                if let Err(error) = fetch_sample(&file).await {
                    return json!({"ok": false, "error": error});
                }
                match send(method, params) {
                    Ok(reply) => wait(reply).await,
                    Err(refused) => refused,
                }
            });
        }
        match send(method, params) {
            Ok(reply) => Box::pin(wait(reply)),
            Err(refused) => Box::pin(async move { refused }),
        }
    });
    if let Err(e) = Rc::new(PageApi::new(APP, Methods::default(), request)).install() {
        log::warn!("couldn't install window.{APP}: {e:?}");
    }
    requests
}

/// The library file a `library.load` or `library.preview` call needs that the app doesn't hold yet.
fn library_file(method: &str, params: &Value) -> Option<String> {
    if method != "engine.execute" && method != "command" {
        return None;
    }
    let command = params.get("command").or_else(|| params.get("id")).and_then(Value::as_str)?;
    if command != "library.load" && command != "library.preview" {
        return None;
    }
    let id = params.get("params").and_then(|p| p.get("id")).and_then(Value::as_str)?;
    let file = &soundcraft_engine::library::find(id)?.file;
    (!soundcraft_engine::library::provided(file)).then(|| file.clone())
}

/// Fetches `samples/<file>` from the site (relative to the page, so any URL prefix works) and hands it
/// to the engine.
async fn fetch_sample(file: &str) -> Result<(), String> {
    let window = web_sys::window().ok_or("this page has no window to fetch the sample with")?;
    let failed = |what: &str| format!("couldn't download the library sample `{file}`: {what}");
    let response = JsFuture::from(window.fetch_with_str(&format!("samples/{file}"))).await.map_err(|e| failed(&format!("{e:?}")))?;
    let response: web_sys::Response = response.dyn_into().map_err(|_| failed("not a response"))?;
    if !response.ok() {
        return Err(failed(&format!("HTTP {}", response.status())));
    }
    let body = response.array_buffer().map_err(|e| failed(&format!("{e:?}")))?;
    let body = JsFuture::from(body).await.map_err(|e| failed(&format!("{e:?}")))?;
    soundcraft_engine::library::provide(file, js_sys::Uint8Array::new(&body).to_vec())
}

/// The app's reply, polled about once a frame.
async fn wait(reply: Receiver<Value>) -> Value {
    loop {
        match reply.try_recv() {
            Ok(reply) => return reply,
            Err(TryRecvError::Empty) => {
                if !sleep(POLL_MS).await {
                    return json!({"ok": false, "error": "this page has no timer to wait for the app with"});
                }
            }
            Err(TryRecvError::Disconnected) => return json!({"ok": false, "error": "the app dropped the request"}),
        }
    }
}

async fn sleep(ms: i32) -> bool {
    // `false` when this page has no timer to wait with (no window, or the timer is refused): the caller ends the
    // call with an error instead of going round again at once.
    let timer = std::cell::Cell::new(false);
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        let set = web_sys::window().is_some_and(|w| w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms).is_ok());
        timer.set(set);
        if !set {
            let _ = resolve.call0(&wasm_bindgen::JsValue::UNDEFINED);
        }
    });
    let _ = JsFuture::from(promise).await;
    timer.get()
}
