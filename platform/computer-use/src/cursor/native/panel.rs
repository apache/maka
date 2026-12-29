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

//! The panel that shows a goal at work, and the light around the window it works in. The person
//! may drag the panel away, the light lets every click through, and nothing waits for them.
use super::{
    activity::{Activity, Ending},
    lift::{self, Lift},
};
use dispatch2::DispatchQueue;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSAccessibility, NSAttributedStringNSStringDrawing, NSBackingStoreType, NSColor, NSEvent,
    NSFont, NSFontAttributeName, NSFontWeightMedium, NSFontWeightRegular, NSFontWeightSemibold,
    NSForegroundColorAttributeName, NSNormalWindowLevel, NSPanel, NSScreen, NSStatusWindowLevel,
    NSView, NSWindowCollectionBehavior, NSWindowOrderingMode, NSWindowStyleMask, NSWorkspace,
};
use objc2_core_graphics::{
    CGAffineTransformIdentity, CGColor, CGMutablePath, CGPath, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSDictionary, NSMutableAttributedString, NSNumber, NSPoint,
    NSRange, NSRect, NSSize, NSString, NSValue, ns_string,
};
use objc2_quartz_core::{
    CABasicAnimation, CAGradientLayer, CALayer, CAMediaTiming, CAMediaTimingFunction, CAShapeLayer,
    CASpringAnimation, CATextLayer, CATransaction, CATransform3D, CATransform3DIdentity,
    kCAAlignmentRight, kCAFillModeBackwards, kCAGradientLayerConic, kCALineCapRound,
    kCALineJoinRound,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

const WIDTH: f64 = 380.0;
/// Between the picture of the window and the card.
const GAP: f64 = 16.0;
/// Room around the card for its shadow and for the way it rises.
const MARGIN: f64 = 48.0;
const EDGE: f64 = 24.0;
/// The height of a title bar, whose buttons stay free.
const TOP: f64 = 36.0;
const HEADER: f64 = 60.0;
const ROW: f64 = 24.0;
const ROWS: usize = 4;
const FOOTER: f64 = 30.0;
const FRAME: Duration = Duration::from_millis(33);
/// How long the end of a goal stays. An agent that gives one goal after another starts the next
/// one in this time, and the panel stays up for it.
const LINGER: Duration = Duration::from_millis(4500);
const LIGHT: [[f64; 3]; 5] = [VIOLET, BLUE, CYAN, BLUE, VIOLET];

const VIOLET: [f64; 3] = [0.58, 0.45, 1.0];
const BLUE: [f64; 3] = [0.33, 0.62, 1.0];
const CYAN: [f64; 3] = [0.35, 0.88, 0.95];
const GREEN: [f64; 3] = [0.30, 0.82, 0.52];
const AMBER: [f64; 3] = [1.0, 0.70, 0.28];

pub(super) fn show(activity: Activity) {
    DispatchQueue::main().exec_async(move || {
        let mtm = MainThreadMarker::new().expect("the main queue runs on the main thread");
        STAGE.with_borrow_mut(|stage| {
            stage
                .get_or_insert_with(|| Stage::new(mtm))
                .take(activity, mtm)
        });
    });
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

struct Stage {
    panel: Retained<NSPanel>,
    card: Retained<CALayer>,
    /// Moves up and down with the card while it is up.
    float: Retained<CALayer>,
    orb: Orb,
    title: Retained<CATextLayer>,
    goal: Retained<CATextLayer>,
    clock: Retained<CATextLayer>,
    stream: Retained<CALayer>,
    hint: Retained<CATextLayer>,
    rows: Vec<Row>,
    aura: Aura,
    lift: Lift,
    footer: f64,
    scale: f64,
    still: bool,
    began: Instant,
    seconds: u64,
    /// When the panel goes away, once the goal is over.
    leaves: Option<Instant>,
    up: bool,
    /// Where this code put the panel. It is elsewhere once the person has dragged it.
    put: Option<NSPoint>,
}

struct Row {
    layer: Retained<CALayer>,
    text: Retained<CATextLayer>,
    mark: Retained<CAShapeLayer>,
    settled: bool,
    /// It leaves when it is over, as a thought does.
    passes: bool,
}

struct Orb {
    layer: Retained<CALayer>,
    ring: Retained<CAGradientLayer>,
    core: Retained<CALayer>,
    glyph: Retained<CAShapeLayer>,
}

/// The light around the window that the goal works in. It lies right above that window and so
/// under every window that covers it.
struct Aura {
    panel: Retained<NSPanel>,
    halo: Halo,
    window: Option<u32>,
    frame: NSRect,
}

/// A line of light with colours that turn.
pub(super) struct Halo {
    ring: Retained<CALayer>,
    /// The colours that turn behind the ring.
    colors: Retained<CAGradientLayer>,
    stroke: Retained<CAShapeLayer>,
    glow: Retained<CAShapeLayer>,
}

impl Stage {
    fn new(mtm: MainThreadMarker) -> Self {
        let height = lift::HIGHEST + GAP + HEADER + ROW * ROWS as f64 + FOOTER + MARGIN * 2.0;
        let size = NSSize::new(WIDTH.max(lift::WIDEST) + MARGIN * 2.0, height);
        let (panel, root) = overlay(mtm, size);
        panel.setLevel(NSStatusWindowLevel);
        panel.setMovableByWindowBackground(true);
        let float = CALayer::layer();
        float.setFrame(NSRect::new(NSPoint::ZERO, size));
        root.addSublayer(&float);
        let card = CALayer::layer();
        card.setAnchorPoint(NSPoint::new(0.5, 1.0));
        card.setBackgroundColor(Some(&rgb([0.10, 0.10, 0.13], 0.96)));
        card.setCornerRadius(20.0);
        card.setBorderWidth(1.0);
        card.setBorderColor(Some(&rgb([1.0; 3], 0.13)));
        card.setShadowColor(Some(&rgb([0.0; 3], 1.0)));
        card.setShadowOpacity(0.42);
        card.setShadowRadius(22.0);
        card.setShadowOffset(NSSize::new(0.0, -8.0));
        let lift = Lift::new();
        lift.layer
            .setPosition(NSPoint::new(size.width / 2.0, size.height - MARGIN));
        float.addSublayer(&lift.layer);
        float.addSublayer(&card);

        let orb = Orb::new();
        card.addSublayer(&orb.layer);
        let [title, goal, clock, hint] = std::array::from_fn(|_| {
            let text = CATextLayer::layer();
            card.addSublayer(&text);
            text
        });
        // SAFETY: the constant is a valid alignment mode for the life of the process.
        clock.setAlignmentMode(unsafe { kCAAlignmentRight });
        let stream = CALayer::layer();
        stream.setMasksToBounds(true);
        card.addSublayer(&stream);
        Self {
            panel,
            card,
            float,
            orb,
            title,
            goal,
            clock,
            stream,
            hint,
            rows: Vec::new(),
            aura: Aura::new(mtm),
            lift,
            footer: FOOTER,
            scale: 2.0,
            still: false,
            began: Instant::now(),
            seconds: 0,
            leaves: None,
            up: false,
            put: None,
        }
    }

    fn take(&mut self, activity: Activity, mtm: MainThreadMarker) {
        match activity {
            Activity::Begin { title, goal, hint } => self.begin(&title, &goal, &hint, mtm),
            _ if !self.up => {}
            // On the window itself the cursor of the goal shows it.
            Activity::Point { at, action } => {
                if let Some(top) = top_of_first_screen() {
                    self.lift.point(at, top, action, self.still);
                }
            }
            Activity::Focus { title, window } => {
                self.say_title(&title);
                self.aura.follow(window, self.still);
                self.lift.follow(window);
            }
            Activity::Think { text } => self.start("", &text, true),
            Activity::Start { verb, object } => self.start(&verb, &object, false),
            Activity::Settle { done } => self.settle(done),
            Activity::End {
                ending,
                title,
                text,
            } => self.end(ending, &title, &text),
        }
    }

    fn begin(&mut self, title: &str, goal: &str, hint: &str, mtm: MainThreadMarker) {
        let Some(screen) = screen_of_pointer(mtm) else {
            return;
        };
        self.scale = screen.backingScaleFactor();
        self.still = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
        self.began = Instant::now();
        self.seconds = 0;
        self.leaves = None;
        self.footer = FOOTER;
        at_once(|| {
            for row in self.rows.drain(..) {
                row.layer.removeFromSuperlayer();
            }
            if !self.up {
                self.card.setOpacity(1.0);
                self.card.removeAllAnimations();
            }
            self.goal.set_text(
                &fitted(
                    &[],
                    (goal, 0.62),
                    11.5,
                    Weight::Regular,
                    WIDTH - 62.0 - 18.0,
                ),
                self.scale,
            );
            self.hint
                .set_text(&styled(&[(hint, 0.42)], 10.5, Weight::Regular), self.scale);
            self.clock
                .set_text(&styled(&[("0s", 0.42)], 11.0, Weight::Regular), self.scale);
            self.title.set_text(
                &fitted(
                    &[],
                    (title, 0.96),
                    13.0,
                    Weight::Semibold,
                    WIDTH - 62.0 - 58.0,
                ),
                self.scale,
            );
        });
        self.orb.work(self.still);
        self.aura.halo.wear(&LIGHT);
        self.lift.wear(&LIGHT);
        if self.up {
            // The panel of the goal before goes on, with its picture until this goal is elsewhere.
            [&self.title, &self.goal]
                .into_iter()
                .for_each(|text| fade_in(text));
            return moving(0.3, || self.lay_out());
        }
        at_once(|| self.lay_out());
        self.place(&screen, mtm);
        self.panel.orderFrontRegardless();
        self.enter();
        self.up = true;
        std::thread::Builder::new()
            .name("maka-goal-panel".into())
            .spawn(|| while tick() {})
            .expect("spawn the clock of the goal panel");
    }

    /// Puts the panel at the upper right of the screen: the person writes to the agent at the
    /// bottom, and the newest text stands there. Where the person dragged it, it stays.
    fn place(&mut self, screen: &NSScreen, mtm: MainThreadMarker) {
        let frame = self.panel.frame();
        let grip = NSPoint::new(frame.mid().x, frame.max().y - MARGIN - HEADER / 2.0);
        if self.put.is_some_and(|put| put != frame.origin)
            && NSScreen::screens(mtm)
                .iter()
                .any(|screen| holds(screen.visibleFrame(), grip))
        {
            return;
        }
        let area = screen.visibleFrame();
        let origin = NSPoint::new(
            (area.max().x - EDGE + MARGIN - frame.size.width).round(),
            (area.max().y - EDGE - TOP + MARGIN - frame.size.height).round(),
        );
        self.panel.setFrameOrigin(origin);
        self.put = Some(self.panel.frame().origin);
    }

    /// The card comes in from the edge of the screen and settles a little away from it.
    fn enter(&self) {
        let fade = basic("opacity", &number(0.0), &number(1.0), 0.16, Curve::Out);
        self.card
            .addAnimation_forKey(&fade, Some(ns_string!("fade")));
        if self.still {
            return;
        }
        let aside = CATransform3D::new_translation(56.0, 0.0, 0.0).scale(0.92, 0.92, 1.0);
        self.card
            .addAnimation_forKey(&spring(aside, 340.0, 24.0), Some(ns_string!("rise")));
        // The parts land after the card that carries them.
        for (at, layer) in [&*self.orb.layer, &**self.title, &**self.goal, &**self.hint]
            .into_iter()
            .enumerate()
        {
            let begin = 0.05 + at as f64 * 0.035;
            arrive(layer, 8.0, begin, 0.30);
        }
        let bob = basic(
            "transform.translation.y",
            &number(0.0),
            &number(3.0),
            1.7,
            Curve::InOut,
        );
        bob.setAutoreverses(true);
        bob.setRepeatCount(f32::INFINITY);
        self.float
            .addAnimation_forKey(&bob, Some(ns_string!("bob")));
    }

    fn leave(&mut self) {
        self.up = false;
        self.leaves = None;
        self.float.removeAnimationForKey(ns_string!("bob"));
        let aside = CATransform3D::new_translation(40.0, 0.0, 0.0).scale(0.96, 0.96, 1.0);
        if !self.still {
            // SAFETY: as in `enter`.
            let sink = basic(
                "transform",
                &transform_value(unsafe { CATransform3DIdentity }),
                &transform_value(aside),
                0.2,
                Curve::In,
            );
            self.card
                .addAnimation_forKey(&sink, Some(ns_string!("rise")));
        }
        let fade = basic("opacity", &number(1.0), &number(0.0), 0.2, Curve::In);
        at_once(|| self.card.setOpacity(0.0));
        self.card
            .addAnimation_forKey(&fade, Some(ns_string!("fade")));
        self.aura.follow(None, self.still);
        self.lift.follow(None);
        self.lift.set_down();
        self.panel.setIgnoresMouseEvents(true);
        let panel = Out(self.panel.clone(), self.aura.panel.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(260));
            panel.order_out();
        });
    }

    fn say_title(&self, title: &str) {
        self.title.set_text(
            &fitted(
                &[],
                (title, 0.96),
                13.0,
                Weight::Semibold,
                WIDTH - 62.0 - 58.0,
            ),
            self.scale,
        );
        fade_in(&self.title);
    }

    fn start(&mut self, verb: &str, object: &str, passes: bool) {
        self.settle(true);
        let row = Row::new(verb, object, self.scale, passes);
        at_once(|| {
            self.stream.addSublayer(&row.layer);
            row.layer
                .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIDTH, ROW)));
        });
        row.work(self.still);
        self.rows.push(row);
        if self.rows.len() > ROWS + 1 {
            let row = self.rows.remove(0);
            at_once(|| row.layer.removeFromSuperlayer());
        }
        moving(0.30, || self.lay_out());
        if let Some(row) = self.rows.last().filter(|_| !self.still) {
            arrive(&row.layer, -ROW * 0.6, 0.0, 0.30);
        }
    }

    fn settle(&mut self, done: bool) {
        let still = self.still;
        if let Some(row) = self.rows.pop_if(|row| row.passes) {
            at_once(|| row.layer.removeFromSuperlayer());
        }
        if let Some(row) = self.rows.last_mut().filter(|row| !row.settled) {
            row.settle(done, still);
        }
    }

    fn end(&mut self, ending: Ending, title: &str, text: &str) {
        let done = ending == Ending::Done;
        self.settle(done);
        self.orb.end(ending, self.still);
        self.say_title(title);
        if !text.is_empty() {
            self.goal.set_text(
                &fitted(
                    &[],
                    (text, 0.78),
                    11.5,
                    Weight::Regular,
                    WIDTH - 62.0 - 18.0,
                ),
                self.scale,
            );
            fade_in(&self.goal);
        }
        self.footer = 12.0;
        moving(0.25, || self.lay_out());
        let colors = [color_of(ending); 5];
        moving(0.3, || {
            self.aura.halo.wear(&colors);
            self.lift.wear(&colors);
        });
        self.leaves = Some(Instant::now() + LINGER);
    }

    /// Puts every part in its place for the number of rows. The card hangs below the picture and
    /// grows downwards.
    fn lay_out(&self) {
        let shown = self.rows.len().min(ROWS);
        let stream = shown as f64 * ROW;
        let height = HEADER + stream + self.footer;
        let rect =
            |x: f64, y: f64, w: f64, h: f64| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        let whole = self.panel.frame().size;
        let above = self.lift.room().map_or(0.0, |size| size.height + GAP);
        self.card.setPosition(NSPoint::new(
            whole.width / 2.0,
            whole.height - MARGIN - above,
        ));
        self.card.setBounds(rect(0.0, 0.0, WIDTH, height));
        let top = height - HEADER;
        self.orb.layer.setFrame(rect(16.0, top + 12.0, 34.0, 34.0));
        self.title
            .setFrame(rect(62.0, top + 29.0, WIDTH - 62.0 - 58.0, 18.0));
        self.goal
            .setFrame(rect(62.0, top + 11.0, WIDTH - 62.0 - 18.0, 16.0));
        self.clock
            .setFrame(rect(WIDTH - 56.0, top + 29.5, 38.0, 16.0));
        self.stream.setFrame(rect(0.0, self.footer, WIDTH, stream));
        self.hint.setFrame(rect(18.0, 10.0, WIDTH - 36.0, 14.0));
        self.hint
            .setOpacity(if self.footer == FOOTER { 1.0 } else { 0.0 });
        let last = self.rows.len();
        for (at, row) in self.rows.iter().enumerate() {
            let above = (last - 1 - at) as f64;
            row.layer
                .setPosition(NSPoint::new(WIDTH / 2.0, above * ROW + ROW / 2.0));
            // The older a row is, the less it asks to be read.
            row.layer
                .setOpacity([1.0, 0.82, 0.6, 0.4, 0.0][(last - 1 - at).min(4)]);
        }
    }

    /// Follows the window and counts the seconds. `false` once the panel is away.
    fn tick(&mut self) -> bool {
        if !self.up {
            return false;
        }
        if self.leaves.is_some_and(|at| Instant::now() > at) {
            self.leave();
            return false;
        }
        let seconds = self.began.elapsed().as_secs();
        if self.leaves.is_none() && seconds != self.seconds {
            self.seconds = seconds;
            let text = if seconds < 60 {
                format!("{seconds}s")
            } else {
                format!("{}:{:02}", seconds / 60, seconds % 60)
            };
            at_once(|| {
                self.clock
                    .set_text(&styled(&[(&text, 0.42)], 11.0, Weight::Regular), self.scale)
            });
        }
        if self.lift.keep_up(self.still) {
            moving(0.3, || self.lay_out());
        }
        // The panel takes the pointer where something is drawn, and nowhere else.
        let window = self.panel.frame();
        let pointer = NSEvent::mouseLocation();
        let over = [&self.card, &self.lift.layer].into_iter().any(|layer| {
            let mut rect = layer.frame();
            rect.origin.x += window.origin.x;
            rect.origin.y += window.origin.y;
            layer.opacity() > 0.0 && holds(rect, pointer)
        });
        if NSEvent::pressedMouseButtons() == 0 && self.panel.ignoresMouseEvents() == over {
            self.panel.setIgnoresMouseEvents(!over);
        }
        self.aura.keep_up();
        true
    }
}

