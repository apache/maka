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

//! The live picture of the window that a goal works in, for as long as the person cannot see it.
//! The window itself stays where it is, and the person keeps the keyboard.
use super::panel::{
    Curve, Halo, arc, at_once, basic, frame_of, line, listed, moving, number, on_screen, rgb,
    shape, spring,
};
use cursor_overlay::CursorAction;
use dispatch2::{DispatchQueue, GlobalQueueIdentifier};
use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{CGImage, CGWindowListOption};
use objc2_foundation::{NSNumber, NSPoint, NSRect, NSSize, ns_string};
use objc2_quartz_core::{CALayer, CAMediaTiming, CAShapeLayer, CATransform3D, kCAFilterTrilinear};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

/// The largest picture. It is never larger than the window.
pub(super) const WIDEST: f64 = 400.0;
pub(super) const HIGHEST: f64 = 280.0;
const CORNER: f64 = 12.0;
const EVERY: Duration = Duration::from_millis(160);
/// The share of a window that others cover: from the first on it is lifted, and below the second
/// it is not any more.
const COVERED: f64 = 0.3;
const FREE: f64 = 0.1;

pub(super) struct Lift {
    pub layer: Retained<CALayer>,
    halo: Halo,
    picture: Retained<CALayer>,
    hand: Retained<CAShapeLayer>,
    ripple: Retained<CAShapeLayer>,
    window: Option<u32>,
    /// Where the window is, in AppKit's coordinates.
    frame: NSRect,
    looked: Option<Instant>,
    wanted: bool,
    up: bool,
    size: NSSize,
}

thread_local! {
    /// The newest picture, with its window. A picture is taken off the main thread, which is the
    /// only one that puts it here.
    static TAKEN: RefCell<Option<Taken>> = const { RefCell::new(None) };
}

struct Taken {
    window: u32,
    image: Option<CFRetained<CGImage>>,
}
// SAFETY: an image does not change once it is made.
unsafe impl Send for Taken {}

impl Lift {
    pub fn new() -> Self {
        let layer = CALayer::layer();
        layer.setAnchorPoint(NSPoint::new(0.5, 1.0));
        layer.setOpacity(0.0);
        layer.setShadowColor(Some(&rgb([0.0; 3], 1.0)));
        layer.setShadowOpacity(0.5);
        layer.setShadowRadius(22.0);
        layer.setShadowOffset(NSSize::new(0.0, -10.0));
        let picture = CALayer::layer();
        picture.setCornerRadius(CORNER);
        picture.setMasksToBounds(true);
        picture.setBackgroundColor(Some(&rgb([0.10, 0.10, 0.13], 1.0)));
        // SAFETY: the constant is a valid filter for the life of the process.
        picture.setMinificationFilter(unsafe { kCAFilterTrilinear });
        let ripple = shape(2.0);
        ripple.setPath(Some(&arc(0.0, 0.0, 14.0, 0.0, std::f64::consts::TAU)));
        ripple.setStrokeColor(Some(&rgb([0.58, 0.45, 1.0], 1.0)));
        let hand = shape(1.2);
        hand.setPath(Some(&line(
            &[(0.0, 0.0), (0.0, -17.0), (4.6, -12.9), (11.6, -12.4)],
            true,
        )));
        hand.setFillColor(Some(&rgb([0.58, 0.45, 1.0], 1.0)));
        hand.setStrokeColor(Some(&rgb([1.0; 3], 1.0)));
        hand.setShadowOpacity(0.5);
        hand.setShadowRadius(3.0);
        hand.setShadowOffset(NSSize::new(0.0, -1.0));
        for mark in [&ripple, &hand] {
            mark.setOpacity(0.0);
            picture.addSublayer(mark);
        }
        let halo = Halo::new();
        layer.addSublayer(&picture);
        halo.join(&layer);
        Self {
            layer,
            halo,
            picture,
            hand,
            ripple,
            window: None,
            frame: NSRect::ZERO,
            looked: None,
            wanted: false,
            up: false,
            size: NSSize::ZERO,
        }
    }

    /// The room that the picture takes, or `None` while there is none.
    pub fn room(&self) -> Option<NSSize> {
        self.up.then_some(self.size)
    }

    pub fn follow(&mut self, window: Option<u32>) {
        if window == self.window {
            return;
        }
        self.window = window;
        self.looked = None;
        self.wanted = false;
        at_once(|| self.hand.setOpacity(0.0));
    }

    pub fn wear(&self, colors: &[[f64; 3]; 5]) {
        self.halo.wear(colors);
    }

