//! GPU views: views whose box a renderer of the app's own draws with wgpu
//! ([`nsh_core::gpu`], `MountItem::GpuView`), on the surface's render
//! thread (`nsh_engine::gpu`), presented to a `TextureView` under the
//! view's children with no read-back.
//!
//! `encode.rs` tells Java which boxes are GPU views (`GPU_VIEW`) and hands
//! the renderer, its props and its animated prop names to the UI thread
//! with the animator's items ([`crate::animation::UiAnimation`] keeps the
//! [`Gpu`] of the `NshView`). Java's `Box` adds a `TextureView` as the
//! child under the others, clipped to the box's shape, and passes its
//! `Surface` once it is available (`Native.gpuWindow`), with its size in
//! pixels; the render thread makes a wgpu surface on that window, renders
//! into its buffers and presents them, and HWUI composes the newest one.
//! The main thread only sends commands: it never waits for the GPU, the
//! window or the renderer.
//!
//! A view renders only while it has a window. Android takes the window
//! away when it likes (the app went to the background, the view left its
//! window) and makes a new one when it shows again: Java lets go of the old
//! one (`onSurfaceTextureDestroyed`), the render thread drops the surface
//! made on it and then its reference to the window, and the new window
//! renders a frame at once. Frames only come on the `Choreographer` ticks
//! of the `NshView`, which stop while its window is not shown
//! (`NshView.requestFrames` parks them) and come back with it; each tick
//! asks Java which GPU views can be seen (`NshView.shadersInSight`), and a
//! view out of sight renders nothing until it shows again. The renderers'
//! events reach the views' `NativeEvent` listeners on the tick after them;
//! an event that comes after the last tick asks Java for one more
//! (`NshView.gpuReady`).

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use jni::{
    objects::{GlobalRef, JObject},
    signature::{Primitive, ReturnType},
};
use nsh_core::{
    JsonValue, NodeId,
    animation::{AnimatedPropValue, AnimationValue},
    geometry::{Points, size},
    gpu::GpuSource,
};
#[cfg(feature = "shader")]
use nsh_engine::shader::VulkanGuard;
use nsh_engine::{gpu::GpuViews, shader::PixelFormat};
use rustc_hash::FxHashMap;

use crate::{
    java::{java, with_env},
    shader::NativeWindow,
};

/// The GPU views of one `NshView`.
#[derive(Default)]
pub(crate) struct Gpu {
    /// Made with the first GPU view, which starts the render thread.
    views: Option<GpuViews>,
    /// The `NshView`, which a renderer's late events ask for a tick.
    nsh_view: Option<GlobalRef>,
    /// Each GPU view's animated prop names, by slot (`ComponentPropSlots`).
    slots: FxHashMap<NodeId, Vec<Arc<str>>>,
    /// The GPU views, to ask Java which can be seen.
    ids: Vec<i32>,
    /// Sizes and windows Java reported for a view before its renderer
    /// came: applied when it does.
    sizes: FxHashMap<NodeId, (i32, i32, f32)>,
    windows: FxHashMap<NodeId, NativeWindow>,
    /// Whether the `NshView` ticks for the views: while it does, the
    /// renderers' events wait for the next tick; else they ask for one.
    ticking: Arc<AtomicBool>,
    /// Shared Android Vulkan crash guard (`files/nsh/vulkan-guard.json`).
    #[cfg(feature = "shader")]
    vulkan_guard: Option<Arc<VulkanGuard>>,
}

impl Gpu {
    /// The `NshView` the views show in.
    pub(crate) fn set_view(&mut self, nsh_view: GlobalRef) {
        self.nsh_view = Some(nsh_view);
    }

    /// Sets the process-wide Android Vulkan crash guard before any device opens.
    #[cfg(feature = "shader")]
    pub(crate) fn set_vulkan_guard(&mut self, guard: Option<Arc<VulkanGuard>>) {
        self.vulkan_guard = guard;
    }