/// One step of the panel's clock, on the main thread. `false` ends the clock.
fn tick() -> bool {
    std::thread::sleep(FRAME);
    let (send, goes_on) = std::sync::mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        let _ = send.send(STAGE.with_borrow_mut(|stage| stage.as_mut().is_some_and(Stage::tick)));
    });
    goes_on.recv().unwrap_or(false)
}

/// The two windows of a panel that has left. They are only used on the main thread.
struct Out(Retained<NSPanel>, Retained<NSPanel>);
// SAFETY: `order_out` moves the windows to the main queue before anything touches them.
unsafe impl Send for Out {}
impl Out {
    fn order_out(self) {
        DispatchQueue::main().exec_async(move || {
            let windows = self;
            let up = STAGE.with_borrow(|stage| stage.as_ref().is_some_and(|stage| stage.up));
            if !up {
                windows.0.orderOut(None);
                windows.1.orderOut(None);
            }
        });
    }
}

impl Orb {
    fn new() -> Self {
        let size = NSSize::new(34.0, 34.0);
        let layer = CALayer::layer();
        layer.setBounds(NSRect::new(NSPoint::ZERO, size));
        layer.setShadowOffset(NSSize::ZERO);
        layer.setShadowRadius(9.0);
        let ring = conic();
        ring.setFrame(NSRect::new(NSPoint::ZERO, size));
        ring.setCornerRadius(17.0);
        ring.setMasksToBounds(true);
        let core = CALayer::layer();
        core.setFrame(NSRect::new(NSPoint::new(3.0, 3.0), NSSize::new(28.0, 28.0)));
        core.setCornerRadius(14.0);
        core.setBackgroundColor(Some(&rgb([0.10, 0.10, 0.13], 1.0)));
        let glyph = shape(2.4);
        glyph.setFrame(NSRect::new(NSPoint::ZERO, size));
        layer.addSublayer(&ring);
        layer.addSublayer(&core);
        layer.addSublayer(&glyph);
        Self {
            layer,
            ring,
            core,
            glyph,
        }
    }

