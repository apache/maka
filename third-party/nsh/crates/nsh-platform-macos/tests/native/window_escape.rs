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

//! Escape travels through AppKit's real field editor/text view. A popup
//! closes on the first unused Escape, after composition, bindings and modals.
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    ModalAnimation,
    desktop::{WindowAttributes, WindowKind},
    element::{desktop, input, modal},
    keymap::When,
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly, msg_send},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSTextInputClient, NSTextView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRange, NSRect, NSRunLoop, NSSize, NSString},
};

static CASE: AtomicUsize = AtomicUsize::new(0);
static HANDLED: AtomicUsize = AtomicUsize::new(0);
const EMPTY: usize = 0;
const TEXT: usize = 1;
const SELECTION: usize = 2;
const MULTILINE: usize = 3;
const COMPOSITION: usize = 4;
const NO_CLOSE: usize = 5;
const MODAL: usize = 6;
const BINDING: usize = 7;

fn content() -> impl IntoElement {
    let case = CASE.load(Ordering::SeqCst);
    let window = desktop::current_window();
    set_timeout(Duration::ZERO, move || window.focus());
    if case == BINDING {
        on_key_with(
            "escape",
            KeyOptions {
                when: When::Always,
                ..Default::default()
            },
            |_| {
                HANDLED.fetch_add(1, Ordering::SeqCst);
            },
        );
    }
    let field = || {
        input()
            .value(if case == EMPTY { "" } else { "Search text" })
            .multiline(case == MULTILINE)
            .auto_focus(true)
            .w(px(220.0))
            .h(px(40.0))
    };
    if case == MODAL {
        view()
            .flex_1()
            .child(
                modal()
                    .animation(ModalAnimation::None)
                    .on_close(|| {
                        HANDLED.fetch_add(1, Ordering::SeqCst);
                    })
                    .child(field()),
            )
            .into_element()
    } else {
        view().flex_1().child(field()).into_element()
    }
}

#[component]
#[allow(clippy::field_reassign_with_default)]
fn Opener() -> impl IntoElement {
    let mut attributes = WindowAttributes::default();
    attributes.activate = Some(false);
    attributes.close_on_escape = Some(CASE.load(Ordering::SeqCst) != NO_CLOSE);
    attributes.close_on_blur = Some(false);
    view().flex_1().child(
        desktop::window()
            .id("escape-probe")
            .title("NSH Escape probe")
            .kind(WindowKind::Popup)
            .attributes(attributes)
            .open(true)
            .content(content),
    )
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn escape(app: &NSApplication, window: &NSWindow) {
    let characters = NSString::from_str("\u{1b}");
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, NSPoint::ZERO, NSEventModifierFlags::empty(),
        0.0, window.windowNumber(), None, &characters, &characters, false, 53,
    ).unwrap();
    app.sendEvent(&event);
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    for (case, name) in [
        (EMPTY, "empty input"),
        (TEXT, "nonempty input"),
        (SELECTION, "selected input text"),
        (MULTILINE, "multiline input"),
        (COMPOSITION, "composition takes the first Escape"),
        (NO_CLOSE, "closeOnEscape=false"),
        (MODAL, "inner modal takes Escape"),
        (BINDING, "custom binding takes Escape"),
    ] {
        CASE.store(case, Ordering::SeqCst);
        HANDLED.store(0, Ordering::SeqCst);
        // SAFETY: created on the main thread and retained until after close.
        let main = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(320.0, 240.0)),
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        let surface = platform::AppView::new(mtm, platform::AppOptions::default());
        main.setContentView(Some(&surface.view()));
        surface.load(platform::App::Rust(platform::Root::of::<Opener>()));
        main.orderFrontRegardless();
        let mut popup = None;
        until("popup has a native text editor", || {
            popup = app.windows().iter().find(|w| {
                w.title().to_string() == "NSH Escape probe"
                    && w.isVisible()
                    && w.firstResponder()
                        .is_some_and(|r| r.downcast_ref::<NSTextView>().is_some())
            });
            popup.is_some()
        });
        let popup = popup.unwrap();
        let responder = popup.firstResponder().unwrap();
        let editor = responder.downcast_ref::<NSTextView>().unwrap();
        if case == SELECTION {
            editor.setSelectedRange(NSRange::new(0, editor.string().length()));
        } else {
            editor.setSelectedRange(NSRange::new(editor.string().length(), 0));
        }
        if case == COMPOSITION {
            let marked = NSString::from_str("拼");
            // SAFETY: NSTextInputClient's marked-text API, as used by an IME.
            let _: () = unsafe {
                msg_send![editor, setMarkedText: &*marked, selectedRange: NSRange::new(1, 0), replacementRange: NSRange::new(isize::MAX as usize, 0)]
            };
            assert!(editor.hasMarkedText());
        }
        escape(&app, &popup);
        match case {
            COMPOSITION => {
                until("composition cancelled", || !editor.hasMarkedText());
                assert!(popup.isVisible(), "composition Escape must keep the popup");
                assert_eq!(popup.firstResponder().as_deref(), Some(&*responder));
                escape(&app, &popup);
                until("next Escape closes popup", || !popup.isVisible());
            }
            NO_CLOSE => {
                until("ordinary Escape leaves the field", || {
                    popup.firstResponder().as_deref() != Some(&*responder)
                });
                assert!(
                    popup.isVisible(),
                    "closeOnEscape=false must keep the window"
                );
            }
            MODAL | BINDING => {
                until("inner handler receives Escape", || {
                    HANDLED.load(Ordering::SeqCst) == 1
                });
                assert!(popup.isVisible(), "inner handler must keep the outer popup");
            }
            _ => until("first Escape closes focused popup", || !popup.isVisible()),
        }
        surface.stop();
        main.close();
        println!("window Escape: {name} passed");
    }
}
