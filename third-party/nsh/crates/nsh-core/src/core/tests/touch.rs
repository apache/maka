use super::*;
use crate::{
    TouchEvent, TouchPhase, TouchPoint,
    element::{ClaimRequest, ResponderEvent, TouchClaim},
    prelude::*,
};

#[derive(Clone, PartialEq, Props)]
struct PadProps {
    #[prop(default)]
    keep: bool,
}

/// An outer view taking horizontal swipes from an inner one that claims
/// touches on start.
#[component]
fn Pad(props: PadProps) -> impl IntoElement {
    let log = signal(Vec::<String>::new());
    let note = move |what: &'static str, f: fn(&ResponderEvent) -> String| {
        move |e: &ResponderEvent| log.update(|l| l.push(format!("{what}{}", f(e))))
    };
    let none = |_: &ResponderEvent| String::new();
    view()
        .on_touch(move |t: &TouchEvent| log.update(|l| l.push(format!("touch {:?}", t.phase))))
        .claim_touches(TouchClaim::on_move().capture().ask(|r: &ClaimRequest| {
            if r.event.gesture.delta.x.abs() > px(50.0) {
                r.claim();
            }
        }))
        .on_responder_grant(note("outer grant", none))
        .on_responder_reject(note("outer reject", none))
        .child(
            view()
                .size(px(100.0))
                .claim_touches(TouchClaim::on_start())
                .keep_touches(props.keep)
                .on_responder_grant(note("grant at ", |e| {
                    format!("{},{}", e.location.x.0, e.location.y.0)
                }))
                .on_responder_move(note("move ", |e| {
                    format!("{},{}", e.gesture.delta.x.0, e.gesture.delta.y.0)
                }))
                .on_responder_release(note("release ", |e| format!("{:.2}", e.gesture.vx)))
                .on_responder_terminate(note("terminate", none)),
        )
        .child(text(move || log.with(|l| l.join("|"))))
}

fn touch(phase: TouchPhase, path: &[NodeId], x: f32, t: f64) -> EventPayload {
    EventPayload::Touch(Box::new(TouchEvent {
        phase,
        timestamp: t,
        modifiers: Default::default(),
        activated: None,
        points: vec![TouchPoint {
            id: 7,
            target: path[0],
            path: if phase == TouchPhase::Start {
                path.to_vec()
            } else {
                Vec::new()
            },
            page: point(px(x), px(100.0)),
            location: point(px(x - 10.0), px(5.0)),
            changed: true,
            pointer_type: crate::PointerType::Touch,
            pressure: 0.5,
            tilt_x: 0.0,
            tilt_y: 0.0,
            coalesced: Vec::new(),
            eraser: false,
            barrel: false,
        }],
    }))
}

fn log(batch: &MountBatch) -> Option<String> {
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Text { text, .. } => Some(text.text.clone()),
        _ => None,
    })
}

fn commands(batch: &MountBatch) -> Vec<(NodeId, Command)> {
    batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Command { id, command } => Some((*id, command.clone())),
            _ => None,
        })
        .collect()
}

/// The pad mounted: the core, the outer node and the inner one (both
/// listen to touches).
fn mount_pad(keep: bool) -> (Core<FakeEngine>, NodeId, NodeId) {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Pad>(move || PadProps { keep }));
    let batch = c.commit().unwrap();
    let listening: Vec<NodeId> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Events { id, events } if events.contains(EventKind::Touch) => Some(*id),
            _ => None,
        })
        .collect();
    let [outer, inner] = listening[..] else {
        panic!("two listening views: {listening:?}");
    };
    (c, outer, inner)
}

thread_local! {
    static SLOT_TOUCH_LOG: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn note_slot_touch(s: &'static str) {
    SLOT_TOUCH_LOG.with(|log| log.borrow_mut().push(s));
}

#[derive(Clone, Copy, PartialEq, Props)]
struct TouchSlotProps {
    trigger: crate::element::Prop<Option<Slot>>,
}

#[component]
fn TouchSlot(props: TouchSlotProps) -> impl IntoElement {
    view().child(props.trigger.place(|t| {
        t.on_touch(|_: &TouchEvent| note_slot_touch("slot touch"))
            .claim_touches(TouchClaim::on_move().capture())
            .on_responder_grant(|_: &ResponderEvent| note_slot_touch("slot grant"))
    }))
}

#[component]
fn TouchTrigger() -> impl IntoElement {
    view()
        .on_touch(|_: &TouchEvent| note_slot_touch("trigger touch"))
        .claim_touches(TouchClaim::on_start())
        .on_responder_grant(|_: &ResponderEvent| note_slot_touch("trigger grant"))
        .on_responder_terminate(|_: &ResponderEvent| note_slot_touch("trigger terminate"))
}

#[test]
fn a_slotted_component_and_its_slot_both_receive_touches_and_negotiate() {
    SLOT_TOUCH_LOG.with(|log| log.borrow_mut().clear());
    let mut c = core();
    let mut registry = Registry::new();
    registry.register::<TouchSlot>();
    registry.register::<TouchTrigger>();
    c.set_components(registry);
    let component = |id, name: &str| Op::SetProp {
        id,
        prop: super::Prop::Component(name.into()),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            component(2, std::any::type_name::<TouchSlot>()),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 4,
                prop: super::Prop::ComponentSlot("trigger".into()),
            },
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            component(6, std::any::type_name::<TouchTrigger>()),
            Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    c.commit();
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, &[6], 0.0, 0.0),
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Move, &[6], 20.0, 16.0),
    );
    SLOT_TOUCH_LOG.with(|log| {
        assert_eq!(
            &*log.borrow(),
            &[
                "trigger touch",
                "slot touch",
                "trigger grant",
                "trigger touch",
                "slot touch",
                "trigger terminate",
                "slot grant",
            ]
        )
    });
}

