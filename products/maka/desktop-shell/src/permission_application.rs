/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

//! The permission application's trusted-path icon and file drag source.

use nsh_engine::JsonValue;
use nsh_platform_macos::{
    ComponentContext, Components, NativeComponent,
    objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, ProtocolObject},
    },
    objc2_app_kit::{
        NSCompositingOperation, NSCursor, NSDragOperation, NSDraggingContext, NSDraggingItem,
        NSDraggingSession, NSDraggingSource, NSEvent, NSImage, NSResponder, NSView, NSWorkspace,
        NSWorkspaceDidActivateApplicationNotification,
    },
    objc2_foundation::{
        NSArray, NSDictionary, NSNotification, NSObject, NSObjectProtocol, NSOperationQueue,
        NSPoint, NSRect, NSSize, NSString, NSURL,
    },
};
use std::{cell::Cell, path::Path, rc::Rc};

// AppKit's IconServices cache can keep serving the old placeholder icon for a
// replaced helper bundle at the same path; reading the declared `.icns` file
// directly bypasses that stale cache while preserving Workspace fallback for
// bundles whose icons live in asset catalogs.
fn bundle_icon(application: &Path) -> Option<Retained<NSImage>> {
    let plist_path = application.join("Contents/Info.plist");
    let plist_url = NSURL::fileURLWithPath(&NSString::from_str(plist_path.to_str()?));
    // SAFETY: Property-list dictionaries always use NSString keys; AnyObject
    // accepts any plist value object, and the looked-up entry is checked via downcast.
    let info = unsafe {
        NSDictionary::<NSString, AnyObject>::dictionaryWithContentsOfURL_error(&plist_url)
    }
    .ok()?;
    let key = NSString::from_str("CFBundleIconFile");
    let icon_name = info
        .objectForKey(&key)?
        .downcast::<NSString>()
        .ok()?
        .to_string();
    let icon_name = icon_name.trim();
    if icon_name.is_empty() {
        return None;
    }
    let mut components = Path::new(icon_name).components();
    let std::path::Component::Normal(name) = components.next()? else {
        return None;
    };
    if components.next().is_some() {
        return None;
    }
    let resources = application.join("Contents/Resources");
    let direct = resources.join(name);
    let icon_path = if direct.is_file() {
        direct
    } else {
        resources.join(format!("{}.icns", name.to_string_lossy()))
    };
    let icon_path = NSString::from_str(icon_path.to_str()?);
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &icon_path)?;
    let size = image.size();
    (image.isValid() && size.width > 0.0 && size.height > 0.0).then_some(image)
}

