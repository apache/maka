//! What a `TextView` asks of the formula typesetter ([`super::math`]).
//!
//! The native runtimes call it directly. The web runtime keeps it and the
//! KaTeX fonts out of what every page downloads: its code is a side module
//! with a gate of its own, and the first formula asks the page for both
//! (`nsh_core::runtime_data`, name `math`). Until they arrive the formula
//! shows as its TeX, and the rows that have one are made again after.

use nsh_core::prelude::*;

/// Whether formulas can be typeset now. Where they load later, a call that
/// finds them missing starts loading and sets `loaded` when that is over
/// (reading it here makes the caller's row again then).
#[cfg(all(feature = "math", target_arch = "wasm32"))]
pub(super) fn ready(loaded: Signal<bool>) -> bool {
    use std::sync::Arc;

    if ENGINE.get().is_some() && FONTS.get().is_some() {
        return true;
    }
    loaded.get();
    spawn(async move {
        // The page runs the gate before it hands over the fonts.
        if let Some(fonts) = nsh_core::runtime_data::load("math").await {
            let _ = FONTS.set(Arc::clone(&fonts));
        }
        loaded.set(true);
    });
    false
}

#[cfg(not(all(feature = "math", target_arch = "wasm32")))]
pub(super) fn ready(_loaded: Signal<bool>) -> bool {
    true
}

#[cfg(all(feature = "math", target_arch = "wasm32"))]
type Engine = fn(&str, bool) -> Option<AnyElement>;

#[cfg(all(feature = "math", target_arch = "wasm32"))]
type SvgEngine = fn(&str, bool, f32) -> Option<String>;

#[cfg(all(feature = "math", target_arch = "wasm32"))]
static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();

#[cfg(all(feature = "math", target_arch = "wasm32"))]
static SVG_ENGINE: std::sync::OnceLock<SvgEngine> = std::sync::OnceLock::new();

#[cfg(all(feature = "math", target_arch = "wasm32"))]
static CAN_TYPESET: std::sync::OnceLock<fn(&str, bool) -> bool> = std::sync::OnceLock::new();

#[cfg(all(feature = "math", target_arch = "wasm32"))]
static CACHED_CAN_TYPESET: std::sync::OnceLock<fn(&str, bool) -> Option<bool>> =
    std::sync::OnceLock::new();

#[cfg(all(feature = "math", target_arch = "wasm32"))]
static FONTS: std::sync::OnceLock<std::sync::Arc<[u8]>> = std::sync::OnceLock::new();

/// The gate's work ([`super::install_math`]).
#[cfg(all(feature = "math", target_arch = "wasm32"))]
pub fn install() {
    let _ = ENGINE.set(super::math::formula);
    let _ = SVG_ENGINE.set(super::math::render_svg);
    let _ = CAN_TYPESET.set(super::math::can_typeset);
    let _ = CACHED_CAN_TYPESET.set(super::math::cached_can_typeset);
}

/// The KaTeX fonts' pack the page handed over.
#[cfg(all(feature = "math", target_arch = "wasm32"))]
pub(super) fn fonts() -> &'static [u8] {
    FONTS.get().map_or(&[], |fonts| &fonts[..])
}

/// Cached result of [`can_typeset`] without invoking RaTeX on a miss.
pub(super) fn cached_can_typeset(tex: &str, display: bool) -> Option<bool> {
    #[cfg(all(feature = "math", target_arch = "wasm32"))]
    return FONTS
        .get()
        .is_some()
        .then(|| CACHED_CAN_TYPESET.get().and_then(|f| f(tex, display)))
        .flatten();
    #[cfg(all(feature = "math", not(target_arch = "wasm32")))]
    return super::math::cached_can_typeset(tex, display);
    #[cfg(not(feature = "math"))]
    {
        let _ = (tex, display);
        None
    }
}

/// Whether `tex` can be typeset by the built-in formula engine right now.
/// Returns `None` when the `math` feature is off or not yet loaded on web.
pub(super) fn can_typeset(tex: &str, display: bool) -> Option<bool> {
    #[cfg(all(feature = "math", target_arch = "wasm32"))]
    return FONTS
        .get()
        .is_some()
        .then(|| CAN_TYPESET.get().map(|f| f(tex, display)))
        .flatten();
    #[cfg(all(feature = "math", not(target_arch = "wasm32")))]
    return Some(super::math::can_typeset(tex, display));
    #[cfg(not(feature = "math"))]
    {
        let _ = (tex, display);
        None
    }
}

/// `tex` typeset at the surrounding text's font size; `None` for TeX that
/// cannot be read or while the typesetter is not there.
pub(super) fn formula(tex: &str, display: bool) -> Option<AnyElement> {
    #[cfg(all(feature = "math", target_arch = "wasm32"))]
    return ENGINE.get()?(tex, display);
    #[cfg(all(feature = "math", not(target_arch = "wasm32")))]
    return super::math::formula(tex, display);
    #[cfg(not(feature = "math"))]
    {
        let _ = (tex, display);
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            log::warn!("formulas show as TeX: nsh-base was built without the feature `math`")
        });
        None
    }
}

/// Awaits math typesetter and font readiness (on Web WASM loads the `math`
/// runtime data pack; on native returns immediately).
pub(super) async fn ensure_ready() -> bool {
    #[cfg(all(feature = "math", target_arch = "wasm32"))]
    {
        if FONTS.get().is_none()
            && let Some(fonts) = nsh_core::runtime_data::load("math").await
        {
            let _ = FONTS.set(std::sync::Arc::clone(&fonts));
        }
        SVG_ENGINE.get().is_some() && !fonts().is_empty()
    }
    #[cfg(all(feature = "math", not(target_arch = "wasm32")))]
    {
        true
    }
    #[cfg(not(feature = "math"))]
    {
        false
    }
}

/// `tex` typeset into a standalone SVG at `size` points per em.
pub(super) fn render_svg(tex: &str, display: bool, size: f32) -> Option<String> {
    #[cfg(all(feature = "math", target_arch = "wasm32"))]
    {
        if fonts().is_empty() {
            return None;
        }
        SVG_ENGINE.get()?(tex, display, size)
    }
    #[cfg(all(feature = "math", not(target_arch = "wasm32")))]
    return super::math::render_svg(tex, display, size);
    #[cfg(not(feature = "math"))]
    {
        let _ = (tex, display, size);
        None
    }
}