    fn work(&self, still: bool) {
        at_once(|| {
            paint(&self.ring, &[VIOLET, BLUE, CYAN, BLUE, VIOLET]);
            self.core
                .setBackgroundColor(Some(&rgb([0.10, 0.10, 0.13], 1.0)));
            self.layer.setShadowColor(Some(&rgb(VIOLET, 1.0)));
            self.layer.setShadowOpacity(0.7);
            // The pointer of a mouse, in the middle of the ring.
            self.glyph.setPath(Some(&line(
                &[(13.0, 24.5), (13.0, 10.5), (17.0, 14.2), (22.8, 14.6)],
                true,
            )));
            self.glyph.setLineWidth(1.4);
            self.glyph.setFillColor(Some(&rgb([1.0; 3], 1.0)));
            self.glyph.setStrokeColor(Some(&rgb([1.0; 3], 1.0)));
        });
        if still {
            return;
        }
        spin(&self.ring, 2.2);
        let breathe = basic(
            "shadowOpacity",
            &number(0.25),
            &number(0.9),
            0.9,
            Curve::InOut,
        );
        breathe.setAutoreverses(true);
        breathe.setRepeatCount(f32::INFINITY);
        self.layer
            .addAnimation_forKey(&breathe, Some(ns_string!("breathe")));
    }