#[test]
fn an_element_claims_the_touches_on_start_and_blocks_scrolling() {
    let (mut c, outer, inner) = mount_pad(false);
    let path = [inner, outer];
    // The root's touches: the components hear theirs, JS still gets
    // the event for its own nodes.
    assert!(!c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, &path, 20.0, 0.0)
    ));
    let batch = c.commit().unwrap();
    assert_eq!(log(&batch).unwrap(), "touch Start|grant at 10,5");
    assert_eq!(
        commands(&batch),
        [(inner, Command::SetJsResponder { block: true })]
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Move, &path, 40.0, 16.0),
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        log(&batch).unwrap(),
        "touch Start|grant at 10,5|touch Move|move 20,0"
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::End, &path, 40.0, 32.0),
    );
    let batch = c.commit().unwrap();
    assert!(log(&batch).unwrap().ends_with("|touch End|release 875.00"));
    assert_eq!(commands(&batch), [(ROOT_ID, Command::ClearJsResponder)]);
}

#[test]
fn a_capturing_claim_takes_the_touches_over_unless_they_are_kept() {
    let (mut c, outer, inner) = mount_pad(false);
    let path = [inner, outer];
    let send = |c: &mut Core<FakeEngine>, phase, x, t| {
        c.component_event(ROOT_ID, EventKind::Touch, &touch(phase, &path, x, t));
    };
    send(&mut c, TouchPhase::Start, 0.0, 0.0);
    send(&mut c, TouchPhase::Move, 30.0, 16.0);
    // Far enough sideways: the outer view asks and claims.
    send(&mut c, TouchPhase::Move, 80.0, 32.0);
    let batch = c.commit().unwrap();
    let text = log(&batch).unwrap();
    assert!(
        text.ends_with("move 30,0|touch Move|terminate|outer grant"),
        "{text}"
    );
    assert_eq!(
        commands(&batch).last(),
        Some(&(outer, Command::SetJsResponder { block: true }))
    );

    // An inner responder that keeps the touches rejects the claim.
    let (mut c, outer, inner) = mount_pad(true);
    let path = [inner, outer];
    let send = |c: &mut Core<FakeEngine>, phase, x, t| {
        c.component_event(ROOT_ID, EventKind::Touch, &touch(phase, &path, x, t));
    };
    send(&mut c, TouchPhase::Start, 0.0, 0.0);
    send(&mut c, TouchPhase::Move, 80.0, 16.0);
    let text = log(&c.commit().unwrap()).unwrap();
    assert!(text.ends_with("|outer reject|move 80,0"), "{text}");
    // A cancel (a native gesture took over) terminates it.
    send(&mut c, TouchPhase::Cancel, 80.0, 32.0);
    let batch = c.commit().unwrap();
    assert!(log(&batch).unwrap().ends_with("|terminate"));
    assert_eq!(commands(&batch), [(ROOT_ID, Command::ClearJsResponder)]);
}

#[test]
fn js_and_component_responders_share_the_native_block() {
    use crate::tailwind::state;

    let pressed = |c: &Core<FakeEngine>, id| {
        c.nodes[c.key(id).unwrap() as usize].states & state::PRESSED != 0
    };
    let (mut c, outer, inner) = mount_pad(false);
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Command {
                id: 2,
                command: Command::SetJsResponder { block: true },
            },
        ],
    );
    assert_eq!(
        commands(&c.commit().unwrap()),
        [(2, Command::SetJsResponder { block: true })]
    );
    c.set_states(2, 0);
    assert!(pressed(&c, 2));
    // A component's responder blocks around itself while it has the
    // touches; when it lets go, JS's block is back.
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, &[inner, outer], 0.0, 0.0),
    );
    assert_eq!(
        commands(&c.commit().unwrap()),
        [(inner, Command::SetJsResponder { block: true })]
    );
    c.set_states(2, 0);
    c.set_states(inner, 0);
    assert!(pressed(&c, 2) && pressed(&c, inner));
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::End, &[inner, outer], 0.0, 16.0),
    );
    assert_eq!(
        commands(&c.commit().unwrap()),
        [(2, Command::SetJsResponder { block: true })]
    );
    assert!(pressed(&c, 2) && !pressed(&c, inner));
    apply(
        &mut c,
        vec![Op::Command {
            id: ROOT_ID,
            command: Command::ClearJsResponder,
        }],
    );
    assert!(!pressed(&c, 2));
    assert_eq!(
        commands(&c.commit().unwrap()),
        [(ROOT_ID, Command::ClearJsResponder)]
    );
}

