//! `window.soundcraft`: the page command API (`craft-web-api`, storytold/craft-libs#413) over the
//! app's own control channel, the one the desktop control server drives (`docs/control-protocol.md`).
//!
//! The crate owns the JavaScript side (`request`, `execute`, `commands`, `docInspect`, `uiInspect`,
//! `screenshot`, as promises with a timeout). This module is SoundCraft's part: a [`Request`] that
//! queues a [`ControlRequest`] for the app, which answers it on its next frame, and waits for the
//! reply. SoundCraft's control request has no abandon state, so a call the page gave up on still runs
//! when the app reaches it, as it does for a desktop client that timed out. A `library.load` or
//! `library.preview` call first fetches its sample from the site's `samples/` folder.

use std::cell::{Cell, RefCell};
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
                // Answered between frames too, when the page draws none (`crate::pump`).
                crate::pump::kick();
                Ok(reply)
            }
        };
        // Answered here, not by the app, so it says when the app last answered even if it can't.
        if method == "app.health" {
            return Box::pin(async move { json!({"ok": true, "result": health()}) });
        }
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

/// A call waiting for the app's reply: [`settle`] resolves its promise once the reply arrives.
struct Waiting {
    reply: Receiver<Value>,
    slot: Rc<RefCell<Option<Value>>>,
    resolve: js_sys::Function,
}

thread_local! {
    static WAITING: RefCell<Vec<Waiting>> = const { RefCell::new(Vec::new()) };
    static LAST_ANSWERED: Cell<f64> = const { Cell::new(0.0) };
}

/// The app's reply, without polling: a hidden page throttles timers to once a second or slower.
async fn wait(reply: Receiver<Value>) -> Value {
    if let Ok(v) = reply.try_recv() {
        LAST_ANSWERED.with(|t| t.set(crate::pump::now()));
        return v;
    }
    let slot: Rc<RefCell<Option<Value>>> = Rc::default();
    let mut reply = Some(reply);
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(reply) = reply.take() {
            WAITING.with(|w| w.borrow_mut().push(Waiting { reply, slot: Rc::clone(&slot), resolve }));
        }
    });
    crate::pump::kick();
    let _ = JsFuture::from(promise).await;
    slot.borrow_mut().take().unwrap_or_else(|| json!({"ok": false, "error": "the app dropped the request"}))
}

/// Hands every reply that has arrived to its waiting call. True when any was answered.
pub fn settle() -> bool {
    let mut done: Vec<Waiting> = Vec::new();
    WAITING.with(|w| {
        let mut w = w.borrow_mut();
        let mut i = 0;
        while i < w.len() {
            let answer = match w[i].reply.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Disconnected) => Some(json!({"ok": false, "error": "the app dropped the request"})),
                Err(TryRecvError::Empty) => None,
            };
            match answer {
                Some(v) => {
                    let waiting = w.remove(i);
                    *waiting.slot.borrow_mut() = Some(v);
                    done.push(waiting);
                }
                None => i += 1,
            }
        }
    });
    if done.is_empty() {
        return false;
    }
    LAST_ANSWERED.with(|t| t.set(crate::pump::now()));
    // Resolve outside the borrow: a resolved promise's continuation may queue another call.
    for w in done {
        let _ = w.resolve.call0(&wasm_bindgen::JsValue::UNDEFINED);
    }
    true
}

/// Calls still waiting for the app.
pub fn waiting() -> usize {
    WAITING.with(|w| w.borrow().len())
}

/// `app.health`: answered at once by the page API itself, so a host can tell a busy or stuck app
/// from a missing one. Times are epoch milliseconds (0 = never).
fn health() -> Value {
    let (frames, last_frame, ticks) = crate::pump::stats();
    json!({
        "now": crate::pump::now(),
        "lastAnsweredAt": LAST_ANSWERED.with(Cell::get),
        "waiting": waiting(),
        "frames": frames,
        "lastFrameAt": last_frame,
        "pumpTicks": ticks,
    })
}