    fn end(&self, ending: Ending, still: bool) {
        let color = color_of(ending);
        let mark = match ending {
            Ending::Done => tick_path(17.0, 17.0, 1.0),
            Ending::Failed => alert_path(17.0, 17.0),
        };
        self.ring.removeAnimationForKey(ns_string!("spin"));
        self.layer.removeAnimationForKey(ns_string!("breathe"));
        moving(0.24, || {
            paint(&self.ring, &[color; 5]);
            self.core.setBackgroundColor(Some(&rgb(color, 1.0)));
            self.layer.setShadowColor(Some(&rgb(color, 1.0)));
            self.layer.setShadowOpacity(0.55);
        });
        at_once(|| {
            self.glyph.setFillColor(None);
            self.glyph.setLineWidth(2.8);
            self.glyph
                .setStrokeColor(Some(&rgb([0.06, 0.07, 0.09], 1.0)));
            self.glyph.setPath(Some(&mark));
        });
        if still {
            return;
        }
        write(&self.glyph, 0.08, 0.34);
        let pop = CASpringAnimation::animationWithKeyPath(Some(ns_string!("transform.scale")));
        pop.setStiffness(420.0);
        pop.setDamping(14.0);
        pop.setDuration(pop.settlingDuration());
        // SAFETY: a scale is animated from a number.
        unsafe { pop.setFromValue(Some(&number(0.72))) };
        self.layer
            .addAnimation_forKey(&pop, Some(ns_string!("pop")));
    }
}