/// A view scrubbed sideways: it waits for the platform's pan (its
/// start claim is not asked meanwhile).
#[component]
fn Scrub() -> impl IntoElement {
    let log = signal(Vec::<String>::new());
    view()
        .child(
            view()
                .size(px(100.0))
                .claim_touches(TouchClaim::on_start())
                .claim_touches(TouchClaim::on_pan(crate::PanActivation::horizontal(
                    px(10.0),
                    px(10.0),
                )))
                .on_responder_grant(move |_: &ResponderEvent| {
                    log.update(|l| l.push("grant".into()));
                }),
        )
        .child(text(move || log.with(|l| l.join("|"))))
}

#[test]
fn a_pan_claim_waits_for_the_platform_to_activate_it() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Scrub>(|| ()));
    let batch = c.commit().unwrap();
    let (id, activation) = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewProps { id, props } => props.pan_activation.map(|a| (*id, a)),
            _ => None,
        })
        .expect("the activation is mounted");
    assert_eq!(
        activation,
        crate::PanActivation::horizontal(px(10.0), px(10.0))
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, &[id], 0.0, 0.0),
    );
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Move, &[id], 5.0, 16.0),
    );
    // Nothing to mount: no claim before the activation.
    assert!(c.commit().is_none_or(|b| commands(&b).is_empty()));
    let mut activated = touch(TouchPhase::Move, &[id], 14.0, 32.0);
    if let EventPayload::Touch(t) = &mut activated {
        t.activated = Some(id);
    }
    c.component_event(ROOT_ID, EventKind::Touch, &activated);
    let batch = c.commit().unwrap();
    assert_eq!(log(&batch), Some("grant".into()), "{batch:?}");
    assert_eq!(
        commands(&batch),
        [(id, Command::SetJsResponder { block: true })]
    );
}

/// A band dragged by its touches, dimmed while pressed.
#[component]
fn Band() -> impl IntoElement {
    view()
        .size(px(40.0))
        .opacity(0.9)
        .active(|s| s.opacity(0.5))
        .claim_touches(TouchClaim::on_start())
}

#[test]
fn the_responder_stays_pressed_until_its_touches_end() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Band>(|| ()));
    let batch = c.commit().unwrap();
    let id = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::ViewStyle { id, style } if style.opacity == 0.9 => Some(*id),
            _ => None,
        })
        .expect("the band is mounted");
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::Start, &[id], 0.0, 0.0),
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, id).unwrap().opacity, 0.5);
    // The drag left the band: the platform reports it no longer pressed.
    c.set_states(id, 0);
    assert!(c.commit().is_none_or(|b| view_style_of(&b, id).is_none()));
    c.component_event(
        ROOT_ID,
        EventKind::Touch,
        &touch(TouchPhase::End, &[id], 80.0, 16.0),
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, id).unwrap().opacity, 0.9);
}

#[test]
fn a_pan_activation_decides_by_axis() {
    let pan = crate::PanActivation::horizontal(px(10.0), px(8.0));
    assert_eq!(pan.decide(px(4.0), px(3.0)), None);
    assert_eq!(pan.decide(px(-11.0), px(3.0)), Some(true));
    assert_eq!(pan.decide(px(4.0), px(-9.0)), Some(false));
    // Both passed by one move: the fail offset wins.
    assert_eq!(pan.decide(px(20.0), px(9.0)), Some(false));
    let any = crate::PanActivation::default();
    assert_eq!(any.decide(px(6.0), px(6.0)), None);
    assert_eq!(any.decide(px(8.0), px(8.0)), Some(true));
}

