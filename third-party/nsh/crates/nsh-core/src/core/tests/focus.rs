use super::*;

#[test]
fn the_end_key_follows_a_lists_end_as_rows_are_measured() {
    use crate::scroll::KeyMove;
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    // End: the platform animates to the end it knows, estimated rows
    // included, and tells the core, which follows the real end.
    c.key_scrolled(2, KeyMove::End);
    let first = scroll_tos(&c.commit().unwrap());
    assert_eq!(first.len(), 1, "one scroll to the end");
    let mut target = first[0];
    // The platform's own animation, before it applied the core's scroll.
    c.set_scroll_offset(2, point(px(0.0), px(1000.0)), 0);
    c.commit();
    // Then the core's; the key repeats, which changes nothing.
    c.set_scroll_offset(2, point(px(0.0), px(target - 10.0)), 1);
    c.key_scrolled(2, KeyMove::End);
    assert!(!c.commands.iter().any(|(to, _)| *to == 2), "no new scroll");
    let mut issued = 1;
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 80.0);
        if let Some(batch) = c.commit() {
            for y in scroll_tos(&batch) {
                target = y;
                issued += 1;
            }
        }
    }
    assert!(issued > 1 && target > first[0], "retargeted");
    let key = c.key(2).unwrap();
    let content = c.nodes[key as usize]
        .scroll
        .as_ref()
        .unwrap()
        .content
        .unwrap();
    assert_eq!(target, (content.height - Points(400.0)).0);
}

#[test]
fn a_wheel_during_the_end_keys_scroll_leaves_the_end() {
    use crate::scroll::KeyMove;
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    let target = scroll_tos(&c.commit().unwrap())[0];
    // The animation comes nearer, then the wheel turns it back up.
    c.set_scroll_offset(2, point(px(0.0), px(target - 900.0)), 1);
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(target - 600.0)), 1);
    c.commit();
    c.set_scroll_offset(2, point(px(0.0), px(target - 700.0)), 1);
    for _ in 0..4 {
        render_binds(&mut c, &mut next_id, &mut cells, 80.0);
        if let Some(batch) = c.commit() {
            assert_eq!(scroll_tos(&batch), [0.0; 0], "no scroll back to the end");
        }
    }
}

#[test]
fn the_end_keys_take_their_place_among_the_apps_scroll_commands() {
    use crate::scroll::KeyMove;
    let to_top = || Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: px(0.0),
            y: px(0.0),
            animated: true,
        },
    };
    let mut c = core();
    estimated_list(&mut c);
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    // End, the app's scroll to the top, End again: the end.
    c.key_scrolled(2, KeyMove::End);
    c.apply(to_top()).unwrap();
    c.key_scrolled(2, KeyMove::End);
    let tos = scroll_tos(&c.commit().unwrap());
    assert!(tos.len() == 3 && tos[2] > 0.0, "{tos:?}");

    // End, the app's scroll to the top and then to the end, Home: Home
    // takes back the key's End only (from the top, where Home took the
    // list).
    c.key_scrolled(2, KeyMove::Start);
    c.set_scroll_offset(2, point(px(0.0), px(0.0)), u32::MAX);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    c.apply(to_top()).unwrap();
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollToEnd { animated: true },
    })
    .unwrap();
    c.key_scrolled(2, KeyMove::Start);
    let tos = scroll_tos(&c.commit().unwrap());
    assert!(tos.len() == 2 && tos[0] == 0.0 && tos[1] > 0.0, "{tos:?}");
}

#[test]
fn the_end_key_leaves_inverted_lists_to_the_platform() {
    use crate::scroll::KeyMove;
    let mut c = core();
    estimated_list(&mut c);
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::Inverted(true),
    })
    .unwrap();
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 80.0);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    if let Some(batch) = c.commit() {
        assert_eq!(scroll_tos(&batch), [0.0; 0]);
    }
}

#[test]
fn auto_focus_decodes_per_element() {
    use crate::{
        ModalProp,
        js::host::{HostCx, HostProps},
    };
    // Inputs and dialogs share the name: each element decodes it as its own
    // prop.
    let decode = |tag: Tag| {
        let mut cx = HostCx::for_element(tag);
        <Prop as HostProps>::decode("autoFocus", &HostTestValue::Bool(false), &mut cx)
            .expect("an autoFocus prop")
            .expect("a value")
    };
    assert_eq!(decode(Tag::Input), Prop::AutoFocus(false));
    assert_eq!(decode(Tag::Modal), Prop::Modal(ModalProp::AutoFocus(false)));
    // Cleared from JS, a dialog focuses its first control again.
    assert_eq!(
        Prop::Modal(ModalProp::AutoFocus(false)).reset(),
        Some(Prop::Modal(ModalProp::AutoFocus(true)))
    );
}

#[test]
fn inputs_report_their_focus_to_the_views_around_them() {
    use crate::tailwind::state::FOCUSED;
    // A field (`focus-within:`) around an input with no classes.
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white focus-within:bg-black");
    add(&mut c, 4, Tag::Input, 2, &[]);
    let batch = c.commit().unwrap();
    // The input reports its focus all the same.
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::TrackStates {
            id: 4,
            states: FOCUSED
        }
    )));
    c.set_states(4, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0x0000_00ff)
    );
}

#[test]
fn a_projected_focus_styles_a_part_as_focused() {
    use crate::tailwind::state;
    // A one-time-code input's cell: `focus:` while it takes the next
    // character, though the focus is the input's.
    let mut c = core();
    view_with_classes(&mut c, 2, "opacity-50 focus:opacity-100");
    c.commit();
    let projected = |states| Op::SetProp {
        id: 2,
        prop: Prop::ProjectedStates(states),
    };
    apply(&mut c, vec![projected(state::FOCUSED)]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewProps { id: 2, .. })),
        "{:?}",
        batch.items
    );
    apply(&mut c, vec![projected(0)]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
}

#[test]
fn focus_within_follows_a_focus_nothing_tracks() {
    use crate::tailwind::state::FOCUSED;
    // A field's frame (2) ringed while the input in it (6, in 4) edits:
    // the input reads no state of its own.
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-within:opacity-100"),
            (4, 2, ""),
            (6, 4, ""),
        ],
    );
    let batch = c.commit().unwrap();
    // `focus-within` is the core's: the platform tracks nothing for it.
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::TrackStates { .. })),
        "{:?}",
        batch.items
    );
    c.set_states(6, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    assert!(c.has_focus_within(4) && c.has_focus_within(6) && c.has_focus_within(ROOT_ID));
    c.set_states(6, 0);
    // A lone blur lets go at the frame.
    c.run_frame(crate::time::now());
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(!c.has_focus_within(2) && !c.has_focus_within(ROOT_ID));
}

#[test]
fn focus_within_follows_an_input_without_focus_classes() {
    use crate::tailwind::state::FOCUSED;
    // A field's frame around an input whose classes read no state: the
    // platform reports the input's focus all the same.
    let mut c = core();
    views(
        &mut c,
        &[(2, ROOT_ID, "opacity-50 focus-within:opacity-100")],
    );
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 4,
                tag: Tag::Input,
            },
            class_op(4, "h-8 border"),
            Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::TrackStates { .. })),
        "{:?}",
        batch.items
    );
    c.set_states(4, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    // Only the frame changes: the input reads no state.
    assert!(view_style_of(&batch, 4).is_none(), "{:?}", batch.items);
    c.set_states(4, 0);
    // A lone blur lets go at the frame.
    c.run_frame(crate::time::now());
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
}

#[test]
fn a_focus_nothing_reads_sends_nothing() {
    use crate::tailwind::state::FOCUSED;
    // Regression guard of reporting the focus untracked: views whose
    // classes read no state (no `focus:`, no `focus-within:`) look and
    // mount as before, whatever focus the platform reports.
    let mut c = core();
    views(
        &mut c,
        &[(2, ROOT_ID, "p-2 bg-white"), (4, 2, "h-8"), (6, 2, "")],
    );
    c.commit();
    c.set_states(4, FOCUSED);
    assert!(c.commit().is_none());
    c.set_states(6, FOCUSED);
    c.set_states(4, 0);
    assert!(c.commit().is_none());
    c.set_states(6, 0);
    assert!(c.commit().is_none());
}

#[test]
fn tab_costs_the_same_whatever_number_of_views() {
    let (ten, hundred) = (tab_steps(10), tab_steps(100));
    // Coming in restyles the frame, and only it.
    assert!(ten[0] > 0);
    assert_eq!(hundred[0], ten[0]);
    // Moving inside and the same focus again send nothing.
    assert!(ten[1..].iter().all(|&n| n == 0), "{ten:?}");
    assert!(hundred[1..].iter().all(|&n| n == 0), "{hundred:?}");
}

