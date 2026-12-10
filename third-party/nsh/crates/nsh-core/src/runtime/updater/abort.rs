//! An `AbortSignal` a JS caller passes in an options object
//! (`downloadUpdate(onProgress, { signal })`), seen from Rust: whether it
//! aborted, readable from any thread, and a future that settles when it
//! does. NSH's JS runtime gives `AbortSignal` (`nsh-js`'s `web::event`);
//! this side only reads `aborted` and listens for `abort`, as `fetch` does.

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

use crate::element::{JsHost, JsIn, JsOwned, JsValue, PropError, TsTypes};

#[derive(Default)]
struct State {
    aborted: AtomicBool,
    wakers: Mutex<Vec<Waker>>,
}

/// A JS `AbortSignal`, or a Rust-side one that never aborts unless
/// [`AbortSignal::abort`] is called.
#[derive(Clone, Default)]
pub(crate) struct AbortSignal(Arc<State>);

impl fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AbortSignal")
            .field("aborted", &self.aborted())
            .finish()
    }
}

impl AbortSignal {
    /// Whether it aborted.
    pub(crate) fn aborted(&self) -> bool {
        self.0.aborted.load(Ordering::Acquire)
    }

    /// Aborts it, waking what waits on [`AbortSignal::wait`].
    pub(crate) fn abort(&self) {
        if !self.0.aborted.swap(true, Ordering::AcqRel) {
            let wakers =
                std::mem::take(&mut *self.0.wakers.lock().unwrap_or_else(|e| e.into_inner()));
            for waker in wakers {
                waker.wake();
            }
        }
    }

    /// Settles once it aborted (at once when it already has).
    #[cfg_attr(
        any(target_arch = "wasm32", not(feature = "updater")),
        allow(dead_code)
    )]
    pub(crate) fn wait(&self) -> impl Future<Output = ()> + use<> {
        Aborted(self.0.clone())
    }
}

#[cfg_attr(
    any(target_arch = "wasm32", not(feature = "updater")),
    allow(dead_code)
)]
struct Aborted(Arc<State>);

impl Future for Aborted {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0.aborted.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        let mut wakers = self.0.wakers.lock().unwrap_or_else(|e| e.into_inner());
        // Checked again under the lock `abort` takes, so a wake is not lost.
        if self.0.aborted.load(Ordering::Acquire) {
            return Poll::Ready(());
        }
        if !wakers.iter().any(|w| w.will_wake(cx.waker())) {
            wakers.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

impl JsValue for AbortSignal {
    fn ts_type(_types: &mut TsTypes) -> String {
        "AbortSignal".into()
    }

    /// Reads `aborted` and adds a one-time `abort` listener. A host that
    /// cannot call methods (no updater runs there) gets only `aborted`.
    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        let aborted = value.field("aborted")?;
        let Some(aborted) = aborted.get().as_bool() else {
            return Err(value.expected("an AbortSignal"));
        };
        let signal = AbortSignal::default();
        if aborted {
            signal.abort();
            return Ok(signal);
        }
        let host = value.host();
        let listener = {
            let signal = signal.clone();
            host.new_function(Box::new(move || signal.abort()))
        };
        let Ok(listener) = listener else {
            return Ok(signal);
        };
        let listener = JsOwned::new(host, listener);
        let listened = listen(host, value, listener.get());
        if listened.is_err() && value.field("addEventListener")?.get().is_nullish() {
            return Err(value.expected("an AbortSignal"));
        }
        Ok(signal)
    }

    fn to_js<'a>(&self, _host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Err(PropError("an AbortSignal does not cross back to JS".into()))
    }
}

/// `signal.addEventListener("abort", listener, { once: true })`.
fn listen(host: &dyn JsHost, signal: JsIn<'_>, listener: JsIn<'_>) -> Result<(), PropError> {
    let event = JsOwned::new(host, host.new_string("abort")?);
    let options = JsOwned::new(host, host.new_object()?);
    host.set_field(options.get().raw(), "once", host.new_bool(true))?;
    signal
        .invoke("addEventListener", &[event.get(), listener, options.get()])
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_settles_on_abort_and_after_it() {
        let signal = AbortSignal::default();
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut wait = std::pin::pin!(signal.wait());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        signal.abort();
        assert!(signal.aborted());
        assert!(wait.as_mut().poll(&mut cx).is_ready());
        assert!(std::pin::pin!(signal.wait()).poll(&mut cx).is_ready());
    }
}