#[test]
fn a_pan_activation_with_a_direction_takes_only_that_way() {
    use crate::{PanActivation, PanDirection};
    let right = PanActivation::default().direction(PanDirection::Right);
    assert_eq!(right.decide(px(6.0), px(2.0)), None);
    assert_eq!(right.decide(px(11.0), px(4.0)), Some(true));
    // The other way, or mostly across, fails: the views around keep it.
    assert_eq!(right.decide(px(-11.0), px(0.0)), Some(false));
    assert_eq!(right.decide(px(3.0), px(12.0)), Some(false));
    assert_eq!(right.decide(px(3.0), px(-12.0)), Some(false));
    assert_eq!(right.axis(), Some(true));
    // Its axis's active offset; a fail offset across decides across.
    let up = PanActivation::vertical(px(20.0), px(30.0)).direction(PanDirection::Up);
    assert_eq!(up.decide(px(0.0), px(-15.0)), None);
    assert_eq!(up.decide(px(0.0), px(-21.0)), Some(true));
    assert_eq!(up.decide(px(0.0), px(21.0)), Some(false));
    assert_eq!(up.decide(px(25.0), px(-5.0)), None);
    assert_eq!(up.decide(px(31.0), px(-5.0)), Some(false));
    assert_eq!(up.axis(), Some(false));
    // Judged along the line: a move that swings back still fails.
    assert_eq!(
        right.decide_move(point(px(0.0), px(0.0)), point(px(-12.0), px(0.0))),
        Some(false)
    );
}

#[test]
fn an_edge_pan_starts_at_its_edge_and_moves_away_from_it() {
    use crate::{PanActivation, PanDirection, PanEdge};
    let screen = crate::geometry::size(px(390.0), px(844.0));
    let at = |x: f32, y: f32| point(px(x), px(y));
    let left = PanActivation::default().edge(PanEdge::Left);
    assert!(left.starts_at(at(0.0, 400.0), screen));
    assert!(left.starts_at(at(20.0, 400.0), screen));
    assert!(!left.starts_at(at(21.0, 400.0), screen));
    assert_eq!(left.way(), Some(PanDirection::Right));
    assert_eq!(left.decide(px(12.0), px(1.0)), Some(true));
    assert_eq!(left.decide(px(-12.0), px(1.0)), Some(false));
    // The edge decides the way, whatever `direction` says.
    let both = left.direction(PanDirection::Left);
    assert_eq!(both.decide(px(12.0), px(1.0)), Some(true));
    let right = PanActivation::default().edge(PanEdge::Right);
    assert!(right.starts_at(at(380.0, 10.0), screen));
    assert!(!right.starts_at(at(360.0, 10.0), screen));
    let bottom = PanActivation::default().edge(PanEdge::Bottom);
    assert!(bottom.starts_at(at(200.0, 830.0), screen));
    assert!(!bottom.starts_at(at(200.0, 800.0), screen));
    assert_eq!(bottom.decide(px(0.0), px(-11.0)), Some(true));
    let top = PanActivation::default().edge(PanEdge::Top);
    assert!(top.starts_at(at(200.0, 5.0), screen) && !top.starts_at(at(200.0, 40.0), screen));
    // Without an edge, anywhere.
    assert!(PanActivation::default().starts_at(at(200.0, 400.0), screen));
}

#[test]
fn a_pan_activation_judges_a_move_along_its_line() {
    use crate::geometry::point;
    let pan = crate::PanActivation::horizontal(px(10.0), px(10.0));
    let start = point(px(0.0), px(0.0));
    // One move past both offsets: the one passed first decides.
    assert_eq!(
        pan.decide_move(start, point(px(-16.6), px(-11.1))),
        Some(true)
    );
    assert_eq!(
        pan.decide_move(start, point(px(-11.1), px(16.6))),
        Some(false)
    );
    // Small moves decide as `decide` does.
    assert_eq!(pan.decide_move(start, point(px(8.0), px(0.0))), None);
    assert_eq!(
        pan.decide_move(point(px(8.0), px(0.0)), point(px(10.5), px(1.0))),
        Some(true)
    );
    assert_eq!(
        pan.decide_move(point(px(0.0), px(9.0)), point(px(2.0), px(10.5))),
        Some(false)
    );
    // A finger that came back is still undecided.
    assert_eq!(pan.decide_move(point(px(8.0), px(0.0)), start), None);
}

/// A card scaled and turned by two-finger gestures.
#[component]
fn Card() -> impl IntoElement {
    let (scale, angle) = (animated_value(1.0), animated_value(0.0));
    view()
        .pinch_value(&scale)
        .rotation_value(&angle)
        .bind_scale(&scale)
        .bind_rotate(&angle)
}

#[test]
fn pinches_and_rotations_drive_animated_values() {
    let mut c = core();
    c.mount_root(&crate::element::Root::new::<Card>(|| ()));
    let batch = c.commit().unwrap();
    let values = batch
        .items
        .iter()
        .find_map(|i| match i {
            MountItem::Gestures { values, .. } => Some(*values),
            _ => None,
        })
        .expect("gesture values");
    let created: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Animation(AnimationOp::CreateValue { node, .. }) => Some(*node),
            _ => None,
        })
        .collect();
    assert_eq!(values.pinch, Some(created[0]));
    assert_eq!(values.rotation, Some(created[1]));
}