#[test]
fn a_focus_moving_inside_keeps_focus_within_in_either_order() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-within:opacity-100"),
            (4, 2, ""),
            (6, 2, ""),
            (8, ROOT_ID, ""),
        ],
    );
    c.commit();
    c.set_states(4, FOCUSED);
    c.commit();
    // Regression: the new view's focus reported before the old one's blur
    // took `focus-within` off the views both share.
    c.set_states(6, FOCUSED);
    c.set_states(4, 0);
    assert!(
        c.commit().is_none(),
        "the frame keeps its look, nothing sent"
    );
    assert!(c.has_focus_within(2) && c.has_focus_within(6) && !c.has_focus_within(4));
    // The blur reported first: no flash of the frame either.
    c.set_states(6, 0);
    c.set_states(4, FOCUSED);
    assert!(
        c.commit().is_none(),
        "the frame keeps its look, nothing sent"
    );
    assert!(c.has_focus_within(2) && c.has_focus_within(4) && !c.has_focus_within(6));
    // Out, the blur reported first.
    c.set_states(4, 0);
    c.set_states(8, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(c.has_focus_within(8) && !c.has_focus_within(2));
    // A blur of a view that no longer has the focus changes nothing.
    c.set_states(4, FOCUSED);
    c.set_states(8, 0);
    c.set_states(8, FOCUSED);
    c.set_states(4, 0);
    c.commit();
    assert!(c.has_focus_within(8) && !c.has_focus_within(2));
    // The root taking it (no view has it) is no focus.
    c.set_states(ROOT_ID, FOCUSED);
    c.set_states(8, 0);
    c.commit();
    assert!(!c.has_focus_within(ROOT_ID));
}

#[test]
fn a_blur_waits_for_the_frame_before_the_focus_leaves() {
    use crate::tailwind::state::FOCUSED;
    // Regression (#1188): a move reported as a blur then a focus in two
    // messages, with a commit between them (AppKit resigns the first
    // responder before the next one becomes it), left the frame for one
    // commit and came back.
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-within:opacity-100"),
            (4, 2, ""),
            (6, 2, ""),
        ],
    );
    c.commit();
    c.set_states(4, FOCUSED);
    c.commit();
    c.set_states(4, 0);
    assert!(c.commit().is_none(), "the blur waits for the frame");
    assert!(c.wants_frame());
    assert!(c.has_focus_within(2));
    c.set_states(6, FOCUSED);
    assert!(c.commit().is_none(), "one move inside, nothing sent");
    assert!(c.has_focus_within(2) && c.has_focus_within(6) && !c.has_focus_within(4));
    assert!(!c.wants_frame());
    // A blur no focus follows lets go at the frame.
    c.set_states(6, 0);
    assert!(c.commit().is_none());
    c.run_frame(crate::time::now());
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(!c.has_focus_within(2) && !c.wants_frame());
}

#[test]
fn focus_within_leaves_with_a_view_moved_or_released() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-within:opacity-100"),
            (4, 2, ""),
            (6, 4, ""),
            (8, ROOT_ID, ""),
        ],
    );
    c.commit();
    c.set_states(6, FOCUSED);
    c.commit();
    // The focused view's parent moves out: the focus goes with it.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 8,
            child: 4,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(c.has_focus_within(8));
    // And back.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: 2,
            child: 4,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    assert!(!c.has_focus_within(8));
    // Released around the focus (the children are released by ops of
    // their own, later): nothing is within any more.
    apply(&mut c, vec![Op::Release { id: 4 }]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(!c.has_focus_within(ROOT_ID));
    apply(&mut c, vec![Op::Release { id: 6 }]);
    c.commit();
    assert!(c.focus.is_none() && c.focus_chain.is_empty());
}

#[test]
fn a_focus_within_style_applies_while_the_focus_is_inside() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    views(&mut c, &[(2, ROOT_ID, "opacity-50"), (4, 2, "")]);
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FocusWithinStyle(patch(&[("opacity", crate::StyleValue::Number(0.8))])),
        }],
    );
    c.commit();
    c.set_states(4, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.8);
    c.set_states(4, 0);
    // A lone blur lets go at the frame.
    c.run_frame(crate::time::now());
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
}

#[test]
fn focus_moved_after_a_pointer_does_not_show_until_a_key() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    views(
        &mut c,
        &[(
            2,
            ROOT_ID,
            "opacity-50 focus:opacity-75 focus-visible:opacity-100",
        )],
    );
    c.commit();
    // A press that moves the focus (the app's `focus()` on it): `focus:`
    // only.
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.75);
    assert!(!focus_visible(&c, 2));
    // A key while it has the focus shows it.
    c.set_input_modality(InputModality::Keyboard);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    // A pointer after that leaves it showing: only a move decides again.
    c.set_input_modality(InputModality::Pointer);
    assert!(c.commit().is_none_or(|b| view_style_of(&b, 2).is_none()));
    assert!(focus_visible(&c, 2));
    // Leaving takes both states off.
    c.set_states(2, 0);
    // A lone blur lets go at the frame.
    c.run_frame(crate::time::now());
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(!focus_visible(&c, 2));
}

#[test]
fn keyboard_cues_off_hide_the_first_focus_until_a_key() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        keyboard_cues: Some(false),
        ..Default::default()
    });
    views(
        &mut c,
        &[(2, ROOT_ID, "opacity-50 focus-visible:opacity-100")],
    );
    c.commit();
    // An `autoFocus` at launch, before any input: no ring (Windows'
    // `UISF_HIDEFOCUS`).
    c.set_states(2, FOCUSED);
    c.commit();
    assert!(!focus_visible(&c, 2));
    // A key typed in the window shows it.
    c.set_input_modality(InputModality::Keyboard);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    assert!(focus_visible(&c, 2));
}

#[test]
fn keyboard_cues_on_show_a_focus_the_pointer_moved() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-visible:opacity-100"),
            (4, ROOT_ID, "opacity-50 focus-visible:opacity-100"),
        ],
    );
    c.commit();
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    c.commit();
    assert!(!focus_visible(&c, 2));
    // Underline access keys turned on: the focus shows where it is...
    c.set_environment(crate::element::Environment {
        keyboard_cues: Some(true),
        ..Default::default()
    });
    c.commit();
    assert!(focus_visible(&c, 2));
    // ...and a click moving it shows on the next view.
    c.set_input_modality(InputModality::Pointer);
    c.set_states(4, FOCUSED);
    c.set_states(2, 0);
    c.commit();
    assert!(focus_visible(&c, 4) && !focus_visible(&c, 2));
    // Turned off again: hidden until a key.
    c.set_environment(crate::element::Environment {
        keyboard_cues: Some(false),
        ..Default::default()
    });
    c.commit();
    assert!(!focus_visible(&c, 4));
}

#[test]
fn without_a_keyboard_cues_setting_the_first_focus_shows() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    views(
        &mut c,
        &[(2, ROOT_ID, "opacity-50 focus-visible:opacity-100")],
    );
    c.commit();
    c.set_states(2, FOCUSED);
    c.commit();
    assert!(focus_visible(&c, 2));
}

#[test]
fn focus_moved_by_the_keyboard_shows_at_once() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-visible:opacity-100"),
            (4, ROOT_ID, "opacity-50 focus-visible:opacity-100"),
        ],
    );
    c.commit();
    c.set_input_modality(InputModality::Keyboard);
    c.set_states(2, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 1.0);
    // Tab on: the state moves with the focus, reported as the platforms
    // do (the view it reaches first).
    c.set_states(4, FOCUSED);
    c.set_states(2, 0);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 1.0);
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
    assert!(focus_visible(&c, 4) && !focus_visible(&c, 2));
    // The press that comes next does not take it from where it is; a
    // move after it (the app's `focus()`) does not show.
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    c.set_states(4, 0);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 0.5);
    assert!(view_style_of(&batch, 2).is_none_or(|s| s.opacity == 0.5));
    assert!(!focus_visible(&c, 2) && !focus_visible(&c, 4));
}

#[test]
fn a_part_projected_focused_shows_focus_visible_while_the_focus_does() {
    use crate::{
        platform::InputModality,
        tailwind::state::{FOCUS_VISIBLE, FOCUSED},
    };
    // A tree (2) that keeps the focus and its row (4) at the cursor.
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50"),
            (
                4,
                2,
                "opacity-50 focus:opacity-75 focus-visible:opacity-100",
            ),
        ],
    );
    c.commit();
    let row = c.key(4).unwrap();
    let projected = |states| Op::SetProp {
        id: 4,
        prop: Prop::ProjectedStates(states),
    };
    // A press on the row: the tree takes the focus unseen, the row is the
    // cursor only.
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    apply(&mut c, vec![projected(FOCUSED)]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 0.75);
    assert_eq!(c.styled_states(row) & FOCUS_VISIBLE, 0);
    // An arrow key: the tree's focus shows, and so does its cursor.
    c.set_input_modality(InputModality::Keyboard);
    let batch = c.commit().unwrap();
    assert!(focus_visible(&c, 2));
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 1.0);
    // The cursor moving off the row takes both off; back on, both show.
    apply(&mut c, vec![projected(0)]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 0.5);
    apply(&mut c, vec![projected(FOCUSED)]);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 1.0);
    // The focus leaving the tree (its row still projected as it renders
    // next) takes `focus-visible:` off as the focus goes: a lone blur
    // lets go at the frame.
    c.set_states(2, 0);
    c.run_frame(crate::time::now());
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 0.75);
    // Never its own state: its events and accessibility do not see it.
    assert_eq!(c.nodes[row as usize].states & FOCUS_VISIBLE, 0);
}

