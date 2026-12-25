//! A C++ exception barrier for calls into `msftedit.dll`.
//!
//! The text services throw C++ exceptions of their own: `SafeInt`'s
//! `SafeIntException` when a size or position overflows (a client rectangle
//! far off the window's pixels, `CDisplaySL::PointFromTp` placing the caret),
//! and others from their OLE paths. In a RichEdit window, its window
//! procedure catches them; a windowless host makes the calls itself, and the
//! exception comes back through the host's frames.
//!
//! `std::panic::catch_unwind` does not stop one: on MSVC it intercepts every
//! C++ exception (Rust panics are C++ exceptions there) and, finding a
//! foreign one, aborts the process (`__rust_foreign_exception`, fast fail 7,
//! `STATUS_STACK_BUFFER_OVERRUN`), without the panic hook ever running. A C++
//! `catch (...)` stops it: [`guarded`] runs the call inside one
//! (`cxx_guard.cpp`), and the call fails instead of the process.
//!
//! The call runs in a Rust function of the `"C-unwind"` ABI, and calls the
//! services through `"system-unwind"` function pointers: a foreign exception
//! may unwind through frames of those ABIs (their destructors run). Nothing
//! between the services and the barrier may call `catch_unwind`, and the call
//! must not panic (a Rust panic caught by the barrier would be lost).

use std::ffi::c_void;

#[cfg(nsh_cxx_guard)]
unsafe extern "C" {
    /// `cxx_guard.cpp`: runs `body(context)`; 1 when a C++ exception left it.
    fn nsh_cxx_guard(body: unsafe extern "C-unwind" fn(*mut c_void), context: *mut c_void) -> i32;
}

/// The call [`guarded`] makes, and what it returned.
struct Call<F, R> {
    f: Option<F>,
    out: Option<R>,
}

/// Makes the call in `context` (a `Call<F, R>`).
unsafe extern "C-unwind" fn body<F: FnOnce() -> R, R>(context: *mut c_void) {
    // SAFETY: `guarded` passes its own `Call<F, R>`, alive for the call.
    let call = unsafe { &mut *context.cast::<Call<F, R>>() };
    if let Some(f) = call.f.take() {
        call.out = Some(f());
    }
}

/// Makes `f`, a call into `msftedit.dll` (`what` names it), behind a C++
/// `catch (...)`: what it returned, or `None` when a C++ exception left it
/// (logged). `f` must not panic.
pub(crate) fn guarded<R, F: FnOnce() -> R>(what: &str, f: F) -> Option<R> {
    let mut call = Call {
        f: Some(f),
        out: None,
    };
    let context = (&raw mut call).cast::<c_void>();
    #[cfg(nsh_cxx_guard)]
    // SAFETY: `body` takes the `Call` it is given, which lives on this frame
    // until the barrier returns.
    let thrown = unsafe { nsh_cxx_guard(body::<F, R>, context) } != 0;
    #[cfg(not(nsh_cxx_guard))]
    // SAFETY: as above, without the barrier (no MSVC C++ exception model).
    let thrown = {
        unsafe { body::<F, R>(context) };
        false
    };
    if thrown {
        log::error!("msftedit.dll threw a C++ exception out of {what}; the call failed");
    }
    call.out
}

#[cfg(all(test, nsh_cxx_guard))]
mod tests {
    use std::cell::Cell;

    use super::*;

    unsafe extern "C-unwind" {
        /// `cxx_guard.cpp`: throws a C++ exception.
        fn nsh_cxx_guard_test_throw();
    }

    /// A drop that runs while the exception unwinds through the call.
    struct Noted<'a>(&'a Cell<bool>);

    impl Drop for Noted<'_> {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    #[test]
    fn a_call_that_returns_gives_its_value() {
        assert_eq!(guarded("a sum", || 2 + 3), Some(5));
    }

    /// A C++ exception thrown under the call fails the call; the process goes
    /// on, and the Rust frames it unwound through were dropped.
    #[test]
    fn a_cxx_exception_fails_the_call_instead_of_the_process() {
        let dropped = Cell::new(false);
        let out = guarded("a throwing call", || {
            let _noted = Noted(&dropped);
            // SAFETY: a C++ function that throws, through the "C-unwind" ABI.
            unsafe { nsh_cxx_guard_test_throw() };
            1
        });
        assert_eq!(out, None);
        assert!(dropped.get(), "the frames the exception left were dropped");
        // And again: nothing was left half-done by the first.
        assert_eq!(guarded("after", || 4), Some(4));
    }
}

// Checked at test run time rather than `const { assert!(...) }` so
// non-Windows `cargo check --all-targets --target x86_64-pc-windows-msvc`
// still compiles when `cxx_guard.cpp` is skipped.
#[cfg(all(test, windows, target_env = "msvc"))]
#[test]
#[allow(clippy::assertions_on_constants)]
fn msvc_builds_enable_the_cxx_guard_barrier() {
    assert!(
        cfg!(nsh_cxx_guard),
        "Windows MSVC builds must compile cxx_guard.cpp and set nsh_cxx_guard"
    );
}