    /// Forgets every view (a new app runs): the render thread ends with
    /// its renderers, surfaces and windows. Java drops the textures itself
    /// (`Mounter.dropShaders`).
    pub(crate) fn clear(&mut self) {
        drop_off_thread(self.views.take());
        self.slots.clear();
        self.ids.clear();
        self.sizes.clear();
        self.windows.clear();
        self.ticking.store(false, Ordering::SeqCst);
    }

    fn views(&mut self) -> &mut GpuViews {
        let (nsh_view, ticking) = (&self.nsh_view, &self.ticking);
        #[cfg(feature = "shader")]
        let guard = self.vulkan_guard.clone();
        self.views.get_or_insert_with(|| {
            // RGBA as Android's bitmaps; frames go to windows, never read back.
            #[cfg(feature = "shader")]
            let views = GpuViews::new_with_vulkan_guard(PixelFormat::Rgba, guard);
            #[cfg(not(feature = "shader"))]
            let views = GpuViews::new(PixelFormat::Rgba);
            if let Some(nsh_view) = nsh_view.clone() {
                let ticking = ticking.clone();
                views.on_ready(move || {
                    // On the render thread or an external `GpuWaker` thread: a
                    // frame or events are ready. A tick to come collects them;
                    // with none to come, one is asked for. `tick` clears
                    // `ticking` before re-checking events and `wants_frame`, so
                    // none is left behind.
                    if !ticking.load(Ordering::SeqCst) {
                        gpu_ready(&nsh_view);
                    }
                });
            }
            views
        })
    }

    /// Whether view `id` is a GPU view.
    pub(crate) fn has(&self, id: NodeId) -> bool {
        self.views.as_ref().is_some_and(|v| v.has(id))
    }

    /// Mounts `source`'s renderer on view `id` (`MountItem::GpuView`;
    /// `None`: it draws nothing of its own).
    pub(crate) fn set(&mut self, id: NodeId, source: Option<GpuSource>) {
        let new = !self.has(id);
        self.views().set(id, source);
        if !new {
            return;
        }
        self.ids.push(id as i32);
        if let Some((width, height, density)) = self.sizes.remove(&id) {
            self.resized(id, width, height, density);
        }
        if let Some(window) = self.windows.remove(&id) {
            self.set_window(id, Some(window));
        }
    }

    /// Props of view `id`'s renderer changed; `false` when it is no GPU view
    /// (the props are a native component's).
    pub(crate) fn props(&mut self, id: NodeId, props: &[(Arc<str>, Option<JsonValue>)]) -> bool {
        if !self.has(id) {
            return false;
        }
        self.views().set_props(id, props);
        true
    }

    /// The names of view `id`'s props bound to animated values, by slot;
    /// `false` when it is no GPU view.
    pub(crate) fn slots(&mut self, id: NodeId, names: Vec<Arc<str>>) -> bool {
        if !self.has(id) {
            return false;
        }
        self.slots.insert(id, names);
        true
    }

    /// View `id`'s animated prop in `slot` moved to `value` (on the frames
    /// it changes, without JS); `false` when it is no GPU view.
    pub(crate) fn animated(&mut self, id: NodeId, slot: u16, value: AnimationValue) -> bool {
        let Some(views) = self.views.as_mut().filter(|v| v.has(id)) else {
            return false;
        };
        let Some(name) = self.slots.get(&id).and_then(|s| s.get(slot as usize)) else {
            return true;
        };
        let value = match value {
            // The animator's colors are `0xRRGGBBAA`, a renderer's `0xAARRGGBB`.
            AnimationValue::Color(rgba) => AnimatedPropValue::Color(rgba.rotate_right(8)),
            other => AnimatedPropValue::Number(f64::from(other.number())),
        };
        views.set_animated(id, name, value);
        true
    }

    /// View `id`'s texture is `width` × `height` pixels at `density` pixels
    /// per point: its frames are rendered at that size (Java may report it
    /// before the renderer comes).
    pub(crate) fn resized(&mut self, id: NodeId, width: i32, height: i32, density: f32) {
        if !self.has(id) {
            self.sizes.insert(id, (width, height, density));
            return;
        }
        let density = density.max(f32::MIN_POSITIVE);
        let points = |px: i32| Points(px.max(0) as f32 / density);
        self.views()
            .set_size(id, size(points(width), points(height)), density);
    }

