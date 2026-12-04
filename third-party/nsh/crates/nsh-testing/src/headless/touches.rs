//! The step `touch(<pointers>)`: several fingers at once, as W3C
//! WebDriver's Actions drive touch pointers. Each tick runs the n-th action
//! of every finger, then lets a display frame pass (or a longer pause). The
//! fingers reach the views listening to touches (the JS responder system)
//! as a touch screen reports them: one event per phase in a tick, starts,
//! then moves, then ends, then cancels, each listing every finger down
//! (with those lifting) and marking the ones it is about. Fingers stay down
//! across steps until they lift or are cancelled, and the app's time
//! between steps (a `wait`) passes for them: their touches' `timestamp`
//! counts it.
//!
//! Native presses, pans and scroll views do not take these touches:
//! `press` and `drag` drive those.

use std::time::Duration;

use nsh_core::{
    EventKind, EventPayload, NodeId, Point, Points, ROOT_ID, TouchEvent, TouchPhase, TouchPoint,
    geometry::point,
};

use super::{Headless, animation::FRAME};
use crate::{
    selector::Selector,
    touch::{TouchAction, TouchPointer},
};

/// A finger a `touch` step put down.
pub(super) struct HeldTouch {
    id: u32,
    target: NodeId,
    /// Where the target was in the root when the finger went down: moves
    /// are given from it, and touches' locations are in it.
    origin: Point<Points>,
    path: Vec<NodeId>,
    at: Point<Points>,
}

impl Headless {
    /// The step `touch(<pointers>)`: each pointer is a finger, its actions
    /// one per tick (WebDriver's input sources and ticks). A finger goes
    /// down on the view a selector names (`Down`), moves to a point in that
    /// view (`Move`), lifts (`Up`), has its touch cancelled by the system
    /// (`Cancel`) or rests (`Pause`). Every finger keeps its `id` as the
    /// touches' `identifier`. Fails before anything happens when a pointer
    /// is named twice, and at the action when a finger goes down twice,
    /// acts while it is not down, or its view is not on screen.
    pub fn touch(&mut self, pointers: &[TouchPointer]) -> Result<(), String> {
        self.step(step_name(pointers));
        if self.finger.is_some() {
            return Err("`touch` comes after `drop()`: a `dragAndHold` finger is down".into());
        }
        for (i, pointer) in pointers.iter().enumerate() {
            if pointers[..i].iter().any(|p| p.id == pointer.id) {
                return Err(format!("touch pointer {} is listed twice", pointer.id));
            }
        }
        self.input_with(nsh_core::platform::InputModality::Pointer);
        // The fingers still down were down while the app's time passed
        // since the last step (a `wait`).
        if !self.touches.is_empty()
            && let Some(at) = self.touch_at
        {
            let since = self.clock.now().saturating_duration_since(at);
            self.touch_time += since.as_secs_f64() * 1000.0;
            self.touch_at = Some(self.clock.now());
        }
        let ticks = pointers.iter().map(|p| p.actions.len()).max().unwrap_or(0);
        for tick in 0..ticks {
            self.touch_tick(pointers, tick)?;
        }
        self.done()
    }

