//! Answers `window.soundcraft` and runs analysis jobs while no frames are drawn.
//!
//! eframe runs the app from `requestAnimationFrame`, which browsers stop for a background tab and
//! for a hidden or off-screen `<iframe>` (how The Hub keeps an agent's Studio open). Timers there
//! are throttled to once a second, then once a minute. So a request or a running job instead
//! schedules a MessageChannel task (not throttled), which runs the frame's request, host-file and
//! job steps on the same shell without painting, one job slice per task. Frames, when they run,
//! do the same work first; the queue is drained once, so nothing is handled twice.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;

use crate::web::WebShell;

/// A frame this recent means frames are running: they will do the work.
const FRAMES_RUNNING_MS: f64 = 50.0;

struct Pump {
    shell: Weak<RefCell<WebShell>>,
    ctx: egui::Context,
    port: web_sys::MessagePort,
    /// Keeps the receiving port's handler alive.
    _on_message: Closure<dyn FnMut(web_sys::MessageEvent)>,
    _receiver: web_sys::MessagePort,
}

thread_local! {
    static PUMP: RefCell<Option<Pump>> = const { RefCell::new(None) };
    static SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static LAST_FRAME: Cell<f64> = const { Cell::new(0.0) };
    static FRAMES: Cell<u64> = const { Cell::new(0) };
    static TICKS: Cell<u64> = const { Cell::new(0) };
}

pub fn now() -> f64 {
    js_sys::Date::now()
}

/// Called by the shell at the start of every frame.
pub fn frame_ran() {
    LAST_FRAME.with(|f| f.set(now()));
    FRAMES.with(|f| f.set(f.get() + 1));
}

/// (frames drawn, epoch ms of the last frame, pump ticks run).
pub fn stats() -> (u64, f64, u64) {
    (FRAMES.with(Cell::get), LAST_FRAME.with(Cell::get), TICKS.with(Cell::get))
}

pub fn install(shell: &Rc<RefCell<WebShell>>, ctx: egui::Context) {
    let Ok(channel) = web_sys::MessageChannel::new() else {
        log::warn!("no MessageChannel: page requests are answered only while frames run");
        return;
    };
    let on_message = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(|_| tick());
    channel.port1().set_onmessage(Some(on_message.as_ref().unchecked_ref()));
    let pump = Pump { shell: Rc::downgrade(shell), ctx, port: channel.port2(), _on_message: on_message, _receiver: channel.port1() };
    PUMP.with(|p| *p.borrow_mut() = Some(pump));
}

/// Asks for a tick soon (a request arrived, a host file came in, or a job has more to do).
pub fn kick() {
    if SCHEDULED.with(|s| s.replace(true)) {
        return;
    }
    let posted = PUMP.with(|p| p.borrow().as_ref().is_some_and(|p| p.port.post_message(&wasm_bindgen::JsValue::NULL).is_ok()));
    if !posted {
        SCHEDULED.with(|s| s.set(false));
    }
}

fn tick() {
    SCHEDULED.with(|s| s.set(false));
    let Some((shell, ctx)) = PUMP.with(|p| p.borrow().as_ref().and_then(|p| Some((p.shell.upgrade()?, p.ctx.clone())))) else { return };
    // A frame is never running here (one thread, and a frame is one task), but don't fight a borrow.
    let Ok(mut shell) = shell.try_borrow_mut() else {
        kick();
        return;
    };
    TICKS.with(|t| t.set(t.get() + 1));
    let frames_running = now() - LAST_FRAME.with(Cell::get) < FRAMES_RUNNING_MS;
    let more = shell.headless_tick(&ctx, !frames_running);
    drop(shell);
    let settled = crate::api::settle();
    ctx.request_repaint();
    if (more || (settled && crate::api::waiting() > 0)) && !frames_running {
        kick();
    } else if more {
        // Frames are running and step the job; check back in case they stop.
        let again = Closure::once_into_js(kick);
        let _ = web_sys::window().map(|w| w.set_timeout_with_callback_and_timeout_and_arguments_0(again.unchecked_ref(), 200));
    }
}
