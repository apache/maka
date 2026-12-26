//! Whether windows can show, for tests that need one on screen.

use objc2_core_graphics::{CGDirectDisplayID, CGMainDisplayID};

unsafe extern "C" {
    /// CoreGraphics' own; the binding wants `objc2-core-graphics`' `libc`.
    fn CGDisplayIsAsleep(display: CGDirectDisplayID) -> u32;
}

/// Whether the display is off. No window shows on it then: AppKit holds
/// back drawing and display links, and hit tests find nothing.
pub(crate) fn asleep() -> bool {
    // SAFETY: a plain query of the main display.
    unsafe { CGDisplayIsAsleep(CGMainDisplayID()) != 0 }
}