    /// Looks after the picture. `true` when the room that it takes has changed.
    pub fn keep_up(&mut self, still: bool) -> bool {
        let Some(window) = self.window else {
            return self.set_down();
        };
        let taken = TAKEN.with_borrow_mut(Option::take);
        let mut changed = false;
        if let Some(image) = taken
            .filter(|taken| taken.window == window && self.wanted)
            .and_then(|taken| taken.image)
        {
            changed = self.fit();
            // SAFETY: a layer takes a CGImage as its contents.
            at_once(|| unsafe { self.picture.setContents(Some((*image).as_ref())) });
            if !self.up {
                self.rise(still);
                changed = true;
            }
        }
        if self.looked.is_some_and(|at| at.elapsed() < EVERY) {
            return changed;
        }
        self.looked = Some(Instant::now());
        let info = listed(CGWindowListOption::OptionIncludingWindow, window);
        if let Some((info, frame)) = info.first().and_then(|info| Some((info, frame_of(info)?))) {
            self.frame = frame;
            // A window on another desktop, as behind an app in full screen, is not on screen.
            let share = if on_screen(info) {
                covered(window, frame)
            } else {
                1.0
            };
            self.wanted = share > if self.wanted { FREE } else { COVERED };
        }
        if !self.wanted || self.frame.size.width < 80.0 || self.frame.size.height < 60.0 {
            return self.set_down() || changed;
        }
        DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            dispatch2::DispatchQoS::Utility,
        ))
        .exec_async(move || {
            let taken = Taken {
                window,
                image: maka_desktop_script::macos::glance(window),
            };
            DispatchQueue::main().exec_async(move || {
                let taken = taken;
                TAKEN.set(Some(taken));
            });
        });
        changed
    }

    /// Takes the shape of the window. `true` when that has changed.
    fn fit(&mut self) -> bool {
        let window = self.frame.size;
        let scale = (WIDEST / window.width)
            .min(HIGHEST / window.height)
            .min(1.0);
        let size = NSSize::new(
            (window.width * scale).round(),
            (window.height * scale).round(),
        );
        if size == self.size {
            return false;
        }
        self.size = size;
        let whole = NSRect::new(NSPoint::ZERO, size);
        at_once(|| {
            self.layer.setBounds(whole);
            self.picture.setFrame(whole);
            self.halo.lie_around(whole, whole, CORNER);
        });
        true
    }

    fn rise(&mut self, still: bool) {
        self.up = true;
        at_once(|| self.layer.setOpacity(1.0));
        let fade = basic("opacity", &number(0.0), &number(1.0), 0.18, Curve::Out);
        self.layer
            .addAnimation_forKey(&fade, Some(ns_string!("fade")));
        self.halo.light(still);
        if !still {
            let low = CATransform3D::new_translation(0.0, -30.0, 0.0).scale(0.84, 0.84, 1.0);
            self.layer
                .addAnimation_forKey(&spring(low, 300.0, 22.0), Some(ns_string!("rise")));
        }
    }

    /// `true` when there was a picture.
    pub fn set_down(&mut self) -> bool {
        self.wanted = false;
        if !std::mem::take(&mut self.up) {
            return false;
        }
        let fade = basic("opacity", &number(1.0), &number(0.0), 0.2, Curve::In);
        at_once(|| self.layer.setOpacity(0.0));
        self.layer
            .addAnimation_forKey(&fade, Some(ns_string!("fade")));
        self.halo.go_out();
        true
    }

    /// Shows in the picture where the goal acts. `x` and `y` count from the top left corner of
    /// the first screen, and `top` is the height of that corner in AppKit's coordinates.
    pub fn point(&self, [x, y]: [f64; 2], top: f64, action: CursorAction, still: bool) {
        let frame = self.frame;
        if !self.up || frame.size.width <= 0.0 || frame.size.height <= 0.0 {
            return;
        }
        let across = (x - frame.min().x) / frame.size.width;
        let up = (top - y - frame.min().y) / frame.size.height;
        if !(0.0..=1.0).contains(&across) || !(0.0..=1.0).contains(&up) {
            return;
        }
        let place = NSPoint::new(across * self.size.width, up * self.size.height);
        let known = self.hand.opacity() > 0.0;
        moving(if known && !still { 0.26 } else { 0.0 }, || {
            self.hand.setPosition(place)
        });
        moving(0.12, || self.hand.setOpacity(1.0));
        at_once(|| self.ripple.setPosition(place));
        if still || !matches!(action, CursorAction::Click | CursorAction::Text) {
            return;
        }
        // The circle opens where the hand arrives.
        let after = if known { 0.2 } else { 0.0 };
        for (key, from, to) in [("transform.scale", 0.3, 1.7), ("opacity", 1.0, 0.0)] {
            let open = basic(key, &number(from), &number(to), 0.5, Curve::Out);
            open.setBeginTime(objc2_quartz_core::CACurrentMediaTime() + after);
            self.ripple
                .addAnimation_forKey(&open, Some(&objc2_foundation::NSString::from_str(key)));
        }
    }
}

/// The share of a window that the windows of other apps lie over.
fn covered(window: u32, frame: NSRect) -> f64 {
    const ACROSS: usize = 16;
    const DOWN: usize = 12;
    let own = f64::from(std::process::id());
    let above: Vec<NSRect> = listed(CGWindowListOption::OptionOnScreenAboveWindow, window)
        .into_iter()
        .filter(|info| {
            let value = |key| {
                info.objectForKey(key)
                    .and_then(|value| value.downcast::<NSNumber>().ok())
                    .map(|value| value.as_f64())
            };
            // The Dock, the menu bar and what lies above them hide no window for long.
            value(ns_string!("kCGWindowLayer")).is_some_and(|level| (0.0..=8.0).contains(&level))
                && value(ns_string!("kCGWindowOwnerPID")) != Some(own)
                && value(ns_string!("kCGWindowAlpha")).is_some_and(|alpha| alpha > 0.9)
        })
        .filter_map(|info| frame_of(&info))
        .collect();
    let hidden = (0..ACROSS * DOWN)
        .filter(|at| {
            let part = |at: usize, of: usize| (at as f64 + 0.5) / of as f64;
            let x = frame.min().x + part(at % ACROSS, ACROSS) * frame.size.width;
            let y = frame.min().y + part(at / ACROSS, DOWN) * frame.size.height;
            above.iter().any(|other| {
                x >= other.min().x && x < other.max().x && y >= other.min().y && y < other.max().y
            })
        })
        .count();
    hidden as f64 / (ACROSS * DOWN) as f64
}