#[test]
fn focus_shows_before_any_input() {
    use crate::tailwind::state::FOCUSED;
    // An app's first focus (an `autoFocus`) shows, as a browser's does.
    let mut c = core();
    views(&mut c, &[(2, ROOT_ID, "focus-visible:opacity-50")]);
    c.commit();
    c.set_states(2, FOCUSED);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.5);
}

#[test]
fn a_focus_visible_style_and_group_follow_the_shown_focus() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "group opacity-50"),
            (4, 2, "opacity-50 group-focus-visible:opacity-100"),
        ],
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::FocusVisibleStyle(patch(&[("opacity", crate::StyleValue::Number(0.8))])),
        }],
    );
    c.commit();
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    let batch = c.commit();
    assert!(batch.as_ref().is_none_or(|b| view_style_of(b, 2).is_none()));
    assert!(batch.as_ref().is_none_or(|b| view_style_of(b, 4).is_none()));
    c.set_input_modality(InputModality::Keyboard);
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 2).unwrap().opacity, 0.8);
    assert_eq!(view_style_of(&batch, 4).unwrap().opacity, 1.0);
}

#[test]
fn a_focus_reported_untracked_survives_a_tracking_change() {
    use crate::tailwind::state::{FOCUSED, HOVERED};
    // The platform reports the focus whatever is tracked, and keeps it
    // when the tracking changes: so does the core.
    let mut c = core();
    views(
        &mut c,
        &[
            (2, ROOT_ID, "opacity-50 focus-within:opacity-100"),
            (4, 2, "bg-white"),
        ],
    );
    c.commit();
    c.set_states(4, FOCUSED);
    c.commit();
    apply(&mut c, vec![class_op(4, "bg-white hover:bg-zinc-200")]);
    c.commit();
    assert!(c.has_focus_within(2));
    c.set_states(4, FOCUSED | HOVERED);
    apply(&mut c, vec![class_op(4, "bg-white")]);
    c.commit();
    assert!(c.has_focus_within(2) && c.has_focus_within(4));
}

#[test]
fn key_capture_reads_mounted_rules_with_canonical_strokes() {
    use crate::{keymap::Keystroke, prelude::*};

    let stroke = Keystroke::parse_with("mod+k", true).unwrap();
    #[component]
    fn Captured() -> impl IntoElement {
        view()
            .capture_keys(KeyCapture::keys([
                Keystroke::parse_with("mod+k", true).unwrap()
            ]))
            .child(view())
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Captured>());
    let batch = c.commit().unwrap();
    let host = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props }
                if props.key_capture == KeyCapture::keys([stroke]) =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("the capture rule mounts");

    // Command+K on Apple conventions; the same stroke's key with no
    // modifier is not it.
    assert!(c.key_captured(host, Some(&stroke)));
    let plain_k = Keystroke::parse_with("k", true).unwrap();
    assert!(!c.key_captured(host, Some(&plain_k)));

    // The path reaches the focused view and its ancestors, ending at the
    // window's root.
    let mut path = Vec::new();
    c.key_path(host, &mut path);
    assert_eq!(path.first(), Some(&host));
    assert_eq!(path.last(), Some(&crate::ROOT_ID));
}

/// Capture matches the stroke the adapter's own shortcut vocabulary names,
/// never a stroke derived from the event's `code`: a browser whose
/// `KeyboardEvent.code` differs from the logical key (NumLock-off Numpad1
/// for End, AZERTY `z` on KeyW) captures what its existing shortcut matcher
/// would, and the event's physical identity does not decide.
#[test]
fn key_capture_uses_the_adapters_stroke_not_the_physical_code() {
    use crate::{keymap::Keystroke, prelude::*};

    let end = Keystroke::parse_with("end", false).unwrap();
    let z = Keystroke::parse_with("z", false).unwrap();
    #[component]
    fn Captured() -> impl IntoElement {
        view()
            .capture_keys(KeyCapture::keys([
                Keystroke::parse_with("end", false).unwrap(),
                Keystroke::parse_with("z", false).unwrap(),
            ]))
            .child(view())
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Captured>());
    let batch = c.commit().unwrap();
    let host = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ViewProps { id, props }
                if props.key_capture == KeyCapture::keys([end, z]) =>
            {
                Some(*id)
            }
            _ => None,
        })
        .expect("the capture rule mounts");

    // The transition's DOM codes name other US-layout keys (`Numpad1` is
    // `1`, `KeyW` is `w`); the adapter's stroke alone matches.
    let numeric_one = Keystroke::parse_with("1", false).unwrap();
    let w = Keystroke::parse_with("w", false).unwrap();
    assert!(c.key_captured(host, Some(&end)));
    assert!(!c.key_captured(host, Some(&numeric_one)));
    assert!(c.key_captured(host, Some(&z)));
    assert!(!c.key_captured(host, Some(&w)));
    // No shortcut names it: only `All` captures it.
    assert!(!c.key_captured(host, None));
}

#[test]
fn key_interest_walks_portaled_overlay_logical_ancestors() {
    use crate::prelude::*;

    #[component]
    fn Portals() -> impl IntoElement {
        let popup = || {
            overlay()
                .test_id("capturing-portal")
                .child(view().test_id("inside").focusable(true))
        };
        view()
            .child(
                view()
                    .test_id("holder")
                    .capture_keys(KeyCapture::All)
                    .child(popup()),
            )
            .child(
                view()
                    .test_id("listener")
                    .on_key_down(|_: &KeyEvent| {})
                    .child(
                        overlay()
                            .test_id("listening-portal")
                            .child(view().test_id("heard").focusable(true)),
                    ),
            )
            .child(
                overlay()
                    .test_id("unrelated-portal")
                    .child(view().test_id("outside").focusable(true)),
            )
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Portals>());
    let batch = c.commit().unwrap();
    let view = |wanted: &str| {
        batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(wanted) => {
                    Some(*id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{wanted} is mounted"))
    };
    let (holder, inside, heard, outside) = (
        view("holder"),
        view("inside"),
        view("heard"),
        view("outside"),
    );
    // The overlay content is not a native child of the view it is in, but
    // it is its logical descendant: interest and capture follow the
    // logical ancestor, and never the unrelated sibling portal.
    assert!(c.key_interest(inside));
    assert!(c.key_interest(heard));
    assert!(!c.key_interest(outside));
    assert!(c.key_captured(inside, None));
    assert!(!c.key_captured(outside, None));
    // The engine's notification path keeps the same logical ancestor.
    let mut path = Vec::new();
    c.key_path(inside, &mut path);
    assert!(path.contains(&holder), "{path:?}");
    // The overlays whose logical ancestry has key interest carry the
    // routing override; the unrelated one carries none.
    let routed_parent = |name| {
        let id = view(name);
        batch
            .items
            .iter()
            .rev()
            .find_map(|item| match item {
                MountItem::ViewProps { id: target, props } if *target == id => {
                    Some(props.key_parent)
                }
                _ => None,
            })
            .expect("the portal's final native props")
    };
    assert_eq!(routed_parent("capturing-portal"), Some(holder));
    assert_eq!(routed_parent("listening-portal"), Some(view("listener")));
    assert_eq!(routed_parent("unrelated-portal"), None);
}

#[test]
fn focus_and_tree_changes_in_one_commit_use_the_current_in_view_state() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};

    fn core_with_hint(os: crate::platform::Os) -> Core<FakeEngine> {
        let mut c = core_on(os);
        add(&mut c, 10, Tag::View, ROOT_ID, &[]);
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 20,
                    tag: Tag::Overlay,
                },
                overlay_prop(
                    20,
                    crate::OverlayProp::Hint(Some(std::time::Duration::from_millis(500))),
                ),
                overlay_prop(
                    20,
                    crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(10)),
                ),
                Op::Listen {
                    id: 20,
                    event: EventKind::Show,
                    enabled: true,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 20,
                    before: None,
                },
            ],
        );
        c.commit();
        c
    }

    for os in [crate::platform::Os::Windows, crate::platform::Os::Linux] {
        // Out in the last commit, back in and focused in this one: Show.
        let mut c = core_with_hint(os);
        apply(
            &mut c,
            vec![Op::Remove {
                parent: ROOT_ID,
                child: 20,
            }],
        );
        c.commit();
        js_events(&mut c);
        apply(
            &mut c,
            vec![Op::Insert {
                parent: ROOT_ID,
                child: 20,
                before: None,
            }],
        );
        c.set_input_modality(InputModality::Keyboard);
        c.set_states(10, FOCUSED);
        c.commit();
        let events = js_events(&mut c);
        assert!(
            events
                .iter()
                .any(|(id, kind, _)| *id == 20 && *kind == EventKind::Show),
            "{os:?}: reinserted and focused in one commit: {events:?}"
        );

        // In during the last commit, out and focused in this one: no Show.
        let mut c = core_with_hint(os);
        js_events(&mut c);
        apply(
            &mut c,
            vec![Op::Remove {
                parent: ROOT_ID,
                child: 20,
            }],
        );
        c.set_input_modality(InputModality::Keyboard);
        c.set_states(10, FOCUSED);
        c.commit();
        let events = js_events(&mut c);
        assert!(
            !events.iter().any(|(id, ..)| *id == 20),
            "{os:?}: removed and focused in one commit: {events:?}"
        );
    }
}