impl Row {
    fn new(verb: &str, object: &str, scale: f64, passes: bool) -> Self {
        let layer = CALayer::layer();
        let text = CATextLayer::layer();
        let gap = if verb.is_empty() || object.is_empty() {
            ""
        } else {
            "  "
        };
        text.set_text(
            &fitted(
                &[(verb, 0.55), (gap, 0.55)],
                (object, 0.95),
                12.5,
                Weight::Medium,
                WIDTH - 62.0 - 18.0,
            ),
            scale,
        );
        text.setFrame(NSRect::new(
            NSPoint::new(62.0, 3.0),
            NSSize::new(WIDTH - 62.0 - 18.0, 17.0),
        ));
        let mark = shape(2.0);
        mark.setFrame(NSRect::new(
            NSPoint::new(26.0, 5.0),
            NSSize::new(14.0, 14.0),
        ));
        layer.addSublayer(&text);
        layer.addSublayer(&mark);
        Self {
            layer,
            text,
            mark,
            settled: false,
            passes,
        }
    }

    fn work(&self, still: bool) {
        self.mark.setPath(Some(&arc(7.0, 7.0, 5.0, 0.0, 4.4)));
        self.mark.setStrokeColor(Some(&rgb(CYAN, 0.95)));
        if still {
            return;
        }
        spin(&self.mark, 0.8);
        // A brighter band crosses the text while the line runs.
        let band = CAGradientLayer::layer();
        let size = self.text.bounds().size;
        band.setFrame(NSRect::new(NSPoint::ZERO, size));
        band.setStartPoint(NSPoint::new(0.0, 0.5));
        band.setEndPoint(NSPoint::new(1.0, 0.5));
        let shades = [0.55, 1.0, 0.55].map(|alpha| rgb([0.0; 3], alpha));
        set_colors(&band, &shades);
        let places = |values: [f64; 3]| {
            NSArray::from_retained_slice(&values.map(|value| NSNumber::new_f64(value)))
        };
        band.setLocations(Some(&places([-0.3, -0.15, 0.0])));
        let cross = basic(
            "locations",
            &places([-0.3, -0.15, 0.0]),
            &places([0.7, 0.85, 1.0]),
            1.4,
            Curve::InOut,
        );
        cross.setRepeatCount(f32::INFINITY);
        band.addAnimation_forKey(&cross, Some(ns_string!("cross")));
        // SAFETY: the mask has no parent and is used by this layer alone.
        unsafe { self.text.setMask(Some(&band)) };
    }

    fn settle(&mut self, done: bool, still: bool) {
        self.settled = true;
        self.mark.removeAnimationForKey(ns_string!("spin"));
        // SAFETY: taking the mask away leaves the plain text.
        unsafe { self.text.setMask(None) };
        at_once(|| {
            let (color, mark) = if done {
                (GREEN, tick_path(7.0, 7.0, 0.62))
            } else {
                (AMBER, cross_path(7.0, 7.0, 3.4))
            };
            self.mark.setPath(Some(&mark));
            self.mark.setStrokeColor(Some(&rgb(color, 1.0)));
        });
        if !still {
            write(&self.mark, 0.0, 0.26);
        }
    }
}

impl Halo {
    const LINE: f64 = 2.5;

    pub fn new() -> Self {
        let glow = shape(Self::LINE * 2.0);
        glow.setShadowOffset(NSSize::ZERO);
        glow.setShadowOpacity(1.0);
        glow.setShadowRadius(12.0);
        let colors = conic();
        let ring = CALayer::layer();
        ring.addSublayer(&colors);
        let stroke = shape(Self::LINE);
        stroke.setStrokeColor(Some(&rgb([0.0; 3], 1.0)));
        // SAFETY: the mask has no parent and is used by this layer alone.
        unsafe { ring.setMask(Some(&stroke)) };
        for layer in [&**glow, &*ring] {
            layer.setOpacity(0.0);
        }
        let halo = Self {
            ring,
            colors,
            stroke,
            glow,
        };
        halo.wear(&LIGHT);
        halo
    }

    pub fn join(&self, parent: &CALayer) {
        parent.addSublayer(&self.glow);
        parent.addSublayer(&self.ring);
    }

    pub fn wear(&self, colors: &[[f64; 3]; 5]) {
        paint(&self.colors, colors);
        self.glow.setStrokeColor(Some(&rgb(colors[0], 0.9)));
        self.glow.setShadowColor(Some(&rgb(colors[0], 1.0)));
    }

    pub fn light(&self, still: bool) {
        moving(0.35, || self.shine(1.0));
        if still {
            return;
        }
        spin(&self.colors, 3.6);
        let breathe = basic(
            "shadowRadius",
            &number(7.0),
            &number(18.0),
            1.1,
            Curve::InOut,
        );
        breathe.setAutoreverses(true);
        breathe.setRepeatCount(f32::INFINITY);
        self.glow
            .addAnimation_forKey(&breathe, Some(ns_string!("breathe")));
    }