/// The caller supplies the verified Host application; UI props cannot choose it.
pub(crate) fn register(
    components: &Components,
    mtm: MainThreadMarker,
    application: &Path,
    setup: bool,
    alive: Rc<dyn Fn() -> bool>,
) -> Result<(), String> {
    let path = application
        .to_str()
        .ok_or("the permission application's path is not valid UTF-8")?;
    let path = NSString::from_str(path);
    let icon = bundle_icon(application)
        .unwrap_or_else(|| NSWorkspace::sharedWorkspace().iconForFile(&path));
    let url = NSURL::fileURLWithPath(&path);
    components.register(
        "maka.permissionApplication",
        Rc::new(move |ctx| {
            let icon = ApplicationIcon::new(mtm, icon.clone(), url.clone(), alive.clone(), ctx);
            let activations = setup.then(|| observe_settings(&icon));
            Box::new(ApplicationComponent { icon, activations })
        }),
    );
    Ok(())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DragPhase {
    #[default]
    Idle,
    Armed,
    Active,
}

#[derive(Default)]
struct DragGesture {
    phase: Cell<DragPhase>,
}

impl DragGesture {
    fn press(&self) {
        if self.phase.get() == DragPhase::Idle {
            self.phase.set(DragPhase::Armed);
        }
    }

    fn begin(&self) -> bool {
        if self.phase.get() != DragPhase::Armed {
            return false;
        }
        // AppKit owns the session. Claim this gesture before calling into it:
        // its tracking loop may deliver more events before the call returns.
        self.phase.set(DragPhase::Active);
        true
    }

    fn release(&self) {
        if self.phase.get() == DragPhase::Armed {
            self.phase.set(DragPhase::Idle);
        }
    }

    fn end(&self) {
        self.phase.set(DragPhase::Idle);
    }
}

fn file_drag_operations(context: NSDraggingContext, active: bool) -> NSDragOperation {
    if active && context == NSDraggingContext::OutsideApplication {
        NSDragOperation::Copy | NSDragOperation::Link | NSDragOperation::Generic
    } else {
        NSDragOperation::None
    }
}

struct IconState {
    icon: Retained<NSImage>,
    url: Retained<NSURL>,
    alive: Rc<dyn Fn() -> bool>,
    gesture: DragGesture,
    context: ComponentContext,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MakaPermissionApplicationIcon"]
    #[ivars = IconState]
    struct ApplicationIcon;
    unsafe impl NSObjectProtocol for ApplicationIcon {}
    unsafe impl NSDraggingSource for ApplicationIcon {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn drag_operations(&self, _session: &NSDraggingSession, context: NSDraggingContext) -> NSDragOperation {
            file_drag_operations(context, (self.ivars().alive)())
        }
        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn drag_ended(&self, _session: &NSDraggingSession, _point: NSPoint, _operation: NSDragOperation) {
            self.ivars().gesture.end();
        }
    }
    impl ApplicationIcon {
        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: invoke the superclass hook on the attached AppKit view.
            unsafe { let _: () = msg_send![super(self), viewDidMoveToWindow]; }
            if let Some(window) = self.window()
                && window.level() == objc2_app_kit::NSNormalWindowLevel
            {
                crate::permission_window::place_guide(&window, false);
            }
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.ivars().icon.drawInRect_fromRect_operation_fraction(
                self.icon_rect(), NSRect::ZERO, NSCompositingOperation::SourceOver, 1.0);
        }
        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::openHandCursor());
        }
        #[unsafe(method(mouseDownCanMoveWindow))]
        fn mouse_down_can_move_window(&self) -> bool { false }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            (self.ivars().alive)()
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if (self.ivars().alive)() { self.ivars().gesture.press(); }
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) { self.ivars().gesture.release(); }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if !(self.ivars().alive)() || !self.ivars().gesture.begin() { return; }
            let writer = ProtocolObject::from_ref(&*self.ivars().url);
            let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), writer);
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            let preview = NSRect::new(NSPoint::new(point.x - 32., point.y - 32.), NSSize::new(64., 64.));
            // SAFETY: contents is an NSImage, one of AppKit's supported drag images.
            unsafe { item.setDraggingFrame_contents(preview, Some(&self.ivars().icon)); }
            let items = NSArray::from_retained_slice(&[item]);
            let source: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(self);
            // SAFETY: NSView's selector with a live event and initialized items/source.
            // AppKit has returned nil on this boundary in practice, despite the
            // SDK's nonnull annotation; do not use its panicking generated binding.
            let session: Option<Retained<NSDraggingSession>> = unsafe {
                msg_send![self, beginDraggingSessionWithItems: &*items, event: event, source: source]
            };
            if let Some(session) = session {
                session.setAnimatesToStartingPositionsOnCancelOrFail(true);
                self.ivars().context.emit("dragStart", JsonValue::Null);
            } else {
                self.ivars().gesture.end();
                let message = "AppKit did not begin the application-file drag (returned no NSDraggingSession)";
                eprintln!("maka-desktop-shell: {message}");
                self.ivars().context.emit("dragError", serde_json::json!({"message": message}));
            }
        }
    }
);

impl ApplicationIcon {
    fn new(
        mtm: MainThreadMarker,
        icon: Retained<NSImage>,
        url: Retained<NSURL>,
        alive: Rc<dyn Fn() -> bool>,
        context: ComponentContext,
    ) -> Retained<Self> {
        let allocated = Self::alloc(mtm).set_ivars(IconState {
            icon,
            url,
            alive,
            context,
            gesture: DragGesture::default(),
        });
        // SAFETY: NSView's designated initializer, with all subclass ivars initialized.
        let view: Retained<Self> =
            unsafe { msg_send![super(allocated), initWithFrame: NSRect::ZERO] };
        view
    }
    fn icon_rect(&self) -> NSRect {
        let bounds = self.bounds();
        let side = bounds.size.width.min(bounds.size.height).min(48.0);
        NSRect::new(
            NSPoint::new(
                bounds.origin.x + ((bounds.size.width - side) / 2.0).min(10.),
                (bounds.size.height - side) / 2.0,
            ),
            NSSize::new(side, side),
        )
    }
}

struct ApplicationComponent {
    icon: Retained<ApplicationIcon>,
    activations: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

fn observe_settings(
    icon: &Retained<ApplicationIcon>,
) -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let icon = Retained::clone(icon);
    let block = block2::RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
        if let Some(window) = icon.window() {
            crate::permission_window::place_guide(&window, false);
        }
    });
    // SAFETY: view access is confined to the main queue. The component removes
    // this observer before releasing its view.
    unsafe {
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            )
    }
}

impl Drop for ApplicationComponent {
    fn drop(&mut self) {
        if let Some(observer) = &self.activations {
            // SAFETY: this token belongs to the shared workspace notification center.
            unsafe {
                NSWorkspace::sharedWorkspace()
                    .notificationCenter()
                    .removeObserver(observer.as_ref());
            }
        }
    }
}

impl NativeComponent for ApplicationComponent {
    fn view(&self) -> Retained<NSView> {
        Retained::into_super(self.icon.clone())
    }
    fn set_prop(&mut self, _name: &str, _value: Option<&JsonValue>) {}
}