#[test]
fn nested_focus_and_tree_changes_in_one_commit_use_live_in_view_state() {
    use crate::{platform::InputModality, tailwind::state::FOCUSED};

    fn core_with_nested_hint() -> Core<FakeEngine> {
        let mut c = core_on(crate::platform::Os::Windows);
        add(&mut c, 10, Tag::View, ROOT_ID, &[]);
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: 40,
                    tag: Tag::Overlay,
                },
                Op::Create {
                    id: 50,
                    tag: Tag::Overlay,
                },
                overlay_prop(
                    50,
                    crate::OverlayProp::Hint(Some(std::time::Duration::from_millis(500))),
                ),
                overlay_prop(
                    50,
                    crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(10)),
                ),
                Op::Listen {
                    id: 50,
                    event: EventKind::Show,
                    enabled: true,
                },
                Op::Insert {
                    parent: 40,
                    child: 50,
                    before: None,
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: 40,
                    before: None,
                },
            ],
        );
        c.commit();
        c
    }

    // Out in the last commit, back in and focused in this one: Show.
    let mut c = core_with_nested_hint();
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 40,
        }],
    );
    c.commit();
    js_events(&mut c);
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 40,
            before: None,
        }],
    );
    c.set_input_modality(InputModality::Keyboard);
    c.set_states(10, FOCUSED);
    c.commit();
    let events = js_events(&mut c);
    assert!(
        events
            .iter()
            .any(|(id, kind, _)| *id == 50 && *kind == EventKind::Show),
        "nested overlay reinserted and focused in one commit: {events:?}"
    );

    // In during the last commit, out and focused in this one: no Show.
    let mut c = core_with_nested_hint();
    js_events(&mut c);
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 40,
        }],
    );
    c.set_input_modality(InputModality::Keyboard);
    c.set_states(10, FOCUSED);
    c.commit();
    let events = js_events(&mut c);
    assert!(
        !events.iter().any(|(id, ..)| *id == 50),
        "nested overlay removed and focused in one commit: {events:?}"
    );
}

#[test]
fn modal_focus_restoration_does_not_show_a_tooltip_until_new_user_input() {
    use StyleValue::Number;

    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core_on(crate::platform::Os::Windows);
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    add(&mut c, 8, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    give_tooltip(&mut c, 2, 4, "Choose gateway");
    c.commit();
    c.set_input_modality(InputModality::Pointer);
    c.set_states(2, FOCUSED);
    c.commit();
    add(&mut c, 20, Tag::Modal, ROOT_ID, &[]);
    add(&mut c, 22, Tag::View, 20, &[("height", Number(40.0))]);
    c.commit();
    c.set_states(22, FOCUSED);
    c.set_states(2, 0);
    c.commit();
    // Escape closes the modal; restoring focus must not become a tooltip activation.
    c.set_input_modality(InputModality::Keyboard);
    apply(
        &mut c,
        vec![Op::Remove {
            parent: ROOT_ID,
            child: 20,
        }],
    );
    c.commit();
    c.set_states(2, FOCUSED);
    c.set_states(22, 0);
    c.commit();
    assert!(
        c.focus_visible,
        "restored keyboard focus still has its ring"
    );
    assert!(
        !tooltip_shown(&c, 2),
        "restoring focus reopened the tooltip"
    );
    c.set_input_modality(InputModality::Keyboard);
    c.set_states(8, FOCUSED);
    c.set_states(2, 0);
    c.commit();
    c.set_input_modality(InputModality::Keyboard);
    c.set_states(2, FOCUSED);
    c.set_states(8, 0);
    c.commit();
    assert!(
        tooltip_shown(&c, 2),
        "fresh keyboard navigation still opens the tooltip"
    );
}

#[test]
fn a_focus_before_any_input_shows_its_ring_but_no_tooltip() {
    use crate::tailwind::state::FOCUSED;
    // The app's first focus (an `autoFocus` at launch) comes after no
    // input: it shows `focus-visible:`, as a browser's `autofocus` does,
    // but no hint, as WinUI shows none for a focus the user did not move.
    for os in [crate::platform::Os::Windows, crate::platform::Os::Linux] {
        let mut c = core_on(os);
        add(
            &mut c,
            2,
            Tag::View,
            ROOT_ID,
            &[("height", StyleValue::Number(40.0))],
        );
        give_tooltip(&mut c, 2, 4, "Saves it");
        c.commit();
        c.set_states(2, FOCUSED);
        c.commit();
        assert!(focus_visible(&c, 2), "{os:?}");
        assert!(!tooltip_shown(&c, 2), "{os:?}");
    }
}

#[test]
fn the_keyboard_focus_shows_no_tooltip_on_macos_and_ios() {
    use StyleValue::Number;

    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    // AppKit's and UIKit's tooltips show only for the pointer: Tab onto
    // a trigger shows its ring, never its tooltip.
    for os in [crate::platform::Os::MacOs, crate::platform::Os::Ios] {
        let mut c = core_on(os);
        add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
        add(&mut c, 8, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
        give_tooltip(&mut c, 2, 4, "Saves it");
        c.commit();
        c.set_input_modality(InputModality::Keyboard);
        c.set_states(8, FOCUSED);
        c.commit();
        c.set_states(2, FOCUSED);
        c.set_states(8, 0);
        c.commit();
        assert!(focus_visible(&c, 2), "{os:?}");
        assert!(
            !tooltip_shown(&c, 2),
            "{os:?}: the keyboard's focus showed it"
        );
    }
}

/// A terminal on a Mac is keyboard first and draws its own tooltips: Tab
/// onto a trigger shows its tooltip there, as on the other terminals.
#[test]
fn the_keyboard_focus_shows_a_tooltip_in_a_terminal_on_macos() {
    use StyleValue::Number;

    use crate::{platform::InputModality, tailwind::state::FOCUSED};
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        idiom: crate::platform::Idiom::Terminal,
        ..crate::element::Environment::default()
    });
    add(&mut c, 2, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    add(&mut c, 8, Tag::View, ROOT_ID, &[("height", Number(40.0))]);
    give_tooltip(&mut c, 2, 4, "Saves it");
    c.commit();
    c.set_input_modality(InputModality::Keyboard);
    c.set_states(8, FOCUSED);
    c.commit();
    c.set_states(2, FOCUSED);
    c.set_states(8, 0);
    c.commit();
    assert!(focus_visible(&c, 2));
    assert!(tooltip_shown(&c, 2), "the keyboard's focus showed none");
}

/// `captureKeys` decodes through the one backend decoder, parsing each
/// keystroke once with the platform's `mod`, which the host resolves from
/// its environment (outside one, the `HostValue` decoder uses non-Apple
/// conventions).
#[test]
fn capture_keys_decode_from_js() {
    use crate::{
        KeyCapture,
        js::host::{HostCx, HostValue, decode_capture_keys},
        keymap::Keystroke,
    };

    let decode = |value: serde_json::Value, apple: bool| {
        decode_capture_keys(&J(value), &mut HostCx::default(), apple)
    };
    assert_eq!(
        decode(serde_json::json!("none"), false),
        Some(KeyCapture::None)
    );
    assert_eq!(
        decode(serde_json::json!("all"), true),
        Some(KeyCapture::All)
    );
    assert_eq!(
        decode(serde_json::json!("text"), false),
        Some(KeyCapture::Text)
    );
    assert_eq!(
        decode(serde_json::json!(["mod+k", "shift+tab"]), true),
        Some(KeyCapture::keys([
            Keystroke::parse_with("mod+k", true).unwrap(),
            Keystroke::parse_with("shift+tab", true).unwrap(),
        ]))
    );
    // `mod` is Control where conventions are not Apple's.
    assert_eq!(
        decode(serde_json::json!(["mod+k"]), false),
        Some(KeyCapture::keys([
            Keystroke::parse_with("mod+k", false).unwrap()
        ]))
    );
    // The standard decoder takes the convention from the engine's ambient
    // environment; outside one (as here) it parses non-Apple `mod`.
    assert_eq!(
        KeyCapture::decode(&J(serde_json::json!(["mod+k"])), &mut HostCx::default()),
        Some(KeyCapture::keys([
            Keystroke::parse_with("mod+k", false).unwrap()
        ]))
    );
    // Nothing and unknown strings clear the rule; invalid keystrokes are
    // reported and left out.
    assert_eq!(decode(serde_json::Value::Null, false), None);
    let mut cx = HostCx::default();
    let decoded = decode_capture_keys(&J(serde_json::json!(["a", "not+a+key"])), &mut cx, false);
    assert_eq!(
        decoded,
        Some(KeyCapture::keys([
            Keystroke::parse_with("a", false).unwrap()
        ]))
    );
    assert!(cx.warnings.iter().any(|w| w.contains("captureKeys")));
}

#[test]
fn keyboard_inset_height_pads_and_animates_with_the_keyboard() {
    let mut c = core();
    c.set_environment(env_with_keyboard(0.0, 250.0));
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            style_op(
                2,
                &[
                    ("height", StyleValue::Number(100.0)),
                    (
                        "paddingBottom",
                        StyleValue::Str("env(keyboard-inset-height)"),
                    ),
                ],
            ),
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            style_op(3, &[("flex", StyleValue::Number(1.0))]),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height.0), Some(100.0));
    assert!(!matches!(batch.items[0], MountItem::LayoutAnimation(_)));

    // The keyboard shows: the padding follows, animated with its curve.
    c.set_environment(env_with_keyboard(40.0, 250.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height.0), Some(60.0));
    assert!(
        matches!(
            &batch.items[0],
            MountItem::LayoutAnimation(crate::LayoutAnimation {
                update: Some(t), .. }) if t.curve == crate::LayoutCurve::Keyboard && t.duration_ms == 250.0
        ),
        "{:?}",
        batch.items
    );
    assert_eq!(env_applied(&c, 2)[0].bottom, px(40.0));

    // Without a duration it moves at once.
    c.set_environment(env_with_keyboard(0.0, 0.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).map(|f| f.size.height.0), Some(100.0));
    assert!(!matches!(batch.items[0], MountItem::LayoutAnimation(_)));

    // A plain value replaces the term: the keyboard no longer moves it.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("height", StyleValue::Number(100.0)),
                ("paddingBottom", StyleValue::Number(10.0)),
            ],
        )],
    );
    c.commit();
    assert!(c.env_styled.is_empty());
    c.set_environment(env_with_keyboard(40.0, 250.0));
    assert!(c.commit().is_none());
}