    pub fn go_out(&self) {
        moving(0.25, || self.shine(0.0));
    }

    fn shine(&self, strength: f32) {
        for layer in [&**self.glow, &*self.ring] {
            layer.setOpacity(strength);
        }
    }

    /// Draws the line around `inner`, on a layer that covers `whole`.
    pub fn lie_around(&self, whole: NSRect, inner: NSRect, corner: f64) {
        let line = NSRect::new(
            NSPoint::new(inner.origin.x - 1.0, inner.origin.y - 1.0),
            NSSize::new(inner.size.width + 2.0, inner.size.height + 2.0),
        );
        let corner = corner
            .min(line.size.width / 2.0)
            .min(line.size.height / 2.0);
        // SAFETY: the corners are half as wide as the shorter side at most.
        let path =
            unsafe { CGPath::with_rounded_rect(line, corner, corner, &CGAffineTransformIdentity) };
        self.ring.setFrame(whole);
        let across = whole.size.width.hypot(whole.size.height);
        self.colors
            .setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(across, across)));
        self.colors.setPosition(whole.mid());
        for layer in [&self.stroke, &self.glow] {
            layer.setFrame(whole);
            layer.setPath(Some(&path));
        }
    }
}

impl Aura {
    const REACH: f64 = 22.0;

    fn new(mtm: MainThreadMarker) -> Self {
        let (panel, root) = overlay(mtm, NSSize::new(10.0, 10.0));
        panel.setLevel(NSNormalWindowLevel);
        let halo = Halo::new();
        halo.join(&root);
        Self {
            panel,
            halo,
            window: None,
            frame: NSRect::ZERO,
        }
    }

    fn follow(&mut self, window: Option<u32>, still: bool) {
        if window == self.window {
            return;
        }
        let had = self.window.is_some();
        self.window = window;
        self.frame = NSRect::ZERO;
        let Some(window) = window else {
            return self.halo.go_out();
        };
        self.keep_up();
        self.panel
            .orderWindow_relativeTo(NSWindowOrderingMode::Above, window as isize);
        if !had {
            self.halo.light(still);
        }
    }

    /// Lies around the window where it is now. A person may move it at any moment.
    fn keep_up(&mut self) {
        let Some(window) = self.window else { return };
        let Some(bounds) = bounds_of(window) else {
            return at_once(|| self.halo.shine(0.0));
        };
        if bounds == self.frame {
            return;
        }
        self.frame = bounds;
        let reach = Self::REACH;
        let outer = NSRect::new(
            NSPoint::new(bounds.origin.x - reach, bounds.origin.y - reach),
            NSSize::new(
                bounds.size.width + reach * 2.0,
                bounds.size.height + reach * 2.0,
            ),
        );
        self.panel.setFrame_display(outer, false);
        let whole = NSRect::new(NSPoint::ZERO, outer.size);
        let inner = NSRect::new(NSPoint::new(reach, reach), bounds.size);
        at_once(|| self.halo.lie_around(whole, inner, 17.0));
        self.panel
            .orderWindow_relativeTo(NSWindowOrderingMode::Above, window as isize);
    }
}

type Info = NSDictionary<NSString, AnyObject>;

pub(super) fn listed(option: CGWindowListOption, window: u32) -> Vec<Retained<Info>> {
    CGWindowListCopyWindowInfo(option, window).map_or_else(Vec::new, |list| {
        // SAFETY: CFArray is toll-free bridged to NSArray, and this list holds dictionaries.
        let list: &NSArray<Info> = unsafe { &*(&raw const *list).cast() };
        list.to_vec()
    })
}

/// The height of the upper edge of the first screen, from which others count down.
fn top_of_first_screen() -> Option<f64> {
    let screens = NSScreen::screens(MainThreadMarker::new()?);
    Some(screens.firstObject()?.frame().max().y)
}

fn holds(frame: NSRect, point: NSPoint) -> bool {
    point.x >= frame.min().x
        && point.x <= frame.max().x
        && point.y >= frame.min().y
        && point.y <= frame.max().y
}

/// The frame of a window of any app, in AppKit's coordinates. `None` when it is not on screen.
pub(super) fn bounds_of(window: u32) -> Option<NSRect> {
    let list = listed(CGWindowListOption::OptionIncludingWindow, window);
    let info = list.first()?;
    on_screen(info).then(|| frame_of(info))?
}

pub(super) fn on_screen(info: &Info) -> bool {
    info.objectForKey(ns_string!("kCGWindowIsOnscreen"))
        .is_some()
}

pub(super) fn frame_of(info: &Info) -> Option<NSRect> {
    let bounds = info
        .objectForKey(ns_string!("kCGWindowBounds"))?
        .downcast::<NSDictionary>()
        .ok()?;
    let side = |key: &NSString| {
        Some(
            bounds
                .objectForKey(key)?
                .downcast::<NSNumber>()
                .ok()?
                .as_f64(),
        )
    };
    let size = NSSize::new(side(ns_string!("Width"))?, side(ns_string!("Height"))?);
    let y = top_of_first_screen()? - side(ns_string!("Y"))? - size.height;
    Some(NSRect::new(NSPoint::new(side(ns_string!("X"))?, y), size))
}

fn screen_of_pointer(mtm: MainThreadMarker) -> Option<Retained<NSScreen>> {
    let pointer = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    screens
        .iter()
        .find(|screen| holds(screen.frame(), pointer))
        .or_else(|| screens.firstObject())
}