    fn touch_tick(&mut self, pointers: &[TouchPointer], tick: usize) -> Result<(), String> {
        let mut down = Vec::new();
        let mut moved = Vec::new();
        let mut up = Vec::new();
        let mut cancelled = Vec::new();
        let mut rest = FRAME;
        for pointer in pointers {
            let Some(action) = pointer.actions.get(tick) else {
                continue;
            };
            let id = pointer.id;
            let held = self.touches.iter().any(|t| t.id == id);
            let not_down = || format!("touch pointer {id} is not down (tick {})", tick + 1);
            match action {
                TouchAction::Down { target, position } => {
                    if held {
                        return Err(format!(
                            "touch pointer {id} is already down (tick {})",
                            tick + 1
                        ));
                    }
                    down.push(self.touch_down(id, target, *position)?);
                }
                TouchAction::Move { position } => {
                    held.then_some(()).ok_or_else(not_down)?;
                    moved.push((id, *position));
                }
                TouchAction::Up => {
                    held.then_some(()).ok_or_else(not_down)?;
                    up.push(id);
                }
                TouchAction::Cancel => {
                    held.then_some(()).ok_or_else(not_down)?;
                    cancelled.push(id);
                }
                TouchAction::Pause { duration } => {
                    rest = rest.max(duration.unwrap_or(Duration::ZERO));
                }
            }
        }
        if !down.is_empty() {
            // A first finger starts a new gesture: it ends what a responder
            // held before, and the touches' time starts over.
            if self.touches.is_empty() {
                self.screen.reset_js_block();
                self.touch_time = 0.0;
            }
            let ids: Vec<u32> = down.iter().map(|t| t.id).collect();
            self.touches.extend(down);
            self.send_touches(TouchPhase::Start, &ids);
        }
        if !moved.is_empty() {
            let changed: Vec<u32> = moved.iter().map(|&(id, _)| id).collect();
            for (id, position) in moved {
                if let Some(touch) = self.touches.iter_mut().find(|t| t.id == id) {
                    touch.at = touch.origin + position;
                }
            }
            self.send_touches(TouchPhase::Move, &changed);
        }
        for (phase, lifted) in [(TouchPhase::End, up), (TouchPhase::Cancel, cancelled)] {
            if lifted.is_empty() {
                continue;
            }
            self.send_touches(phase, &lifted);
            self.touches.retain(|t| !lifted.contains(&t.id));
        }
        if rest > FRAME {
            self.elapse(rest);
        } else {
            self.display_frame();
        }
        self.touch_time += rest.as_secs_f64() * 1000.0;
        self.touch_at = Some(self.clock.now());
        Ok(())
    }

    /// Finger `id` going down on what `selector` names, at `position` in it
    /// or on its middle.
    fn touch_down(
        &mut self,
        id: u32,
        selector: &str,
        position: Option<Point<Points>>,
    ) -> Result<HeldTouch, String> {
        let parsed = Selector::parse(selector)?;
        let pick = self.screen.view(&parsed);
        let target = self.picked(pick, selector, "view")?;
        let bounds = self
            .screen
            .bounds_in_root(target)
            .ok_or_else(|| format!("`{selector}` is not on screen"))?;
        let at = position.map_or(bounds.center(), |p| bounds.origin + p);
        Ok(HeldTouch {
            id,
            target,
            origin: bounds.origin,
            path: self.screen.touch_path(target),
            at,
        })
    }

    /// Sends a touch event of `phase` about the fingers `changed` names,
    /// listing every finger down.
    fn send_touches(&mut self, phase: TouchPhase, changed: &[u32]) {
        let points = self
            .touches
            .iter()
            .map(|touch| {
                let changed = changed.contains(&touch.id);
                TouchPoint {
                    id: touch.id,
                    target: touch.target,
                    // JS keeps a finger's path from its start.
                    path: if phase == TouchPhase::Start && changed {
                        touch.path.clone()
                    } else {
                        Vec::new()
                    },
                    page: touch.at,
                    location: point(touch.at.x - touch.origin.x, touch.at.y - touch.origin.y),
                    changed,
                    pointer_type: nsh_core::PointerType::Touch,
                    pressure: TouchPoint::default_pressure(phase, changed),
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }
            })
            .collect();
        let event = TouchEvent {
            phase,
            timestamp: self.touch_time,
            points,
            modifiers: self.held,
            activated: None,
        };
        self.engine.control().dispatch_event(
            ROOT_ID,
            EventKind::Touch,
            EventPayload::Touch(Box::new(event)),
        );
    }
}

/// The step's name: each finger with its actions.
fn step_name(pointers: &[TouchPointer]) -> String {
    let fingers: Vec<String> = pointers
        .iter()
        .map(|p| {
            let actions: Vec<String> = p
                .actions
                .iter()
                .map(|a| match a {
                    TouchAction::Down {
                        target,
                        position: Some(at),
                    } => format!("down({target}, {}, {})", at.x.0, at.y.0),
                    TouchAction::Down { target, .. } => format!("down({target})"),
                    TouchAction::Move { position } => {
                        format!("move({}, {})", position.x.0, position.y.0)
                    }
                    TouchAction::Up => "up".into(),
                    TouchAction::Cancel => "cancel".into(),
                    TouchAction::Pause { duration: Some(d) } => {
                        format!("pause({}ms)", d.as_millis())
                    }
                    TouchAction::Pause { .. } => "pause".into(),
                })
                .collect();
            format!("{}: [{}]", p.id, actions.join(", "))
        })
        .collect();
    format!("touch({})", fingers.join("; "))
}