#[test]
fn the_keyboard_inset_reads_zero_under_a_view_that_clears_the_keyboard() {
    // A bottom sheet the keyboard lifts (`clears_keyboard`): what pads by
    // `env(keyboard-inset-height)` in it, the panel itself or its content,
    // is not lifted a second time; outside it the inset is the keyboard's.
    let padded = |id| {
        style_op(
            id,
            &[
                ("height", StyleValue::Number(100.0)),
                (
                    "paddingBottom",
                    StyleValue::Str("env(keyboard-inset-height)"),
                ),
            ],
        )
    };
    let mut c = core();
    c.set_environment(env_with_keyboard(0.0, 0.0));
    let mut ops = Vec::new();
    for id in [2, 3, 4] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(padded(id));
    }
    ops.extend([
        Op::SetProp {
            id: 2,
            prop: Prop::ClearsKeyboard(true),
        },
        // 3 in the panel 2, 4 beside it.
        Op::Insert {
            parent: 2,
            child: 3,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 4,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    c.commit();

    c.set_environment(env_with_keyboard(40.0, 0.0));
    c.commit();
    assert_eq!(env_applied(&c, 2)[0].bottom, px(0.0));
    assert_eq!(env_applied(&c, 3)[0].bottom, px(0.0));
    assert_eq!(env_applied(&c, 4)[0].bottom, px(40.0));

    // No longer clear of it: the inset is the keyboard's again.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::ClearsKeyboard(false),
        }],
    );
    c.commit();
    assert_eq!(env_applied(&c, 2)[0].bottom, px(40.0));
    assert_eq!(env_applied(&c, 3)[0].bottom, px(40.0));
}

#[test]
fn calc_adds_a_length_to_the_keyboard_inset() {
    let mut c = core();
    c.set_environment(env_with_keyboard(0.0, 0.0));
    view_with_classes(
        &mut c,
        2,
        "h-[100px] mb-[calc(env(keyboard-inset-height)+8px)]",
    );
    view_with_classes(&mut c, 4, "h-[10px]");
    let batch = c.commit().unwrap();
    // Hidden: only the length, between it and the view below.
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.y.0), Some(108.0));
    c.set_environment(env_with_keyboard(300.0, 0.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.y.0), Some(408.0));
}

/// With nothing focused, a backend reports raw keys at the window's root
/// (`ROOT_ID`, or a dialog's root): an app's `on_key_down` on its
/// top-level view hears them and a capture there decides, as a browser
/// reports them at `document.body` (#2362).
#[test]
fn unfocused_keys_reach_the_windows_root() {
    use crate::{keymap::Keystroke, prelude::*};

    #[component]
    fn Listening() -> impl IntoElement {
        view()
            .on_key_down(|_: &KeyEvent| {})
            .capture_keys(KeyCapture::keys([
                Keystroke::parse_with("space", false).unwrap()
            ]))
            .child(view().test_id("child"))
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Listening>());
    let batch = c.commit().unwrap();
    assert!(c.key_interest(crate::ROOT_ID));
    let space = Keystroke::parse_with("space", false).unwrap();
    assert!(c.key_captured(crate::ROOT_ID, Some(&space)));
    let a = Keystroke::parse_with("a", false).unwrap();
    assert!(!c.key_captured(crate::ROOT_ID, Some(&a)));
    let mut path = Vec::new();
    c.key_path(crate::ROOT_ID, &mut path);
    assert_eq!(path.last(), Some(&crate::ROOT_ID));
    assert_eq!(path.len(), 2, "the mount root, then the window root");
    let mounted_content = |batch: &crate::MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::ViewProps { id, props } if *id == crate::ROOT_ID => Some(props.key_content),
            _ => None,
        })
    };
    let content = path[0];
    assert_eq!(mounted_content(&batch), Some(Some(content)));

    c.apply(Op::Remove {
        parent: crate::ROOT_ID,
        child: content,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(mounted_content(&batch), Some(None));
}

/// A root without listeners or captures builds no key event: an app that
/// listens nowhere pays nothing for the unfocused path.
#[test]
fn unfocused_keys_are_free_without_a_root_listener() {
    use crate::prelude::*;

    #[component]
    fn Quiet() -> impl IntoElement {
        view().child(view().on_key_down(|_: &KeyEvent| {}))
    }

    let mut c = core();
    c.mount_root(&crate::element::Root::of::<Quiet>());
    let batch = c.commit().unwrap();
    assert!(!c.key_interest(crate::ROOT_ID));
    assert!(!batch.items.iter().any(|item| matches!(
        item,
        MountItem::ViewProps {
            id: crate::ROOT_ID,
            ..
        }
    )));
}

#[test]
fn unfocused_keys_follow_named_window_content_changes() {
    use crate::{
        KeyCapture,
        desktop::{DesktopCommand, OpenWindow},
        props::{AccessibilityProp, AccessibilityState},
    };

    let root = 2;
    let content = 4;
    let mut c = core();
    c.set_environment(crate::element::Environment {
        os: crate::platform::Os::MacOs,
        ..Default::default()
    });
    let mut open = OpenWindow::default();
    open.options.id = "panel".into();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: root,
                tag: Tag::Modal,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: root,
                before: None,
            },
            Op::Create {
                id: content,
                tag: Tag::Input,
            },
            Op::Insert {
                parent: root,
                child: content,
                before: None,
            },
            Op::Command {
                id: root,
                command: Command::Desktop(Box::new(DesktopCommand::OpenWindow(Box::new(open)))),
            },
        ],
    );
    let mounted_content = |batch: &crate::MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::ViewProps { id, props } if *id == root => Some(props.key_content),
            _ => None,
        })
    };
    let listen = |enabled| Op::Listen {
        id: content,
        event: EventKind::KeyUp,
        enabled,
    };

    assert_eq!(mounted_content(&c.commit().unwrap()).flatten(), None);
    c.apply(listen(true)).unwrap();
    assert_eq!(mounted_content(&c.commit().unwrap()), Some(Some(content)));
    assert!(c.key_interest(root));
    assert!(!c.key_interest(ROOT_ID));

    let disable = |disabled| Op::SetProp {
        id: content,
        prop: Prop::Accessibility(AccessibilityProp::State(AccessibilityState {
            disabled,
            ..Default::default()
        })),
    };
    c.apply(disable(true)).unwrap();
    assert_eq!(mounted_content(&c.commit().unwrap()), None);
    assert!(!c.key_interest(root));

    c.apply(disable(false)).unwrap();
    assert_eq!(mounted_content(&c.commit().unwrap()), None);
    assert!(c.key_interest(root));

    c.apply(listen(false)).unwrap();
    assert_eq!(mounted_content(&c.commit().unwrap()), Some(None));

    let capture = |rule| Op::SetProp {
        id: root,
        prop: Prop::KeyCapture(rule),
    };
    c.apply(capture(KeyCapture::All)).unwrap();
    assert_eq!(mounted_content(&c.commit().unwrap()), Some(Some(content)));
    assert!(!c.key_captured(root, None), "the input keeps its keys");
    c.apply(capture(KeyCapture::None)).unwrap();
    assert_eq!(mounted_content(&c.commit().unwrap()), Some(None));
}