/// A window without a frame that takes no event, and the layer to draw in.
fn overlay(mtm: MainThreadMarker, size: NSSize) -> (Retained<NSPanel>, Retained<CALayer>) {
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::new(NSPoint::ZERO, size),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the panel is kept for the life of the process and never closed.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setIgnoresMouseEvents(true);
    panel.setHidesOnDeactivate(false);
    panel.setExcludedFromWindowsMenu(true);
    panel.setAccessibilityHidden(true);
    panel.setAccessibilityElement(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    let view = NSView::initWithFrame(NSView::alloc(mtm), NSRect::new(NSPoint::ZERO, size));
    let root = CALayer::layer();
    view.setLayer(Some(&root));
    view.setWantsLayer(true);
    panel.setContentView(Some(&view));
    (panel, root)
}

fn color_of(ending: Ending) -> [f64; 3] {
    match ending {
        Ending::Done => GREEN,
        Ending::Failed => AMBER,
    }
}

pub(super) fn rgb([red, green, blue]: [f64; 3], alpha: f64) -> Retained<CGColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, alpha).CGColor()
}

#[derive(Clone, Copy)]
enum Weight {
    Regular,
    Medium,
    Semibold,
}

/// Runs of white text, each with its own strength.
fn styled(runs: &[(&str, f64)], size: f64, weight: Weight) -> Retained<NSAttributedString> {
    // SAFETY: the constants are valid for the life of the process.
    let weight = unsafe {
        match weight {
            Weight::Regular => NSFontWeightRegular,
            Weight::Medium => NSFontWeightMedium,
            Weight::Semibold => NSFontWeightSemibold,
        }
    };
    let font = NSFont::systemFontOfSize_weight(size, weight);
    let whole: String = runs.iter().map(|(text, _)| *text).collect();
    let text = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(&whole),
    );
    let mut from = 0;
    for (run, strength) in runs {
        let range = NSRange::new(from, run.encode_utf16().count());
        from += range.length;
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, *strength);
        // SAFETY: the range lies in the text, and each attribute gets a value of its type.
        unsafe {
            text.addAttribute_value_range(NSFontAttributeName, &font, range);
            text.addAttribute_value_range(NSForegroundColorAttributeName, &color, range);
        }
    }
    text.into_super()
}

/// The same in one line of this width: the last run loses its end when there is no room for it.
/// A text layer that cuts a text by itself shows nothing of a text with several colours.
fn fitted(
    first: &[(&str, f64)],
    (last, strength): (&str, f64),
    size: f64,
    weight: Weight,
    width: f64,
) -> Retained<NSAttributedString> {
    let last = last.split_whitespace().collect::<Vec<_>>().join(" ");
    let ends: Vec<usize> = last.char_indices().map(|(at, _)| at).collect();
    let with = |kept: usize| {
        let cut;
        let shown = if kept == ends.len() {
            last.as_str()
        } else {
            cut = format!("{}…", last[..ends[kept]].trim_end());
            &cut
        };
        styled(&[first, &[(shown, strength)]].concat(), size, weight)
    };
    let fits = |kept: usize| with(kept).size().width <= width;
    if fits(ends.len()) {
        return with(ends.len());
    }
    let (mut most, mut least) = (ends.len(), 0);
    while most - least > 1 {
        let middle = usize::midpoint(most, least);
        if fits(middle) {
            least = middle
        } else {
            most = middle
        }
    }
    with(least)
}

trait SetText {
    fn set_text(&self, text: &NSAttributedString, scale: f64);
}
impl SetText for CATextLayer {
    fn set_text(&self, text: &NSAttributedString, scale: f64) {
        self.setContentsScale(scale);
        // SAFETY: a text layer takes an attributed string.
        unsafe { self.setString(Some(text)) };
    }
}

fn conic() -> Retained<CAGradientLayer> {
    let layer = CAGradientLayer::layer();
    // SAFETY: the constant is a valid gradient type for the life of the process.
    layer.setType(unsafe { kCAGradientLayerConic });
    layer.setStartPoint(NSPoint::new(0.5, 0.5));
    layer.setEndPoint(NSPoint::new(0.5, 1.0));
    layer
}

fn paint(layer: &CAGradientLayer, colors: &[[f64; 3]]) {
    set_colors(
        layer,
        &colors
            .iter()
            .map(|color| rgb(*color, 1.0))
            .collect::<Vec<_>>(),
    );
}

fn set_colors(layer: &CAGradientLayer, colors: &[Retained<CGColor>]) {
    // SAFETY: a gradient takes an array of CGColor, each of which is an object.
    unsafe {
        let colors: Vec<&AnyObject> = colors
            .iter()
            .map(|color| &*(&raw const **color).cast())
            .collect();
        layer.setColors(Some(&NSArray::from_slice(&colors)));
    }
}

pub(super) fn shape(width: f64) -> Retained<CAShapeLayer> {
    let layer = CAShapeLayer::layer();
    layer.setFillColor(None);
    layer.setLineWidth(width);
    // SAFETY: the constants are valid for the life of the process.
    unsafe {
        layer.setLineCap(kCALineCapRound);
        layer.setLineJoin(kCALineJoinRound);
    }
    layer
}

pub(super) type Drawn = objc2_core_foundation::CFRetained<CGMutablePath>;

fn add(path: &CGMutablePath, points: &[(f64, f64)]) {
    for (at, (x, y)) in points.iter().enumerate() {
        // SAFETY: the path is valid and no transform is given.
        unsafe {
            if at == 0 {
                CGMutablePath::move_to_point(Some(path), std::ptr::null(), *x, *y);
            } else {
                CGMutablePath::add_line_to_point(Some(path), std::ptr::null(), *x, *y);
            }
        }
    }
}

