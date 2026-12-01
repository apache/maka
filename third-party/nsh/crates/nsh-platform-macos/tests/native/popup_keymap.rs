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

//! Scoped (`within`) key bindings on a focused input inside a non-activating
//! popup must fire even when the app is inactive and `NSApplication.keyWindow`
//! is unset, while still ignoring keys once focus leaves that input.
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use nsh_core::{
    desktop::{WindowAttributes, WindowKind},
    element::{desktop, input},
    keymap::When,
    prelude::*,
};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSTextView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};

static DOWN_COUNT: AtomicUsize = AtomicUsize::new(0);
static UP_COUNT: AtomicUsize = AtomicUsize::new(0);

fn content() -> impl IntoElement {
    let window = desktop::current_window();
    set_timeout(Duration::ZERO, move || window.focus());
    let field = element_ref();
    let opts = KeyOptions {
        when: When::Always,
        repeat: true,
        ..Default::default()
    };
    field.on_key_with("down", opts, |_| {
        DOWN_COUNT.fetch_add(1, Ordering::SeqCst);
    });
    field.on_key_with("up", opts, |_| {
        UP_COUNT.fetch_add(1, Ordering::SeqCst);
    });
    view().flex_1().child(
        input()
            .element_ref(&field)
            .value("Alpha")
            .auto_focus(true)
            .w(px(220.0))
            .h(px(40.0)),
    )
}

#[component]
#[allow(clippy::field_reassign_with_default)]
fn Opener() -> impl IntoElement {
    let mut attributes = WindowAttributes::default();
    attributes.activate = Some(false);
    attributes.close_on_blur = Some(false);
    view().flex_1().child(
        desktop::window()
            .id("popup-keymap-probe")
            .title("NSH Popup Keymap probe")
            .kind(WindowKind::Popup)
            .attributes(attributes)
            .open(true)
            .content(content),
    )
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(3);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn send_key(app: &NSApplication, window: &NSWindow, key_code: u16, ch: &str) {
    let characters = NSString::from_str(ch);
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown, NSPoint::ZERO, NSEventModifierFlags::empty(),
        0.0, window.windowNumber(), None, &characters, &characters, false, key_code,
    ).unwrap();
    app.sendEvent(&event);
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    // Accessory (non-Prohibited) app that is deactivated: mirrors an inactive
    // desktop app whose non-activating Quick Tools popup receives key events.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    DOWN_COUNT.store(0, Ordering::SeqCst);
    UP_COUNT.store(0, Ordering::SeqCst);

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
            w.title().to_string() == "NSH Popup Keymap probe"
                && w.isVisible()
                && w.firstResponder()
                    .is_some_and(|r| r.downcast_ref::<NSTextView>().is_some())
        });
        popup.is_some()
    });
    let popup = popup.unwrap();
    let responder = popup.firstResponder().unwrap();
    app.deactivate();
    until("app becomes inactive without an AppKit keyWindow", || {
        !app.isActive() && app.keyWindow().is_none()
    });

    send_key(&app, &popup, 125, "\u{f701}");
    until("scoped Down binding fires in non-activating popup", || {
        DOWN_COUNT.load(Ordering::SeqCst) == 1
    });
    send_key(&app, &popup, 126, "\u{f700}");
    until("scoped Up binding fires in non-activating popup", || {
        UP_COUNT.load(Ordering::SeqCst) == 1
    });
    assert_eq!(popup.firstResponder().as_deref(), Some(&*responder));

    // Once focus leaves the input, its `within` bindings must not fire.
    let content_view = popup.contentView().unwrap();
    assert!(popup.makeFirstResponder(Some(&content_view)));
    send_key(&app, &popup, 125, "\u{f701}");
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.1));
    assert_eq!(DOWN_COUNT.load(Ordering::SeqCst), 1);

    surface.stop();
    main.close();
    println!("popup keymap: scoped Up/Down follow event window and respect input scope");
}