#[test]
fn a_focus_outside_the_overlay_does_not_take_its_escape() {
    use crate::{KeyCapture, keymap::Keystroke, tailwind::state::FOCUSED};
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[]);
    add(&mut c, 4, Tag::Overlay, 2, &[]);
    add(&mut c, 6, Tag::View, 4, &[]);
    let escape = Keystroke::parse_with("escape", false).unwrap();
    apply(
        &mut c,
        vec![
            overlay_prop(
                4,
                crate::OverlayProp::Anchor(crate::overlay::OverlayAnchor::Node(2)),
            ),
            Op::Listen {
                id: 4,
                event: EventKind::Cancel,
                enabled: true,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::KeyCapture(KeyCapture::keys([escape])),
            },
        ],
    );
    c.commit();
    c.set_states(2, FOCUSED);
    c.commit();
    assert_eq!(c.focus_takes_escape(), None);
}

/// A tab bar (a horizontal scroll view) that gets 60 tabs in one turn,
/// past the 45 it has: every tab's views are made within a few display
/// frames, the turns between them making none (NsVim's `nsvim *.rs`).
#[test]
fn a_tab_bar_makes_every_tab_added_in_one_turn_over_frames() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        Op::SetProp {
            id: 2,
            prop: Prop::Horizontal(true),
        },
        style_op(2, &[("height", StyleValue::Number(30.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    // A tab: a row of an icon, a label and a close button, narrow enough
    // for all 105 to be in content culling's window (a viewport past the
    // bar's), so pacing alone holds them back.
    let tab = |ops: &mut Vec<Op>, i: u32| {
        let id = 1000 + i * 10;
        ops.extend(child_view(
            id,
            2,
            30.0,
            &[
                ("width", StyleValue::Number(6.0)),
                ("flexDirection", StyleValue::Str("row")),
            ],
        ));
        for (n, w) in [1.0, 4.0, 1.0].into_iter().enumerate() {
            ops.extend(child_view(
                id + 1 + n as u32,
                id,
                30.0,
                &[("width", StyleValue::Number(w))],
            ));
        }
    };
    for i in 0..45 {
        tab(&mut ops, i);
    }
    apply(&mut c, ops);
    let mut made = Vec::new();
    let frame = |c: &mut Core<FakeEngine>, made: &mut Vec<NodeId>| {
        // A turn between two frames (a timer), then the frame's.
        c.begin_mount_turn();
        c.hold_paced_mounts();
        if let Some(batch) = c.commit() {
            made.extend(created_in(&batch));
        }
        c.begin_mount_turn();
        if let Some(batch) = c.commit() {
            made.extend(created_in(&batch));
        }
    };
    for _ in 0..20 {
        frame(&mut c, &mut made);
        if !c.has_paced_mounts() {
            break;
        }
    }
    assert!(!c.has_paced_mounts());
    assert_eq!(made.iter().filter(|&&id| id >= 1000).count(), 45 * 4);
    let mut ops = Vec::new();
    for i in 45..105 {
        tab(&mut ops, i);
    }
    apply(&mut c, ops);
    let mut frames = 0;
    loop {
        frame(&mut c, &mut made);
        frames += 1;
        if !c.has_paced_mounts() {
            break;
        }
        assert!(frames < 40, "still waiting after {frames} frames");
    }
    assert!(frames > 1, "the tabs were paced over frames ({frames})");
    for i in 0..105u32 {
        for n in 0..4 {
            let id = 1000 + i * 10 + n;
            assert!(made.contains(&id), "tab {i} view {n} was never made");
        }
    }
}

#[test]
fn a_focus_outline_a_clipping_parent_would_cut_is_drawn_inside() {
    use crate::tailwind::state::FOCUSED;
    let mut c = focus_ring_in_clip("w-full h-10 focus:outline-2 focus:outline-offset-1", 0.0);
    c.set_states(3, FOCUSED);
    let style = view_style_of(&c.commit().unwrap(), 3).unwrap();
    assert_eq!(style.outline.width, px(2.0));
    assert_eq!(style.outline.offset, px(-2.0));
    // Without the focus there is no ring to move.
    c.set_states(3, 0);
    let style = view_style_of(&c.commit().unwrap(), 3).unwrap();
    assert!(!style.outline.is_visible());
}

#[test]
fn a_focus_outline_with_room_stays_outside() {
    use crate::tailwind::state::FOCUSED;
    let mut c = focus_ring_in_clip("w-20 h-10 focus:outline-2 focus:outline-offset-1", 4.0);
    c.set_states(3, FOCUSED);
    let style = view_style_of(&c.commit().unwrap(), 3).unwrap();
    assert_eq!(style.outline.offset, px(1.0));
}

#[test]
fn a_focus_outline_moves_inside_once_its_room_is_gone() {
    use crate::tailwind::state::FOCUSED;
    let mut c = focus_ring_in_clip("w-full h-10 focus:outline-2", 4.0);
    c.set_states(3, FOCUSED);
    let style = view_style_of(&c.commit().unwrap(), 3).unwrap();
    assert_eq!(style.outline.offset, px(0.0));
    // The parent loses its padding: the field now touches the clip.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(200.0)),
                ("height", StyleValue::Number(100.0)),
                ("padding", StyleValue::Number(0.0)),
                ("overflow", StyleValue::Str("hidden")),
            ],
        )],
    );
    let style = view_style_of(&c.commit().unwrap(), 3).unwrap();
    assert_eq!(style.outline.offset, px(-2.0));
}

#[test]
fn a_focus_ring_shadow_a_clipping_parent_would_cut_is_inset() {
    use crate::tailwind::state::FOCUSED;
    let mut c = focus_ring_in_clip("w-full h-10 shadow-md focus:ring-2", 0.0);
    c.set_states(3, FOCUSED);
    let style = view_style_of(&c.commit().unwrap(), 3).unwrap();
    let shadows = &style.effects.as_ref().unwrap().box_shadows;
    let rings: Vec<_> = shadows
        .iter()
        .filter(|s| s.spread == px(2.0) && s.blur == px(0.0))
        .collect();
    assert_eq!(rings.len(), 1);
    assert!(rings[0].inset);
    // The blurred drop shadow is not a ring and stays outside.
    assert!(shadows.iter().any(|s| s.blur.0 > 0.0 && !s.inset));
}

#[test]
fn a_focus_ring_in_a_scroll_view_fits_its_content_not_its_viewport() {
    use crate::tailwind::state::FOCUSED;
    let mut c = core();
    add(
        &mut c,
        2,
        Tag::Scroll,
        ROOT_ID,
        &[
            ("width", StyleValue::Number(200.0)),
            ("height", StyleValue::Number(100.0)),
            ("padding", StyleValue::Number(4.0)),
        ],
    );
    // A field at the top of the content, with room, and one far below
    // the viewport: scrolled out of sight, not clipped for good.
    for id in [3, 4] {
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::View },
                class_op(id, "w-full h-40 focus:outline-2"),
                Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    c.commit().unwrap();
    c.set_states(4, FOCUSED);
    let style = view_style_of(&c.commit().unwrap(), 4).unwrap();
    assert_eq!(style.outline.offset, px(0.0));
    // Without the padding the ring passes the content's edges.
    apply(
        &mut c,
        vec![style_op(
            2,
            &[
                ("width", StyleValue::Number(200.0)),
                ("height", StyleValue::Number(100.0)),
                ("padding", StyleValue::Number(0.0)),
            ],
        )],
    );
    let style = view_style_of(&c.commit().unwrap(), 4).unwrap();
    assert_eq!(style.outline.offset, px(-2.0));
}

/// Which of `root`'s mounted focusable cards (`card-0`, ...) have their focus
/// ring drawn inside, each focused in turn.
fn cards_ringed_inside(root: &crate::element::Root) -> Vec<usize> {
    use crate::tailwind::state::FOCUSED;

    let mut c = core();
    c.begin_mount_turn();
    c.mount_root(root);
    let items = c.commit().unwrap().items;
    let cards: Vec<_> = (0..30)
        .map(|n| {
            let name = format!("card-{n}");
            items.iter().find_map(|item| match item {
                MountItem::ViewProps { id, props } if props.test_id.as_deref() == Some(&*name) => {
                    Some(*id)
                }
                _ => None,
            })
        })
        .collect();
    // Enough of them to reach past the window's edge.
    assert!(
        cards.iter().flatten().count() > 4,
        "too few cards: {cards:?}"
    );
    let mut inside = Vec::new();
    for (n, id) in cards.into_iter().enumerate() {
        let Some(id) = id else { continue };
        c.set_states(id, FOCUSED);
        let style = view_style_of(&c.commit().unwrap(), id).unwrap();
        let shadows = &style.effects.as_ref().unwrap().box_shadows;
        assert_eq!(shadows.len(), 1);
        if shadows[0].inset {
            inside.push(n);
        }
        c.set_states(id, 0);
        c.commit();
    }
    inside
}

