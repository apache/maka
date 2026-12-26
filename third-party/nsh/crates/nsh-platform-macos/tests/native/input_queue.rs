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

//! Buffered keys survive a popup input replacement, an in-place placeholder
//! update keeps editing active, and an abandoned autofocus releases held keys.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nsh_engine::{App, Bundle, EngineConfig, Policy};
use nsh_platform_macos::{
    self as platform,
    objc2::{MainThreadMarker, MainThreadOnly},
    objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
        NSEventModifierFlags, NSEventType, NSTextView, NSWindow, NSWindowStyleMask,
    },
    objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString},
};
use serde_json::json;

pub(super) fn run() {
    const SOURCE: &str = r#"
        import { View, effect, host, keymap, mount, signal } from "nsh";
        import { Input } from "nsh/base";
        import { Window } from "nsh/desktop";
        function App() {
            const page = signal(0);
            const hint = signal("First hint");
            const text = signal("");
            keymap.bind("f6", () => {
                hint.set("Updated hint");
                text.set("");
            }, {when: "always"});
            keymap.bind("down", () => host.post("report", ["fallback-down", page()]),
                {when: "notEditing"});
            const launcher = Window.open(() => <View style={{flex: 1}}>
                <Each of={[page()]} key={value => value}>
                    {() => {
                        const inputFocused = signal(false);
                        effect(() => {
                            if (inputFocused()) {
                                return keymap.bind("down", () => host.post("report", ["down", page()]),
                                    {when: "always"});
                            }
                        });
                        return <View style={{pointerEvents: page() === 2 ? "none" : "auto"}}>
                            <Input autoFocus submitBehavior="submit"
                                placeholder={hint()}
                                value={text()}
                                style={{height: 36}}
                                onFocus={() => {
                                    inputFocused.set(true);
                                    host.post("report", ["focused", page()]);
                                }}
                                onBlur={() => inputFocused.set(false)}
                                onChange={({value}) => {
                                    text.set(value);
                                    host.post("report", ["typed", page(), value]);
                                }}
                                onSubmit={() => {
                                    text.set("");
                                    page.set(page() + 1);
                                }} />
                        </View>;
                    }}
                </Each>
            </View>, {
                id: "queue-probe", title: "NSH queued input probe", kind: "popup", activate: false,
                defaultSize: {width: 300, height: 200}
            });
            launcher.focus();
            return <View style={{flex: 1}} />;
        }
        mount(App);
    "#;
    fn pump() {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
    }
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    // SAFETY: the main thread retains the window until it closes.
    let main = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(50.0, 300.0), NSSize::new(400.0, 240.0)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        );
        window.setReleasedWhenClosed(false);
        window
    };
    let view = platform::AppView::new(mtm, platform::AppOptions::default());
    main.setContentView(Some(&view.view()));
    let reports = Arc::new(Mutex::new(Vec::new()));
    let observed = reports.clone();
    let host = view.host();
    host.handle("report", move |mut call| {
        observed.lock().unwrap().push(call.take_data());
    });
    let mut capabilities = nsh_engine::Capabilities::all();
    capabilities.host = vec!["report".into()];
    let policy = Policy {
        declared: Some(capabilities),
        ..Policy::development()
    };
    let code = nsh_bundler::compile_module("QueuedInput.tsx", SOURCE, &[]).unwrap();
    let mut config = EngineConfig::new(App::Js(Bundle::source(code).with_policy(policy)));
    config.host = host;
    config.ui_sets = vec![nsh_base::registry()];
    view.load_with_config(config);
    crate::test_window::show_background(&main);
    let deadline = Instant::now() + Duration::from_secs(5);
    let popup = loop {
        pump();
        if let Some(popup) = app.windows().iter().find(|w| {
            w.title().to_string() == "NSH queued input probe"
                && w.isVisible()
                && w.isKeyWindow()
                && w.firstResponder()
                    .is_some_and(|r| r.downcast_ref::<NSTextView>().is_some())
        }) && reports.lock().unwrap().contains(&json!(["focused", 0]))
        {
            break popup;
        }
        assert!(
            Instant::now() < deadline,
            "popup never acquired a native text editor"
        );
    };
    let send = |code, characters: &str| {
        let characters = NSString::from_str(characters);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::ZERO, NSEventModifierFlags::empty(),
            0.0, popup.windowNumber(), None, &characters, &characters, false, code,
        ).unwrap();
        app.sendEvent(&event);
    };
    let wait_for = |label: &str, pred: &dyn Fn(&[serde_json::Value]) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let observed = reports.lock().unwrap();
            if pred(&observed) {
                break;
            }
            assert!(Instant::now() < deadline, "{label}: {observed:?}");
            drop(observed);
            pump();
        }
    };

    // 1. Replacing the popup input preserves buffered typing and scoped navigation.
    send(36, "\r");
    send(0, "a");
    send(125, "\u{f701}");
    wait_for("queued popup input was stranded", &|obs| {
        obs.contains(&json!(["typed", 1, "a"])) && obs.contains(&json!(["down", 1]))
    });

    // 2. Clearing text + updating placeholder in place inside a non-activating popup keeps editing active.
    send(97, "\u{f709}"); // F6
    for _ in 0..10 {
        pump();
    }
    send(11, "b");
    wait_for("in-place placeholder update dropped popup typing", &|obs| {
        obs.contains(&json!(["typed", 1, "b"]))
    });

    // 3. Abandoned (unreachable) autofocus releases buffered printable + navigation keys.
    send(36, "\r");
    send(7, "x");
    send(125, "\u{f701}");
    wait_for("abandoned autofocus left buffered keys stranded", &|obs| {
        obs.contains(&json!(["fallback-down", 2]))
    });

    println!("queued input: popup replacement, restyle, and abandoned autofocus pass");
    view.stop();
    main.close();
}
