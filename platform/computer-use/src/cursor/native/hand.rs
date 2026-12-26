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

//! The cursor of a goal. The lines of a goal run faster than a cursor glides, and no line waits
//! for it: the cursor goes to the newest place and leaves out those it could not reach in time.
use super::{Color, Spec, activity::Activity};
use cursor_overlay::{CursorAction, OverlayCommand, ReducedMotion};
use platform_macos::cursor::overlay;
use std::{
    sync::{Condvar, Mutex, OnceLock},
    time::Duration,
};

#[derive(Default)]
struct Wish {
    window: Option<u32>,
    place: Option<([f64; 2], CursorAction)>,
    hide: bool,
}

static WISH: (Mutex<Wish>, Condvar) = (
    Mutex::new(Wish {
        window: None,
        place: None,
        hide: false,
    }),
    Condvar::new(),
);

pub(super) fn show(activity: &Activity) {
    static HAND: OnceLock<()> = OnceLock::new();
    HAND.get_or_init(|| {
        std::thread::Builder::new()
            .name("maka-goal-cursor".into())
            .spawn(work)
            .expect("spawn the cursor of the goal");
    });
    let mut wish = WISH.0.lock().unwrap();
    match activity {
        Activity::Begin { .. } => *wish = Wish::default(),
        Activity::Focus { window, .. } => wish.window = *window,
        Activity::Point { at, action } => wish.place = Some((*at, *action)),
        Activity::End { .. } => wish.hide = true,
        Activity::Think { .. } | Activity::Start { .. } | Activity::Settle { .. } => return,
    }
    WISH.1.notify_one();
}

fn work() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a runtime for the cursor of the goal");
    let cursor = Spec {
        label: "bakadive".into(),
        color: Color::Violet,
        ..Spec::default()
    };
    let send = |command| overlay::send_command(cursor.id.clone(), command);
    let mut known = false;
    loop {
        let (window, place, hide) = {
            let mut wish = WISH
                .1
                .wait_while(WISH.0.lock().unwrap(), |wish| {
                    wish.place.is_none() && !wish.hide
                })
                .unwrap();
            let place = wish.place.take();
            (
                wish.window,
                place,
                place.is_none() && std::mem::take(&mut wish.hide),
            )
        };
        if let Some(([x, y], action)) = place {
            if !known {
                known = true;
                overlay::revive_cursor(cursor.id.clone());
                send(OverlayCommand::SetTheme {
                    theme_id: cursor.theme_id(),
                    reduced_motion: ReducedMotion::Auto,
                });
                send(OverlayCommand::SetSessionLabel(cursor.label.clone()));
            }
            send(window.map_or(OverlayCommand::Unpin, |window| {
                OverlayCommand::PinAbove(window.into())
            }));
            send(OverlayCommand::SetEnabled(true));
            let glide = overlay::animate_cursor_to_presented(cursor.id.clone(), x, y);
            // A cursor that is covered or on no screen never arrives.
            let _ = runtime
                .block_on(async { tokio::time::timeout(Duration::from_millis(900), glide).await });
            send(OverlayCommand::BeginAction {
                action,
                delivery: None,
                target: None,
            });
        }
        if hide {
            // The last action is seen before the cursor goes.
            std::thread::sleep(Duration::from_millis(700));
            if WISH.0.lock().unwrap().place.is_none() {
                send(OverlayCommand::SetEnabled(false));
            }
        }
    }
}