/// #8024: a card far along its row is not past the edges of the page around
/// the row, which scrolling brings it into.
#[test]
fn a_focus_ring_in_a_scrolled_row_fits_the_page_around_it() {
    use crate::{element::Root, prelude::*};

    fn row() -> impl IntoElement {
        list(30, |at| {
            view().p(px(4.0)).child(
                view()
                    .w(px(192.0))
                    .h(px(112.0))
                    .focusable(true)
                    .test_id(&format!("card-{}", at.index()))
                    .focus(|s| s.ring(px(3.0)).ring_color(rgba(0xFFFFFFFF))),
            )
        })
        .horizontal()
        .estimated_item_size(px(200.0))
        .h(px(120.0))
    }

    #[component]
    fn InScroll() -> impl IntoElement {
        scroll().flex_1().child(row())
    }

    #[component]
    fn InList() -> impl IntoElement {
        list(1, |_| row()).flex_1()
    }

    // A scrolling column in a card that rounds its corners.
    #[component]
    fn InClip() -> impl IntoElement {
        view()
            .h(px(200.0))
            .overflow_hidden()
            .child(scroll().flex_1().children((0..30).map(|n| {
                view().p(px(4.0)).child(
                    view()
                        .h(px(40.0))
                        .focusable(true)
                        .test_id(&format!("card-{n}"))
                        .focus(|s| s.ring(px(3.0)).ring_color(rgba(0xFFFFFFFF))),
                )
            })))
    }

    // The row sits 3 points above what its clip shows.
    #[component]
    fn CutAcross() -> impl IntoElement {
        view()
            .overflow_hidden()
            .h(px(120.0))
            .child(view().mt(px(-3.0)).child(row()))
    }

    // The row starts 3 points before what its clip shows.
    #[component]
    fn CutAtStart() -> impl IntoElement {
        view()
            .overflow_hidden()
            .child(view().ml(px(-3.0)).child(row()))
    }

    let none = [0usize; 0];
    // Across the row nothing scrolls: an edge there cuts every card's ring.
    let cut = cards_ringed_inside(&Root::of::<CutAcross>());
    assert!(cut.len() > 4, "{cut:?}");
    // Along it, scrolling brings every card but the first clear of the edge.
    assert_eq!(cards_ringed_inside(&Root::of::<CutAtStart>()), [0]);
    assert_eq!(cards_ringed_inside(&Root::of::<InScroll>()), none);
    assert_eq!(cards_ringed_inside(&Root::of::<InList>()), none);
    assert_eq!(cards_ringed_inside(&Root::of::<InClip>()), none);
}

#[test]
fn another_key_does_not_pair() {
    let mut c = core();
    shared_scene(&mut c);
    c.commit().unwrap();
    let batch = move_shared(&mut c, Some("other"));
    assert_eq!(frame_of(&batch, 10), Some(rect(0.0, 30.0, 40.0, 40.0)));
    assert!(
        !batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Frame { id: 10, frame } if frame.origin.x.0 < 0.0))
    );
}

/// The focus inside a subtree taken out of the window while JS still holds
/// it (a component ref keeps its node until the garbage collector frees
/// it): the core blurs it, as not every platform reports that, so its `onBlur`
/// runs and its keys stop taking the app's (#4757). Put back, it is no
/// focus until a view reports taking it again.
#[test]
fn the_focus_in_a_subtree_taken_out_but_kept_is_blurred() {
    use crate::{element::JsEvent, tailwind::state::FOCUSED};
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Listen {
                id: 3,
                event: EventKind::Blur,
                enabled: true,
            },
        ],
    );
    c.commit().unwrap();
    c.set_states(3, FOCUSED);
    c.commit();
    assert!(c.has_focus_within(2));
    let blurs = |c: &mut Core<FakeEngine>| {
        let mut events = Vec::new();
        c.take_events(&mut events);
        events
            .into_iter()
            .filter(|e| matches!(e, JsEvent::Event(3, EventKind::Blur, _)))
            .count()
    };
    assert_eq!(blurs(&mut c), 0);
    // Taken out with the focus inside, not released.
    c.apply(Op::Remove {
        parent: ROOT_ID,
        child: 2,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(
        batch.items.iter().any(|i| matches!(
            i,
            MountItem::Command {
                id: 3,
                command: Command::Blur
            }
        )),
        "the platform drops it: {:?}",
        batch.items
    );
    assert_eq!(blurs(&mut c), 1, "its onBlur runs");
    assert!(!c.has_focus_within(2));
    assert!(!c.has_focus_within(3));
    // Put back: no focus, and no second blur.
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    })
    .unwrap();
    c.commit();
    assert!(!c.has_focus_within(3));
    assert_eq!(blurs(&mut c), 0);
    // A view taking it again is the focus.
    c.set_states(3, FOCUSED);
    c.commit();
    assert!(c.has_focus_within(2));
}

#[test]
fn document_keys_mount_the_measured_destination_before_the_jump() {
    use crate::scroll::KeyMove;
    for reduce_motion in [false, true] {
        let mut c = long_document(400);
        desktop_keys(&mut c, reduce_motion);
        let initial = c.commit().unwrap();
        let mut content = scroll_content_size(&initial, 2).unwrap().height.0;
        let mut applied = 0;
        for (key, row) in [(KeyMove::End, 10 + 2 * 399), (KeyMove::Start, 10)] {
            c.key_scrolled(2, key);
            let batch = c.commit().expect("the key initiates a commit");
            let made = batch
                .items
                .iter()
                .position(|i| {
                    matches!(i,
                MountItem::Create { id, .. } if *id == row)
                })
                .expect("destination row");
            let jump = batch
                .items
                .iter()
                .position(|i| {
                    matches!(
                        i,
                        MountItem::Command {
                            id: 2,
                            command: Command::ScrollTo {
                                animated: false,
                                ..
                            }
                        }
                    )
                })
                .expect("one instantaneous jump");
            assert!(made < jump);
            content = scroll_content_size(&batch, 2).map_or(content, |s| s.height.0);
            let y = scrolled_from(&batch, 0.0);
            let edge = if key == KeyMove::End {
                content - 100.0
            } else {
                0.0
            };
            assert!((y - edge).abs() < 0.5, "landed at {y}, edge {edge}");
            applied += batch
                .items
                .iter()
                .filter(|i| {
                    matches!(
                        i,
                        MountItem::ScrollBy { id: 2, .. }
                            | MountItem::Command {
                                id: 2,
                                command: Command::ScrollTo { .. }
                            }
                    )
                })
                .count() as u32;
            c.set_scroll_offset(2, point(Points::ZERO, px(y)), applied);
        }
    }
}