pub(super) fn line(points: &[(f64, f64)], closed: bool) -> Drawn {
    let path = CGMutablePath::new();
    add(&path, points);
    if closed {
        CGMutablePath::close_subpath(Some(&path));
    }
    path
}

fn tick_path(x: f64, y: f64, scale: f64) -> Drawn {
    line(
        &[(-5.6, -0.4), (-1.8, -4.4), (6.0, 4.4)].map(|(dx, dy)| (x + dx * scale, y + dy * scale)),
        false,
    )
}

fn cross_path(x: f64, y: f64, reach: f64) -> Drawn {
    let path = line(&[(x - reach, y - reach), (x + reach, y + reach)], false);
    add(&path, &[(x + reach, y - reach), (x - reach, y + reach)]);
    path
}

fn alert_path(x: f64, y: f64) -> Drawn {
    let path = line(&[(x, y + 6.5), (x, y - 1.0)], false);
    add(&path, &[(x, y - 6.0), (x, y - 6.1)]);
    path
}

pub(super) fn arc(x: f64, y: f64, radius: f64, from: f64, to: f64) -> Drawn {
    let path = CGMutablePath::new();
    // SAFETY: the path is valid and no transform is given.
    unsafe { CGMutablePath::add_arc(Some(&path), std::ptr::null(), x, y, radius, from, to, false) };
    path
}

pub(super) enum Curve {
    /// What arrives.
    Out,
    /// What leaves, and only that.
    In,
    /// What goes back and forth.
    InOut,
}

fn curve(curve: Curve) -> Retained<CAMediaTimingFunction> {
    let [a, b, c, d] = match curve {
        Curve::Out => [0.22, 1.0, 0.36, 1.0],
        Curve::In => [0.42, 0.0, 1.0, 1.0],
        Curve::InOut => [0.42, 0.0, 0.58, 1.0],
    };
    CAMediaTimingFunction::functionWithControlPoints(a, b, c, d)
}

pub(super) fn number(value: f64) -> Retained<NSNumber> {
    NSNumber::new_f64(value)
}

/// Lets a layer spring from this transform into its place.
pub(super) fn spring(
    from: CATransform3D,
    stiffness: f64,
    damping: f64,
) -> Retained<CASpringAnimation> {
    let spring = CASpringAnimation::animationWithKeyPath(Some(ns_string!("transform")));
    spring.setMass(1.0);
    spring.setStiffness(stiffness);
    spring.setDamping(damping);
    spring.setDuration(spring.settlingDuration());
    // SAFETY: a layer's transform is animated between values that hold a CATransform3D.
    unsafe { spring.setFromValue(Some(&transform_value(from))) };
    spring
}

fn transform_value(transform: CATransform3D) -> Retained<NSValue> {
    NSValue::new(transform)
}

pub(super) fn basic(
    key: &str,
    from: &AnyObject,
    to: &AnyObject,
    seconds: f64,
    timing: Curve,
) -> Retained<CABasicAnimation> {
    let animation = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key)));
    // SAFETY: each caller gives values of the type that the key holds.
    unsafe {
        animation.setFromValue(Some(from));
        animation.setToValue(Some(to));
    }
    animation.setDuration(seconds);
    animation.setTimingFunction(Some(&curve(timing)));
    animation
}

fn spin(layer: &CALayer, seconds: f64) {
    let turn = basic(
        "transform.rotation.z",
        &number(0.0),
        &number(-std::f64::consts::TAU),
        seconds,
        Curve::InOut,
    );
    turn.setTimingFunction(None);
    turn.setRepeatCount(f32::INFINITY);
    layer.addAnimation_forKey(&turn, Some(ns_string!("spin")));
}

/// Draws a mark stroke by stroke.
fn write(layer: &CAShapeLayer, after: f64, seconds: f64) {
    let stroke = basic("strokeEnd", &number(0.0), &number(1.0), seconds, Curve::Out);
    later(&stroke, after);
    layer.addAnimation_forKey(&stroke, Some(ns_string!("write")));
}

/// Slides a part up into its place while it fades in.
fn arrive(layer: &CALayer, from: f64, after: f64, seconds: f64) {
    let slide = basic(
        "transform.translation.y",
        &number(from),
        &number(0.0),
        seconds,
        Curve::Out,
    );
    later(&slide, after);
    layer.addAnimation_forKey(&slide, Some(ns_string!("slide")));
    let fade = basic(
        "opacity",
        &number(0.0),
        &number(layer.opacity().into()),
        seconds * 0.6,
        Curve::Out,
    );
    later(&fade, after);
    layer.addAnimation_forKey(&fade, Some(ns_string!("arrive")));
}

fn fade_in(layer: &CALayer) {
    let fade = basic("opacity", &number(0.15), &number(1.0), 0.22, Curve::Out);
    layer.addAnimation_forKey(&fade, Some(ns_string!("arrive")));
}

fn later(animation: &CABasicAnimation, seconds: f64) {
    animation.setBeginTime(objc2_quartz_core::CACurrentMediaTime() + seconds);
    // SAFETY: the constant is a valid fill mode for the life of the process.
    animation.setFillMode(unsafe { kCAFillModeBackwards });
}

/// Changes layers without the animation that a layer adds by itself.
pub(super) fn at_once(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    change();
    CATransaction::commit();
}

pub(super) fn moving(seconds: f64, change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setAnimationDuration(seconds);
    CATransaction::setAnimationTimingFunction(Some(&curve(Curve::Out)));
    change();
    CATransaction::commit();
}