    /// View `id`'s frames go to `window` (its `TextureView`'s), or to none.
    pub(crate) fn set_window(&mut self, id: NodeId, window: Option<NativeWindow>) {
        if !self.has(id) {
            // Before its renderer: kept for it. A window let go of goes.
            match window {
                Some(window) => {
                    self.windows.insert(id, window);
                }
                None => {
                    self.windows.remove(&id);
                }
            }
            return;
        }
        let window = window.map(|w| {
            let raw = w.as_ptr();
            (raw, Box::new(w) as Box<dyn std::any::Any + Send>)
        });
        // SAFETY: the `NativeWindow` given with the pointer holds a reference
        // to the window, released only when the render thread drops it,
        // after the surface made on the window.
        unsafe { self.views().show_on_window(id, window) };
    }

    /// View `id` is gone.
    pub(crate) fn delete(&mut self, id: NodeId) {
        self.sizes.remove(&id);
        self.windows.remove(&id);
        if !self.has(id) {
            return;
        }
        self.slots.remove(&id);
        self.ids.retain(|&v| v != id as i32);
        self.views().remove(id);
    }

    /// Whether the views want `Choreographer` frames: a frame due, one
    /// being cleared, or a view out of sight waiting to render once it
    /// shows again.
    pub(crate) fn wants_frame(&self) -> bool {
        self.views
            .as_ref()
            .is_some_and(|v| v.wants_frame() || v.due_out_of_sight())
    }

    /// One `Choreographer` frame: tells the views out of sight, asks the
    /// render thread for the frames due and takes the renderers' events
    /// into `events`; whether the views want another frame.
    pub(crate) fn tick(
        &mut self,
        nsh_view: &JObject<'_>,
        events: &mut Vec<(NodeId, Arc<str>, JsonValue)>,
    ) -> bool {
        let Some(views) = self.views.as_mut() else {
            return false;
        };
        let more = if views.wants_frame() || views.due_out_of_sight() {
            let hidden = crate::shader::out_of_sight(nsh_view, &self.ids);
            for &id in &self.ids {
                views.set_hidden(id as NodeId, hidden.contains(&(id as u32)));
            }
            // A frame presented to a window needs nothing here: HWUI
            // composes the window's newest buffer.
            views.tick(|_| {});
            views.wants_frame() || views.due_out_of_sight()
        } else {
            false
        };
        events.extend(views.take_events());
        self.ticking.store(more, Ordering::SeqCst);
        if !more {
            // Re-check after clearing `ticking` to close the Dekker window with
            // `on_ready` (from the render thread or an external `GpuWaker`).
            events.extend(views.take_events());
            if views.wants_frame() || views.due_out_of_sight() {
                self.ticking.store(true, Ordering::SeqCst);
                return true;
            }
        }
        more
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        drop_off_thread(self.views.take());
    }
}

/// Drops `views` on a thread of its own: dropping them waits for the render
/// thread to end, which may be waiting for a free buffer of a window whose
/// frames HWUI shows, so the UI thread never waits for it.
#[cfg(feature = "shader")]
fn drop_off_thread(views: Option<GpuViews>) {
    let Some(views) = views else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("nsh-gpu-views-end".into())
        .spawn(move || drop(views));
    if let Err(e) = spawned {
        // No thread: the views go here, which ends their render thread all
        // the same.
        log::warn!("GPU views: no thread to end them on ({e})");
    }
}

/// Without shaders the views are a stub that holds no thread to end.
#[cfg(not(feature = "shader"))]
fn drop_off_thread(_views: Option<GpuViews>) {}

/// `NshView.gpuReady()`, from the render thread: Java asks for a frame on
/// the UI thread.
fn gpu_ready(nsh_view: &GlobalRef) {
    with_env(|env| {
        // SAFETY: matches the signature checked in `java::init`.
        unsafe {
            env.call_method_unchecked(
                nsh_view.as_obj(),
                java().view_gpu_ready,
                ReturnType::Primitive(Primitive::Void),
                &[],
            )
        }
        .map(|_| ())
    });
}