#[test]
fn document_keys_leave_a_later_app_scroll_in_place() {
    use crate::scroll::KeyMove;
    let mut c = long_document(400);
    desktop_keys(&mut c, false);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    c.apply(Op::Command {
        id: 2,
        command: Command::ScrollTo {
            x: Points::ZERO,
            y: px(37.0),
            animated: false,
        },
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(scrolled_from(&batch, 0.0), 37.0);
}

#[test]
fn document_keys_bind_the_end_of_a_parent_list_and_release_it_on_wheel() {
    use crate::scroll::KeyMove;
    let mut c = core();
    desktop_keys(&mut c, false);
    page(&mut c, 100.0, &[100]);
    let initial = scroll_content(&c.commit().unwrap(), 2).unwrap();
    let (mut next_id, mut cells) = (100, Vec::new());
    render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    c.commit();
    c.key_scrolled(2, KeyMove::End);
    let batch = c.commit().unwrap();
    let at = scrolled_from(&batch, 0.0);
    assert_eq!(scroll_content(&batch, 2).unwrap_or(initial), initial);
    assert_eq!(at, initial - 400.0);
    assert!(bound_items(&c, 4).contains(&99));
    c.set_scroll_offset(2, point(Points::ZERO, px(at)), 1);
    assert!(render_binds(&mut c, &mut next_id, &mut cells, 80.0) > 0);
    let measured = c.commit().unwrap();
    let end = scroll_content(&measured, 2).expect("measured rows grew") - 400.0;
    assert!(end > at);
    assert_eq!(scrolled_from(&measured, at), end);
    let applied = 1 + page_scrolls(&measured).len() as u32;
    c.set_scroll_offset(2, point(Points::ZERO, px(end)), applied);
    c.set_scroll_offset(2, point(Points::ZERO, px(end - 90.0)), applied);
    c.commit();
    c.apply(style_op(9, &[("height", StyleValue::Number(300.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(
        page_scrolls(&batch).is_empty(),
        "wheel input released the edge"
    );
}

#[test]
fn document_keys_and_commands_on_a_parent_list_follow_input_order() {
    use crate::scroll::KeyMove;
    for key_last in [false, true] {
        let mut c = core();
        desktop_keys(&mut c, false);
        page(&mut c, 100.0, &[100]);
        c.commit();
        if !key_last {
            c.key_scrolled(2, KeyMove::End);
        }
        c.apply(Op::Command {
            id: 4,
            command: Command::ScrollToIndex {
                index: 10,
                animated: false,
                automatic: false,
                view_position: crate::geometry::Percentage(0.0),
                view_offset: px(0.0),
            },
        })
        .unwrap();
        if key_last {
            c.key_scrolled(2, KeyMove::End);
        }
        let target = if key_last { 4710.0 } else { 600.0 };
        assert_eq!(page_scrolls(&c.commit().unwrap()), [(true, target)]);
        let view = &c.nodes[c.key(2).unwrap() as usize];
        assert_eq!(
            view.scroll.as_ref().unwrap().key_target(),
            key_last.then_some(target)
        );
    }
}

#[test]
fn document_keys_do_not_replay_a_list_jump_after_a_relative_key() {
    use crate::scroll::KeyMove;
    let mut c = core();
    desktop_keys(&mut c, false);
    estimated_list(&mut c);
    c.commit();
    for key in [KeyMove::End, KeyMove::Start] {
        c.key_scrolled(2, key);
        c.key_scrolled(2, key);
        assert_eq!(c.commands.iter().filter(|(id, _)| *id == 2).count(), 1);
        c.key_scrolled(2, KeyMove::Pages(-1.0));
        assert!(!c.commands.iter().any(|(id, _)| *id == 2));
    }
}

#[test]
fn document_keys_leave_a_later_relative_key_in_place_on_a_short_scroll() {
    use crate::scroll::KeyMove;
    let mut c = culled_rows(4, 50.0);
    desktop_keys(&mut c, false);
    c.key_scrolled(2, KeyMove::End);
    c.key_scrolled(2, KeyMove::Pages(-1.0));
    if let Some(batch) = c.commit() {
        assert!(page_scrolls(&batch).is_empty());
    }
}

/// An input disabled with the keyboard focus, or in a view that is, gives
/// the focus up, as does a disabled one the focus comes to: macOS and the
/// phones leave the native field editing (#7828). An input disabled without
/// the focus, or as the focus moves to an input that takes it, is told
/// nothing.
#[test]
fn a_disabled_input_gives_up_the_focus() {
    use crate::tailwind::state::FOCUSED;
    let disable = |id, on| Op::SetProp {
        id,
        prop: Prop::Native(NativeProp::Disabled(on)),
    };
    let focus = |id| Op::Command {
        id,
        command: Command::Focus,
    };
    // Input 3 is in view 2, input 6 in an overlay in it; 4 is an input and
    // 5 a view beside them.
    let setup = |focused| {
        let mut c = core();
        let mut ops = vec![];
        for (id, parent, tag) in [
            (2, ROOT_ID, Tag::View),
            (3, 2, Tag::Input),
            (4, ROOT_ID, Tag::Input),
            (5, ROOT_ID, Tag::View),
            (7, 2, Tag::Overlay),
            (6, 7, Tag::Input),
        ] {
            ops.push(Op::Create { id, tag });
            ops.push(Op::Insert {
                parent,
                child: id,
                before: None,
            });
        }
        apply(&mut c, ops);
        c.commit().unwrap();
        c.set_states(focused, FOCUSED);
        c.commit();
        c
    };
    // The focus and blur commands of a commit, in order.
    let moves = |c: &mut Core<FakeEngine>| -> Vec<(NodeId, bool)> {
        let items = c.commit().map(|b| b.items).unwrap_or_default();
        items
            .iter()
            .filter_map(|i| match i {
                MountItem::Command { id, command } => match command {
                    Command::Focus => Some((*id, true)),
                    Command::Blur => Some((*id, false)),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };
    // The input itself, and the view around it.
    for id in [3, 2] {
        let mut c = setup(3);
        c.apply(disable(id, true)).unwrap();
        assert_eq!(moves(&mut c), [(3, false)], "{id} disabled");
        c.set_states(3, 0);
        assert_eq!(moves(&mut c), [], "told once");
        // The focus comes to it after all (a dialog that closes).
        c.set_states(3, FOCUSED);
        assert_eq!(moves(&mut c), [(3, false)], "{id} is disabled");
        c.set_states(3, 0);
        c.apply(disable(id, false)).unwrap();
        c.set_states(3, FOCUSED);
        assert_eq!(moves(&mut c), [], "{id} enabled again");
    }
    // Another input, and one whose popup has the focus.
    for (focused, disabled) in [(3, 4), (6, 2)] {
        let mut c = setup(focused);
        c.apply(disable(disabled, true)).unwrap();
        assert_eq!(moves(&mut c), [], "{disabled} disabled");
    }
    // A focus of the same commit: one to an input that takes it moves it;
    // before any other, the blur. The disabled input takes none.
    for (to, expected) in [
        (4, vec![(4, true)]),
        (3, vec![(3, false)]),
        (5, vec![(3, false), (5, true)]),
    ] {
        let mut c = setup(3);
        c.apply(disable(3, true)).unwrap();
        c.apply(focus(to)).unwrap();
        assert_eq!(moves(&mut c), expected, "focus({to})");
    }
}

/// Whether the disabled input that has the focus is blurred as another one
/// is to take it: not when that one takes it at once, by a command or as it
/// mounts with `autoFocus` (a blur would hide a phone's keyboard and bring
/// it back), but when it is hidden, as Android waits until it shows and the
/// disabled one would be typed in meanwhile (#7828).
#[test]
fn a_disabled_input_keeps_the_focus_only_for_an_input_that_takes_it() {
    let blurred = |auto: bool, hide: Option<(&'static str, &'static str)>| {
        let mut c = core();
        let make = |id, parent, tag| {
            [
                Op::Create { id, tag },
                Op::Insert {
                    parent,
                    child: id,
                    before: None,
                },
            ]
        };
        apply(&mut c, make(2, ROOT_ID, Tag::Input).into());
        apply(&mut c, make(3, ROOT_ID, Tag::View).into());
        if !auto {
            apply(&mut c, make(4, 3, Tag::Input).into());
        }
        c.commit().unwrap();
        c.set_states(2, crate::tailwind::state::FOCUSED);
        c.commit();
        c.apply(Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::Disabled(true)),
        })
        .unwrap();
        if auto {
            apply(&mut c, make(4, 3, Tag::Input).into());
            c.apply(Op::SetProp {
                id: 4,
                prop: Prop::AutoFocus(true),
            })
            .unwrap();
        } else {
            c.apply(Op::Command {
                id: 4,
                command: Command::Focus,
            })
            .unwrap();
        }
        // The view around it is hidden.
        if let Some((name, value)) = hide {
            c.apply(style_op(3, &[(name, StyleValue::Str(value))]))
                .unwrap();
        }
        c.commit().unwrap().items.iter().any(|i| {
            matches!(
                i,
                MountItem::Command {
                    id: 2,
                    command: Command::Blur,
                }
            )
        })
    };
    for auto in [false, true] {
        assert!(!blurred(auto, None), "autoFocus {auto}");
        for hide in [("display", "none"), ("visibility", "hidden")] {
            assert!(blurred(auto, Some(hide)), "autoFocus {auto}, {hide:?}");
        }
    }

    // Input 3 in the tree, out of it (held by a ref), and in another
    // window (4), whose field leaves this one's its focus.
    let mut c = core();
    for (id, parent, tag) in [
        (2, ROOT_ID, Tag::Input),
        (3, ROOT_ID, Tag::Input),
        (4, ROOT_ID, Tag::Modal),
        (5, 4, Tag::Input),
    ] {
        c.apply(Op::Create { id, tag }).unwrap();
        c.apply(Op::Insert {
            parent,
            child: id,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    let key = c.key(3).unwrap();
    assert!(c.takes_text_now(key));
    c.apply(Op::Remove {
        parent: ROOT_ID,
        child: 3,
    })
    .unwrap();
    assert!(!c.takes_text_now(key));
    c.set_states(2, crate::tailwind::state::FOCUSED);
    c.commit();
    for (window, blurs) in [(false, 0), (true, 1)] {
        if window {
            c.window_ids.insert("other".into(), (4, true));
        }
        c.apply(Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::Disabled(true)),
        })
        .unwrap();
        c.mount.clear();
        c.mount.push(MountItem::Command {
            id: 5,
            command: Command::Focus,
        });
        c.blur_disabled_input();
        let blurred = |i: &&MountItem| {
            matches!(
                i,
                MountItem::Command {
                    id: 2,
                    command: Command::Blur,
                }
            )
        };
        assert_eq!(c.mount.iter().filter(blurred).count(), blurs, "{window}");
    }
}
