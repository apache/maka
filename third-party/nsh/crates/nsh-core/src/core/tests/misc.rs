use super::*;

#[test]
fn calls_into_rust_settle_their_promises_whatever_happens() {
    use crate::element::{RustCall, RustOp, ToJs};
    let op = |call, run| Op::Rust(RustOp { call, run });
    let mut c = core();
    // Run: its value.
    c.apply(op(
        1,
        RustCall::Op(Box::new(|_| Ok(Box::new(42.0f64) as Box<dyn ToJs>))),
    ))
    .unwrap();
    // A panic: its message.
    c.apply(op(2, RustCall::Op(Box::new(|_| panic!("op boom")))))
        .unwrap();
    // A method of a node that hosts no component.
    c.apply(op(3, RustCall::Method(40, Box::new(|_| None))))
        .unwrap();
    // Not applied (the script stopped): rejected.
    c.discard_ops(vec![op(
        4,
        RustCall::Op(Box::new(|_| Ok(Box::new(1.0f64) as Box<dyn ToJs>))),
    )]);
    // Call 0 (an op or method returning `()`: JS waits for nothing): run,
    // failed or discarded, no reply.
    c.apply(op(
        0,
        RustCall::Op(Box::new(|_| Ok(Box::new(()) as Box<dyn ToJs>))),
    ))
    .unwrap();
    c.apply(op(0, RustCall::Op(Box::new(|_| panic!("quiet boom")))))
        .unwrap();
    c.apply(op(0, RustCall::Method(40, Box::new(|_| None))))
        .unwrap();
    c.discard_ops(vec![op(
        0,
        RustCall::Op(Box::new(|_| Ok(Box::new(()) as Box<dyn ToJs>))),
    )]);
    let replies: Vec<_> = js_events(&mut c)
        .into_iter()
        .map(|(_, _, payload)| match payload {
            EventPayload::Native { data, .. } => data,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        replies,
        [
            serde_json::json!({ "c": 1, "v": 42 }),
            serde_json::json!({ "c": 2, "e": "op boom" }),
            serde_json::json!({ "c": 3, "e": "node 40 hosts no Rust component" }),
            serde_json::json!({ "c": 4, "e": "the script stopped before the call ran" }),
        ]
    );
}

#[test]
fn a_call_into_rust_that_is_not_async_spawns_tasks_and_makes_signals() {
    use std::rc::Rc;

    use crate::element::{RustCall, RustOp, ToJs, signal, spawn};
    let mut c = core();
    let done = Rc::new(Cell::new(0));
    let seen = done.clone();
    c.apply(Op::Rust(RustOp {
        call: 1,
        run: RustCall::Op(Box::new(move |_| {
            let count = signal(1);
            spawn(async move {
                count.update(|n| *n += 1);
                seen.set(count.get_untracked());
            });
            Ok(Box::new(()) as Box<dyn ToJs>)
        })),
    }))
    .unwrap();
    for _ in 0..10 {
        if done.get() != 0 {
            break;
        }
        c.run_component_tasks();
    }
    assert_eq!(done.get(), 2);
    let replies: Vec<_> = js_events(&mut c)
        .into_iter()
        .map(|(_, _, payload)| match payload {
            EventPayload::Native { data, .. } => data,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(replies, [serde_json::json!({ "c": 1, "v": null })]);
}

#[test]
fn tasks_that_end_leave_no_cleanup_on_their_owner() {
    use std::rc::Rc;

    use crate::element::{Owner, RustCall, RustOp, ToJs, create_root, spawn};
    let mut c = core();
    let mut call = 0;
    // Runs `f` with the graph entered, as a call into Rust does.
    let mut run = |c: &mut Core<FakeEngine>, f: Box<dyn FnOnce()>| {
        call += 1;
        let f = std::cell::RefCell::new(Some(f));
        c.apply(Op::Rust(RustOp {
            call,
            run: RustCall::Op(Box::new(move |_| {
                (f.borrow_mut().take().unwrap())();
                Ok(Box::new(()) as Box<dyn ToJs>)
            })),
        }))
        .unwrap();
    };
    let owner = Rc::new(Cell::new(Owner::detached()));
    let count = Rc::new(Cell::new(usize::MAX));
    let (made, counted) = (owner.clone(), count.clone());
    // A long-lived owner: a thousand tasks that end at once, a thousand
    // cancelled.
    run(
        &mut c,
        Box::new(move || {
            let (root, ()) = create_root(|| {
                for _ in 0..1000 {
                    spawn(async {});
                    spawn(std::future::pending::<()>()).cancel();
                }
            });
            made.set(root);
            counted.set(crate::element::reactive::cleanup_count(root));
        }),
    );
    assert_eq!(count.get(), 1000, "cancelled tasks keep no cleanup");
    c.run_component_tasks();
    assert_eq!(c.components.executor.task_count(), 0);
    let counted = count.clone();
    let root = owner.get();
    run(
        &mut c,
        Box::new(move || counted.set(crate::element::reactive::cleanup_count(root))),
    );
    assert_eq!(count.get(), 0, "finished tasks keep no cleanup");

    // A task still running ends with its owner.
    run(
        &mut c,
        Box::new(move || {
            root.run(|| spawn(std::future::pending::<()>()));
        }),
    );
    assert_eq!(c.components.executor.task_count(), 1);
    run(&mut c, Box::new(move || root.dispose()));
    assert_eq!(c.components.executor.task_count(), 0);
}

#[test]
fn values_of_calls_into_rust_that_panic_as_they_drop_stay_in_the_core() {
    use crate::element::{JsHost, JsOwned, JsValue, PropError, RustCall, RustOp, ToJs, TsTypes};
    /// Panics as it drops.
    struct Grenade;
    impl Drop for Grenade {
        fn drop(&mut self) {
            panic!("grenade");
        }
    }
    impl JsValue for Grenade {
        fn ts_type(_: &mut TsTypes) -> String {
            "null".into()
        }
        fn from_js(_: crate::element::JsIn<'_>) -> Result<Self, PropError> {
            Ok(Grenade)
        }
        fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
            Ok(JsOwned::new(host, host.null()))
        }
    }
    let mut c = core();
    // A result nobody waits for.
    c.apply(Op::Rust(RustOp {
        call: 0,
        run: RustCall::Op(Box::new(|_| Ok(Box::new(Grenade) as Box<dyn ToJs>))),
    }))
    .unwrap();
    // A method's arguments when no component takes them.
    let grenade = Grenade;
    c.apply(Op::Rust(RustOp {
        call: 0,
        run: RustCall::Method(
            40,
            Box::new(move |_| {
                let _ = &grenade;
                None
            }),
        ),
    }))
    .unwrap();
    // A call's arguments when the script stopped.
    let grenade = Grenade;
    c.discard_ops(vec![Op::Rust(RustOp {
        call: 0,
        run: RustCall::Op(Box::new(move |_| {
            let _ = &grenade;
            Err(String::new().into())
        })),
    })]);
    assert!(js_events(&mut c).is_empty());
}

/// A template's instance is the subtree the ops it stands for make: the
/// same nodes, styles, props and text, so the same mount items, whether
/// JS sent one `CreateTemplate` or every op.
#[test]
fn a_template_instance_mounts_as_its_ops_do() {
    fn template() -> crate::Template {
        use crate::TemplateProp;
        let styled = |props: &[(&str, StyleValue<'_>)]| {
            let Op::SetStyle { style, patch, .. } = style_op(0, props) else {
                unreachable!()
            };
            TemplateProp::Style(style, patch)
        };
        let mut t = crate::Template::new();
        let root = t.push_element(
            None,
            Tag::View,
            vec![
                TemplateProp::Prop(Prop::TestId(Some("card".into()))),
                styled(&[
                    ("padding", StyleValue::Number(8.0)),
                    ("width", StyleValue::Number(200.0)),
                ]),
            ],
        );
        let title = t.push_element(Some(root), Tag::Text, Vec::new());
        t.push_text(title, "Title".into());
        let row = t.push_element(
            Some(root),
            Tag::View,
            vec![styled(&[("height", StyleValue::Number(4.0))])],
        );
        let body = t.push_element(Some(row), Tag::Text, Vec::new());
        t.push_text(body, "Body".into());
        t
    }
    let insert_root = Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    };
    let mut by_ops = core();
    let mut ops = Vec::new();
    assert!(template().for_each_op(2, |op| ops.push(op)));
    let count = ops.len();
    ops.push(insert_root);
    apply(&mut by_ops, ops);
    let expected = format!("{:?}", by_ops.commit().unwrap().items);

    let mut by_template = core();
    let template = std::rc::Rc::new(template());
    apply(
        &mut by_template,
        vec![
            Op::CreateTemplate {
                id: 2,
                template: template.clone(),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(
        format!("{:?}", by_template.commit().unwrap().items),
        expected
    );
    // One op from JS where the per-op path took one per change.
    assert_eq!(by_template.work.ops, 2);
    assert_eq!(by_ops.work.ops, count as u64 + 1);
    // Another instance gets ids of its own, after the first's.
    apply(
        &mut by_template,
        vec![Op::CreateTemplate {
            id: 2 + 2 * template.len() as NodeId,
            template,
        }],
    );
    assert!(by_template.key(14).is_ok() && by_template.key(22).is_ok());
}

/// An instance whose ids would pass `u32::MAX` is refused whole.
#[test]
fn a_template_past_the_last_id_is_refused() {
    let mut t = crate::Template::new();
    let root = t.push_element(None, Tag::View, Vec::new());
    t.push_element(Some(root), Tag::View, Vec::new());
    let mut c = core();
    assert!(matches!(
        c.apply(Op::CreateTemplate {
            id: u32::MAX - 1,
            template: std::rc::Rc::new(t),
        }),
        Err(ApplyError::IdOutOfRange(_))
    ));
}

/// An instance whose first error is not fatal (its root's id is taken)
/// still reports the fatal one after it, and stops there.
#[test]
fn a_template_reports_its_fatal_error_over_an_earlier_one() {
    let mut t = crate::Template::new();
    let root = t.push_element(None, Tag::View, Vec::new());
    t.push_element(Some(root), Tag::View, Vec::new());
    t.push_element(Some(root), Tag::View, Vec::new());
    let mut c = core();
    apply(
        &mut c,
        vec![Op::Create {
            id: 2,
            tag: Tag::View,
        }],
    );
    c.set_max_nodes(3);
    // The root (2) is taken, so its create fails without being fatal. The
    // first child (4) fits the quota; the second (6) does not.
    assert_eq!(
        c.apply(Op::CreateTemplate {
            id: 2,
            template: std::rc::Rc::new(t),
        }),
        Err(ApplyError::TooManyNodes(3))
    );
}

#[test]
fn mounts_subtree_built_detached() {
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
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 4,
                text: "hello".into(),
            },
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            style_op(2, &[("padding", StyleValue::Number(10.0))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    let creates: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Create { id, kind } => Some((*id, *kind)),
            _ => None,
        })
        .collect();
    // Raw text never becomes a native view.
    assert_eq!(creates, vec![(2, ViewKind::View), (3, ViewKind::Text)]);
    let text = batch.items.iter().find_map(|i| match i {
        MountItem::Text { id: 3, text, .. } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(text.unwrap().text, "hello");
    assert_eq!(frame_of(&batch, 2), Some(rect(0.0, 0.0, 320.0, 36.0)));
    assert_eq!(frame_of(&batch, 3), Some(rect(10.0, 10.0, 300.0, 16.0)));
    assert!(c.commit().is_none(), "second commit is a no-op");
}

#[test]
fn remove_reinsert_and_release() {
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
                parent: ROOT_ID,
                child: 3,
                before: None,
            },
        ],
    );
    c.commit().unwrap();

    // Move 3 before 2: a single insert, no remove.
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 3,
        before: Some(2),
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(matches!(
        batch.items[0],
        MountItem::Insert {
            child: 3,
            before: Some(2),
            ..
        }
    ));
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Remove { .. }))
    );

    c.apply(Op::Remove {
        parent: ROOT_ID,
        child: 2,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(matches!(batch.items[0], MountItem::Remove { id: 2 }));

    // Reinserting a detached, already-created view does not recreate it.
    c.apply(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Create { .. }))
    );

    c.apply(Op::Release { id: 2 }).unwrap();
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Delete { id: 2 }))
    );
    assert_eq!(c.node_count(), 2);
    assert_eq!(
        c.apply(Op::SetText {
            id: 2,
            text: String::new()
        }),
        Err(ApplyError::UnknownNode(2))
    );
}

#[test]
fn resize_modes_fit_at_their_position() {
    use crate::{ResizeMode, geometry::size_pt, style::ObjectPosition};
    let tall = size_pt(100.0, 300.0);
    let square = size_pt(100.0, 100.0);
    let at = |mode: ResizeMode, p: &str| {
        let b = mode.fit(tall, square, ObjectPosition::parse(p).unwrap());
        (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
    };
    assert_eq!(at(ResizeMode::Cover, "center"), (0.0, -100.0, 100.0, 300.0));
    assert_eq!(at(ResizeMode::Cover, "top"), (0.0, 0.0, 100.0, 300.0));
    assert_eq!(at(ResizeMode::Cover, "bottom"), (0.0, -200.0, 100.0, 300.0));
    let half = |p: &str| {
        let b = ResizeMode::Contain.fit(
            size_pt(50.0, 100.0),
            square,
            ObjectPosition::parse(p).unwrap(),
        );
        (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0)
    };
    assert_eq!(half("left"), (0.0, 0.0, 50.0, 100.0));
    assert_eq!(half("right"), (50.0, 0.0, 50.0, 100.0));
    assert_eq!(half("25%"), (12.5, 0.0, 50.0, 100.0));
    assert_eq!(
        at(ResizeMode::Stretch, "left top"),
        (0.0, 0.0, 100.0, 100.0)
    );
    // CSS's `object-fit: none` keeps the natural size, cropped where
    // larger; `scale-down` shrinks what does not fit. Both keep the
    // natural size of what fits, at the position.
    assert_eq!(
        at(ResizeMode::Center, "center"),
        (0.0, -100.0, 100.0, 300.0)
    );
    assert_eq!(at(ResizeMode::Center, "top"), (0.0, 0.0, 100.0, 300.0));
    let shrunk = ResizeMode::ScaleDown.fit(size_pt(200.0, 400.0), square, ObjectPosition::CENTER);
    assert_eq!(
        (
            shrunk.origin.x.0,
            shrunk.origin.y.0,
            shrunk.size.width.0,
            shrunk.size.height.0
        ),
        (25.0, 0.0, 50.0, 100.0)
    );
    for mode in [ResizeMode::Center, ResizeMode::ScaleDown] {
        let small = mode.fit(size_pt(20.0, 10.0), square, ObjectPosition::CENTER);
        assert_eq!(
            (small.origin.x.0, small.origin.y.0, small.size.width.0),
            (40.0, 45.0, 20.0)
        );
        let corner = mode.fit(
            size_pt(20.0, 10.0),
            square,
            ObjectPosition::parse("right bottom").unwrap(),
        );
        assert_eq!((corner.origin.x.0, corner.origin.y.0), (80.0, 90.0));
    }
}

#[test]
fn inputs_resolve_what_return_does() {
    use crate::{SubmitBehavior as S, mount::InputConfig};
    let config = |multiline, blur_on_submit, submit_behavior| InputConfig {
        multiline,
        blur_on_submit,
        submit_behavior,
        ..InputConfig::default()
    };
    // React Native's defaults: one line submits and unfocuses, several
    // lines take line breaks; `blur_on_submit` false keeps the focus.
    assert_eq!(config(false, true, None).submit(), S::BlurAndSubmit);
    assert_eq!(config(false, false, None).submit(), S::Submit);
    assert_eq!(config(true, true, None).submit(), S::Newline);
    // `submitBehavior` wins; one line never takes line breaks.
    assert_eq!(config(true, true, Some(S::Submit)).submit(), S::Submit);
    assert_eq!(
        config(false, false, Some(S::BlurAndSubmit)).submit(),
        S::BlurAndSubmit
    );
    assert_eq!(
        config(false, true, Some(S::Newline)).submit(),
        S::BlurAndSubmit
    );
}

#[test]
fn inputs_take_their_submit_behavior() {
    let mut c = input_core();
    c.commit().unwrap();
    apply(
        &mut c,
        vec![
            Op::SetProp {
                id: 2,
                prop: Prop::Multiline(true),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::SubmitBehavior(Some(crate::SubmitBehavior::Submit)),
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert!(batch.items.iter().any(|i| matches!(i,
        MountItem::Input { id: 2, config } if config.submit() == crate::SubmitBehavior::Submit)));
}

#[test]
fn controls_dedup_and_unrelated_commits_leave_relations_clean() {
    let mut c = core();
    let (ctrl, other) = (2, 4);
    let mut list = vec![(ctrl, ROOT_ID, ""), (other, ROOT_ID, "")];
    let rows: Vec<NodeId> = (0..128u32).map(|i| 10 + 2 * i).collect();
    for &r in &rows {
        list.push((r, ROOT_ID, ""));
    }
    views(&mut c, &list);
    // Repeat every row twice to exercise order-preserving deduplication.
    let mut duped = rows.clone();
    duped.extend(rows.iter().rev().copied());
    apply(&mut c, vec![controls_op(ctrl, &duped)]);
    let first = c.commit().unwrap();
    assert_eq!(
        a11y_in(&first, ctrl).map(|a| a.controls.as_slice()),
        Some(rows.as_slice())
    );

    // An unrelated prop change does not re-emit ctrl's props.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: other,
            prop: Prop::TestId(Some("other".into())),
        }],
    );
    let second = c.commit().unwrap();
    assert_eq!(a11y_in(&second, ctrl), None);
}

#[test]
fn controls_exclude_held_modals_under_display_none() {
    let check = |batch: &MountBatch, id: NodeId, want: &[NodeId]| {
        let got = batch.items.iter().rev().find_map(|i| match i {
            MountItem::ViewProps { id: v, props } if *v == id => {
                Some(props.accessibility.controls.as_slice())
            }
            _ => None,
        });
        assert_eq!(got, Some(want));
    };

    // Initially hidden modal is held without Insert and excluded from controls.
    let mut c = core();
    let (ctrl, section, modal, panel) = (2, 4, 6, 8);
    views(&mut c, &[(ctrl, ROOT_ID, ""), (section, ROOT_ID, "")]);
    apply(
        &mut c,
        vec![
            style_op(section, &[("display", StyleValue::Str("none"))]),
            Op::Create {
                id: modal,
                tag: Tag::Modal,
            },
            Op::Insert {
                parent: section,
                child: modal,
                before: None,
            },
        ],
    );
    views(&mut c, &[(panel, modal, "")]);
    apply(&mut c, vec![controls_op(ctrl, &[modal, panel])]);
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::Insert { child, .. } if *child == modal))
    );
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ViewProps { id, .. } if *id == ctrl)),
        "initially held modal must not emit ViewProps with controls on controller"
    );
    assert!(
        c.nodes[c.key(ctrl).unwrap() as usize]
            .props
            .as_ref()
            .is_none_or(|p| p.accessibility.controls.is_empty())
    );

    // Showing the section inserts the modal and exposes both targets; hiding it
    // removes the modal natively and clears controls again.
    for (disp, want) in [
        ("flex", &[modal, panel][..]),
        ("none", &[][..]),
        ("flex", &[modal, panel][..]),
    ] {
        apply(
            &mut c,
            vec![style_op(section, &[("display", StyleValue::Str(disp))])],
        );
        check(&c.commit().unwrap(), ctrl, want);
    }
    assert!(c.commit().is_none());
}

#[test]
fn right_to_left_layouts() {
    let mut c = core();
    let n = |v: f32| StyleValue::Number(v);
    let s = |v: &'static str| StyleValue::Str(v);
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::View,
        },
        style_op(
            2,
            &[
                ("flexDirection", s("row")),
                ("width", n(300.0)),
                ("height", n(50.0)),
            ],
        ),
    ];
    // Two boxes in a row: the first with `marginStart`, the second
    // with `marginLeft`, which keeps its side right to left (CSS).
    for (id, key) in [(3, "marginStart"), (4, "marginLeft")] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(style_op(
            id,
            &[("width", n(50.0)), ("height", n(50.0)), (key, n(10.0))],
        ));
        ops.push(Op::Insert {
            parent: 2,
            child: id,
            before: None,
        });
    }
    ops.push(Op::Insert {
        parent: ROOT_ID,
        child: 2,
        before: None,
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).map(|f| f.origin.x.0), Some(10.0));
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x.0), Some(70.0));

    // The surface turns right to left: the row runs from the right.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::LayoutDirection { rtl: true }))
    );
    assert_eq!(
        frame_of(&batch, 3).map(|f| f.origin.x.0),
        Some(300.0 - 10.0 - 50.0)
    );
    assert_eq!(
        frame_of(&batch, 4).map(|f| f.origin.x.0),
        Some(300.0 - 60.0 - 50.0)
    );

    // A subtree built detached and inserted takes the direction too; an
    // explicit `direction` overrides it.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 5,
                tag: Tag::View,
            },
            style_op(
                5,
                &[
                    ("flexDirection", s("row")),
                    ("direction", s("ltr")),
                    ("height", n(20.0)),
                ],
            ),
            Op::Create {
                id: 6,
                tag: Tag::View,
            },
            style_op(
                6,
                &[
                    ("width", n(20.0)),
                    ("start", n(5.0)),
                    ("position", s("absolute")),
                ],
            ),
            Op::Insert {
                parent: 5,
                child: 6,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 5,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 6).map(|f| f.origin.x.0), Some(5.0));

    // Back to left to right.
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(false),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 3).map(|f| f.origin.x.0), Some(10.0));
    assert_eq!(frame_of(&batch, 4).map(|f| f.origin.x.0), Some(70.0));
}

#[test]
fn space_margins_are_on_the_end_side_right_to_left() {
    // Tailwind's `margin-inline-end`: the left side right to left, also
    // when the direction changes after the children are styled.
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-row space-x-4 w-[300px] h-[20px]");
    for id in [3, 4, 5] {
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::View },
                class_op(id, "size-[20px]"),
                Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    let x = |batch: &MountBatch, id| frame_of(batch, id).map(|f| f.origin.x.0);
    let batch = c.commit().unwrap();
    assert_eq!(
        [x(&batch, 3), x(&batch, 4), x(&batch, 5)],
        [Some(0.0), Some(36.0), Some(72.0)]
    );
    apply(
        &mut c,
        vec![Op::SetProp {
            id: ROOT_ID,
            prop: Prop::LayoutDirection(true),
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(
        [x(&batch, 3), x(&batch, 4), x(&batch, 5)],
        [Some(280.0), Some(244.0), Some(208.0)]
    );
}

#[test]
fn backdrop_material_survives_restyling_and_resets() {
    use crate::{BackdropMaterial, js::host::HostProps};

    let mut c = core();
    // A material alone still reaches the platform on first mount.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::BackdropMaterial(BackdropMaterial::Regular),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    assert_eq!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .backdrop_material,
        BackdropMaterial::Regular
    );
    // Restyling must preserve the platform prop.
    c.apply(style_op(
        2,
        &[("backdropFilter", StyleValue::Str("blur(30px)"))],
    ))
    .unwrap();
    assert_eq!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .backdrop_material,
        BackdropMaterial::Regular
    );
    for material in [
        BackdropMaterial::Thin,
        BackdropMaterial::Thick,
        BackdropMaterial::Chrome,
    ] {
        c.apply(Op::SetProp {
            id: 2,
            prop: Prop::BackdropMaterial(material),
        })
        .unwrap();
        assert_eq!(
            view_style_of(&c.commit().unwrap(), 2)
                .unwrap()
                .backdrop_material,
            material
        );
    }
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::BackdropMaterial(BackdropMaterial::Chrome),
    })
    .unwrap();
    assert!(c.commit().is_none());
    // The renderer uses the generated reset when the iOS prop is removed.
    c.apply(Op::SetProp {
        id: 2,
        prop: Prop::BackdropMaterial(BackdropMaterial::Chrome)
            .reset()
            .unwrap(),
    })
    .unwrap();
    let mounted = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(mounted.backdrop_material, BackdropMaterial::UltraThin);
    assert!(!mounted.effects.unwrap().backdrop_filters.is_empty());
}

#[test]
fn glass_tint_updates_and_removal_keeps_effects() {
    let mut c = core();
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
        ],
    );
    c.commit();
    let style = |tint: Option<&str>| {
        let mut props = vec![
            ("backdropFilter", StyleValue::Str("blur(12px)")),
            ("glassEffect", StyleValue::Str("regular")),
        ];
        if let Some(tint) = tint {
            props.push(("glassTintColor", StyleValue::Str(tint)));
        }
        style_op(2, &props)
    };
    c.apply(style(Some("#ff0000"))).unwrap();
    let mounted = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(mounted.glass_tint_color, Some(Color(0xff00_00ff)));
    assert_eq!(mounted.glass_effect, crate::GlassEffect::Regular);
    // A new color updates the native tint.
    c.apply(style(Some("#00ff00"))).unwrap();
    assert_eq!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .glass_tint_color,
        Some(Color(0x00ff_00ff))
    );
    // The style without the key resets it; the glass and blur effects stay.
    c.apply(style(None)).unwrap();
    let mounted = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert_eq!(mounted.glass_tint_color, None);
    assert_eq!(mounted.glass_effect, crate::GlassEffect::Regular);
    assert!(!mounted.effects.unwrap().backdrop_filters.is_empty());
}

#[test]
fn glass_interactive_updates_and_resets_without_losing_glass() {
    let mut c = core();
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
        ],
    );
    c.commit();
    let style = |interactive: Option<bool>| {
        let mut props = [
            ("backdropFilter", StyleValue::Str("blur(12px)")),
            ("glassEffect", StyleValue::Str("regular")),
        ];
        if interactive == Some(true) {
            props[1] = ("glassEffect", StyleValue::Str("regular interactive"));
        }
        style_op(2, &props)
    };
    c.apply(style(None)).unwrap();
    let mounted = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert!(!mounted.glass_interactive);
    assert_eq!(mounted.glass_effect, crate::GlassEffect::Regular);

    c.apply(style(Some(true))).unwrap();
    let mounted = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert!(mounted.glass_interactive);
    assert_eq!(mounted.glass_effect, crate::GlassEffect::Regular);

    c.apply(style(Some(false))).unwrap();
    assert!(
        !view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .glass_interactive
    );

    c.apply(style(Some(true))).unwrap();
    assert!(
        view_style_of(&c.commit().unwrap(), 2)
            .unwrap()
            .glass_interactive
    );
    // Back to the plain material: no longer interactive; glass and blur stay.
    c.apply(style(None)).unwrap();
    let mounted = view_style_of(&c.commit().unwrap(), 2).unwrap();
    assert!(!mounted.glass_interactive);
    assert_eq!(mounted.glass_effect, crate::GlassEffect::Regular);
    assert!(!mounted.effects.unwrap().backdrop_filters.is_empty());
}

#[test]
fn inline_transform_properties_replace_only_their_own() {
    // As in CSS: `scale` replaces the class's scale, `transform` its
    // `transform` functions, and its translation and rotation stay.
    use crate::TransformKind::*;
    let mut c = core();
    view_with_classes(&mut c, 2, "translate-x-2 rotate-45 scale-50 skew-x-3");
    c.apply(style_op(
        2,
        &[
            ("scale", StyleValue::Number(2.0)),
            ("transform", StyleValue::Str("skewY(10deg)")),
        ],
    ))
    .unwrap();
    let v = view_style_of(&c.commit().unwrap(), 2).unwrap();
    let ops: Vec<_> = v
        .transform
        .ops()
        .iter()
        .map(|o| (o.kind, o.value))
        .collect();
    assert_eq!(
        ops,
        [
            (TranslateX, 8.0),
            (Rotate, 45.0),
            (Scale, 2.0),
            (SkewY, 10.0)
        ]
    );
}

#[test]
fn the_apps_appearance_wins_over_the_systems() {
    use crate::platform::Appearance;
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white dark:bg-black");
    let background = |batch: &MountBatch| view_style_of(batch, 2).map(|s| s.background_color);
    assert_eq!(background(&c.commit().unwrap()), Some(Color(0xffff_ffff)));
    let appearance = |c: &mut Core<FakeEngine>, a| {
        apply(
            c,
            vec![Op::SetProp {
                id: ROOT_ID,
                prop: Prop::Appearance(a),
            }],
        )
    };
    appearance(&mut c, Appearance::Dark);
    let batch = c.commit().unwrap();
    assert_eq!(background(&batch), Some(Color(0x0000_00ff)));
    assert!(batch.items.iter().any(|i| matches!(
        i,
        MountItem::Appearance {
            appearance: Appearance::Dark
        }
    )));
    // The system turning light changes nothing; following it again does.
    c.set_class_environment(crate::tailwind::ClassEnvironment::default());
    assert!(c.commit().is_none_or(|b| background(&b).is_none()));
    c.set_class_environment(crate::tailwind::ClassEnvironment {
        dark: true,
        ..Default::default()
    });
    appearance(&mut c, Appearance::Light);
    assert_eq!(background(&c.commit().unwrap()), Some(Color(0xffff_ffff)));
    appearance(&mut c, Appearance::System);
    assert_eq!(background(&c.commit().unwrap()), Some(Color(0x0000_00ff)));
}

/// Without an `@container` around, a container query does not match (as
/// CSS), whatever the window; a view that becomes one restyles what is in
/// it.
#[test]
fn container_queries_need_a_container() {
    let mut c = core();
    view_with_classes(&mut c, 2, "w-full");
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "p-2 @sm:p-8"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            style_op(4, &[("height", StyleValue::Number(5.0))]),
            Op::Insert {
                parent: 3,
                child: 4,
                before: None,
            },
        ],
    );
    c.set_viewport(size_pt(1024.0, 768.0));
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 8.0);
    apply(&mut c, vec![class_op(2, "@container w-full")]);
    let batch = c.commit().unwrap();
    assert_eq!(frame_of(&batch, 4).unwrap().origin.x.0, 32.0);
}

#[test]
fn a_node_joining_a_group_in_a_state_reads_it() {
    let mut c = core();
    view_with_classes(&mut c, 2, "group");
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Native(NativeProp::Disabled(true)),
        }],
    );
    c.commit().unwrap();
    // A row inserted into the group after it was disabled reads its state.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-4 opacity-100 group-disabled:opacity-40"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 3).unwrap().opacity, 0.4);
    // Moved out of the group, it drops it.
    apply(
        &mut c,
        vec![Op::Insert {
            parent: ROOT_ID,
            child: 3,
            before: None,
        }],
    );
    let batch = c.commit().unwrap();
    assert_eq!(view_style_of(&batch, 3).unwrap().opacity, 1.0);
}

#[test]
fn a_groups_change_restyles_only_the_readers_of_what_changed() {
    use crate::tailwind::state::{FOCUSED, HOVERED};
    // A long list in a `group`: its hover restyles the few views that read
    // `group-hover:` of it, and looks at no row that reads nothing.
    let mut c = core();
    view_with_classes(&mut c, 2, "group");
    let rows = 400;
    let mut views = Vec::new();
    for i in 0..rows {
        views.push((1000 + 2 * i, 2, "h-4"));
        views.push((1001 + 2 * i, 1000 + 2 * i, "h-2"));
    }
    views.extend([
        (10, 2, "h-4 opacity-100 group-hover:opacity-50"),
        (11, 2, "h-4 opacity-100 group-hover:opacity-50"),
        // Reads the group's focus, not its hover.
        (12, 2, "h-4 opacity-100 group-focus:opacity-25"),
        // A named group: its readers read it alone.
        (13, 2, "group/card h-8"),
        (14, 13, "h-4 opacity-100 group-hover/card:opacity-30"),
        (15, 13, "h-4 opacity-100 group-hover:opacity-50"),
        // A nested `group` hides the outer one from the views inside it.
        (16, 2, "group h-8"),
        (17, 16, "h-4 opacity-100 group-hover:opacity-60"),
    ]);
    views_in(&mut c, &views);
    c.commit().unwrap();
    c.assert_group_readers_counted();
    let work = |c: &mut Core<FakeEngine>| c.components.group_work.replace((0, 0));

    work(&mut c);
    c.set_states(2, HOVERED);
    let batch = c.commit();
    let (looked, restyled) = work(&mut c);
    assert_eq!(opacity_of(&batch, 10), Some(0.5));
    assert_eq!(opacity_of(&batch, 11), Some(0.5));
    assert_eq!(opacity_of(&batch, 15), Some(0.5));
    assert_eq!(opacity_of(&batch, 12), None);
    assert_eq!(opacity_of(&batch, 14), None);
    assert_eq!(opacity_of(&batch, 17), None);
    // The three readers of its hover; before, all six group readers, and
    // each of the 800 rows looked at.
    assert_eq!(restyled, 3);
    assert!(looked <= 8, "{looked} nodes looked at for a hover");

    // The nested group's own hover reaches its reader.
    c.set_states(16, HOVERED);
    let batch = c.commit();
    assert_eq!(opacity_of(&batch, 17), Some(0.6));
    assert_eq!(work(&mut c).1, 1);
    // The named group's.
    c.set_states(13, HOVERED);
    let batch = c.commit();
    assert_eq!(opacity_of(&batch, 14), Some(0.3));
    assert_eq!(opacity_of(&batch, 15), None);
    assert_eq!(work(&mut c).1, 1);
    // Focused while hovered: only the reader of its focus.
    c.set_states(2, HOVERED | FOCUSED);
    let batch = c.commit();
    assert_eq!(opacity_of(&batch, 12), Some(0.25));
    assert_eq!(opacity_of(&batch, 10), None);
    assert_eq!(work(&mut c).1, 1);
    // Left: back.
    c.set_states(2, FOCUSED);
    let batch = c.commit();
    assert_eq!(opacity_of(&batch, 10), Some(1.0));
    assert_eq!(opacity_of(&batch, 15), Some(1.0));
    assert_eq!(opacity_of(&batch, 17), None);
    c.assert_group_readers_counted();
}

#[test]
fn a_part_that_is_a_group_meeting_a_pressed_control_passes_its_release_on() {
    // A part that is a group of its own joins a control already pressed,
    // or starts showing its press then: the views inside it reading its
    // `group-active:` show the press, then the release.
    for projected in [true, false] {
        let mut c = pressed_control();
        part_joins(
            &mut c,
            "group/inner h-8",
            "h-4 opacity-100 group-active/inner:opacity-50",
            projected,
        );
        let batch = c.commit();
        if !projected {
            apply(
                &mut c,
                vec![Op::SetProp {
                    id: 3,
                    prop: Prop::ProjectedActive(Some("held")),
                }],
            );
            let batch = c.commit();
            assert_eq!(opacity_of(&batch, 4), Some(0.5), "told later");
        } else {
            assert_eq!(opacity_of(&batch, 4), Some(0.5), "joined");
        }
        c.set_states(2, 0);
        let batch = c.commit();
        assert_eq!(opacity_of(&batch, 4), Some(1.0), "projected: {projected}");
        c.assert_group_readers_counted();
    }
}

#[test]
fn untracked_states_are_forgotten() {
    use crate::tailwind::state::{HOVERED, PRESSED};
    // A sidebar row: `hover:` while not selected, plain once selected.
    let mut c = core();
    view_with_classes(&mut c, 2, "bg-white hover:bg-zinc-200");
    c.commit().unwrap();
    c.set_states(2, HOVERED | PRESSED);
    c.commit().unwrap();
    // Selected: nothing reads the states, so the platform stops reporting
    // them and the pointer leaves unreported.
    apply(&mut c, vec![class_op(2, "bg-zinc-500")]);
    let batch = c.commit().unwrap();
    assert!(
        batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::TrackStates { id: 2, states: 0 }))
    );
    // Not selected again: no stale hover.
    apply(&mut c, vec![class_op(2, "bg-white hover:bg-zinc-200")]);
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 2).unwrap().background_color,
        Color(0xffff_ffff)
    );
}

#[test]
fn sibling_positions() {
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-row");
    for id in 3..6 {
        apply(
            &mut c,
            vec![
                Op::Create { id, tag: Tag::View },
                class_op(id, "w-2 h-2 bg-red-500 first:bg-green-500 last:bg-blue-500"),
                Op::Insert {
                    parent: 2,
                    child: id,
                    before: None,
                },
            ],
        );
    }
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 3).unwrap().background_color,
        Color(0x00c9_50ff)
    );
    assert_eq!(
        view_style_of(&batch, 4).unwrap().background_color,
        Color(0xfb2c_36ff)
    );
    assert_eq!(
        view_style_of(&batch, 5).unwrap().background_color,
        Color(0x2b7f_ffff)
    );
    // Removing the last child makes the middle one last.
    c.apply(Op::Remove {
        parent: 2,
        child: 5,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 4).unwrap().background_color,
        Color(0x2b7f_ffff)
    );
}

/// Wrappers in wrappers pass the outer one's place down, and content
/// styled before its wrapper joins the rows takes the wrapper's place
/// once it does.
#[test]
fn nested_wrappers_pass_the_outer_position() {
    let mut c = core();
    view_with_classes(&mut c, 2, "flex-col");
    let pass = |id| Op::SetProp {
        id,
        prop: Prop::PassPosition(true),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 3,
                tag: Tag::View,
            },
            class_op(3, "h-2"),
            Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // Outer wrapper 10, inner wrapper 11, content 12: styled while
    // detached, then the outer one joins after view 3.
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 10,
                tag: Tag::View,
            },
            pass(10),
            Op::Create {
                id: 11,
                tag: Tag::View,
            },
            pass(11),
            Op::Create {
                id: 12,
                tag: Tag::View,
            },
            class_op(12, "h-2 bg-red-500 first:bg-green-500"),
            Op::Insert {
                parent: 11,
                child: 12,
                before: None,
            },
            Op::Insert {
                parent: 10,
                child: 11,
                before: None,
            },
        ],
    );
    // Nothing mounted yet: the rows' styles wait.
    assert!(c.commit().is_none());
    c.apply(Op::Insert {
        parent: 2,
        child: 10,
        before: None,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 12).unwrap().background_color,
        Color(0xfb2c_36ff),
        "the outer wrapper is second"
    );
    // View 3 leaves: the outer wrapper is first.
    c.apply(Op::Remove {
        parent: 2,
        child: 3,
    })
    .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(
        view_style_of(&batch, 12).unwrap().background_color,
        Color(0x00c9_50ff)
    );
}

/// The accessibility state's new members and `accessibilityLevel`, from
/// their JS shapes.
#[test]
fn pressed_current_and_level_decode_from_js() {
    use crate::{
        AccessibilityCurrent, AccessibilityProp, Checked,
        js::host::{HostCx, HostProps},
    };
    let decode = |name: &str, v: serde_json::Value| {
        AccessibilityProp::decode(name, &J(v), &mut HostCx::default())
            .expect(name)
            .expect("a value")
    };
    let state = |v| match decode("accessibilityState", v) {
        AccessibilityProp::State(s) => s,
        p => panic!("{p:?}"),
    };
    let s = state(serde_json::json!({ "pressed": true, "current": "page" }));
    assert_eq!(s.pressed, Some(Checked::True));
    assert_eq!(s.current, Some(AccessibilityCurrent::Page));
    let s = state(serde_json::json!({ "pressed": "mixed", "current": true }));
    assert_eq!(s.pressed, Some(Checked::Mixed));
    assert_eq!(s.current, Some(AccessibilityCurrent::True));
    let s = state(serde_json::json!({ "pressed": false, "current": false }));
    assert_eq!(s.pressed, Some(Checked::False));
    assert_eq!(s.current, None);
    for (word, current) in [
        ("step", AccessibilityCurrent::Step),
        ("location", AccessibilityCurrent::Location),
        ("date", AccessibilityCurrent::Date),
        ("time", AccessibilityCurrent::Time),
    ] {
        let s = state(serde_json::json!({ "current": word }));
        assert_eq!(s.current, Some(current));
    }
    let s = state(serde_json::json!({ "pressed": "yes", "current": "now" }));
    assert_eq!((s.pressed, s.current), (None, None));
    for (v, level) in [
        (serde_json::json!(2), Some(2)),
        (serde_json::json!(1), Some(1)),
        (serde_json::json!(0), None),
        (serde_json::json!(-1), None),
        (serde_json::json!(1.5), None),
        (serde_json::json!("2"), None),
    ] {
        assert_eq!(
            decode("accessibilityLevel", v.clone()),
            AccessibilityProp::Level(level),
            "{v}"
        );
    }
    let role = |name: &str| match decode("role", serde_json::json!(name)) {
        AccessibilityProp::Role(r) => r,
        p => panic!("{p:?}"),
    };
    use crate::AccessibilityRole as R;
    for (name, r) in [
        ("textbox", R::Textbox),
        ("status", R::Status),
        ("group", R::Group),
        ("region", R::Region),
        ("navigation", R::Navigation),
        ("tree", R::Tree),
        ("treeitem", R::TreeItem),
        ("menuitemcheckbox", R::MenuItemCheckbox),
        ("menuitemradio", R::MenuItemRadio),
        ("dialog", R::Dialog),
        ("alertdialog", R::AlertDialog),
        ("tabpanel", R::TabPanel),
    ] {
        assert_eq!(role(name), r);
    }
}

#[test]
fn a_frame_answer_keeps_its_own_tick_until_polled() {
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll, Waker},
    };

    let mut c = core();
    let request = |c: &Core<FakeEngine>| {
        let _entered = c.components.runtime.enter();
        crate::element::next_frame()
    };
    let mut first = request(&c);
    drop(request(&c));
    c.run_component_tasks();
    let at = crate::time::now();
    c.run_frame(at);
    assert!(!c.wants_frame());

    let mut second = request(&c);
    let mut third = request(&c);
    c.run_component_tasks();
    assert!(c.wants_frame());
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(Pin::new(&mut second).poll(&mut cx), Poll::Pending);
    assert_eq!(Pin::new(&mut third).poll(&mut cx), Poll::Pending);
    let later = at + crate::time::FRAME;
    c.run_frame(later);
    assert_eq!(Pin::new(&mut first).poll(&mut cx), Poll::Ready(at));
    assert_eq!(Pin::new(&mut second).poll(&mut cx), Poll::Ready(later));
    assert_eq!(Pin::new(&mut third).poll(&mut cx), Poll::Ready(later));
    let cancelled = request(&c);
    c.run_component_tasks();
    drop(cancelled);
    assert!(!c.wants_frame());
}

#[test]
fn a_panicking_frame_waker_does_not_leave_the_tick_pending() {
    use std::{
        future::Future,
        panic::{AssertUnwindSafe, catch_unwind},
        pin::Pin,
        sync::Arc,
        task::{Context, Poll, Wake, Waker},
    };

    struct PanicOnWake;
    impl Wake for PanicOnWake {
        fn wake(self: Arc<Self>) {
            panic!("frame wake")
        }
    }

    let mut c = core();
    let request = |c: &Core<FakeEngine>| {
        let _entered = c.components.runtime.enter();
        crate::element::next_frame()
    };
    let mut answer = request(&c);
    c.run_component_tasks();
    let waker = Waker::from(Arc::new(PanicOnWake));
    let mut cx = Context::from_waker(&waker);
    assert_eq!(Pin::new(&mut answer).poll(&mut cx), Poll::Pending);

    let at = crate::time::now();
    assert!(catch_unwind(AssertUnwindSafe(|| c.run_frame(at))).is_err());
    assert!(!c.wants_frame());
    let mut next = request(&c);
    c.run_component_tasks();
    assert!(c.wants_frame());
    let later = at + crate::time::FRAME;
    c.run_frame(later);
    assert_eq!(Pin::new(&mut answer).poll(&mut cx), Poll::Ready(at));
    assert_eq!(Pin::new(&mut next).poll(&mut cx), Poll::Ready(later));
}

/// In a terminal an attachment whose width is auto keeps its content's
/// width rather than filling its text's, as an `inline-block` shrinks to
/// fit: a mention stays on the line between the words around it.
#[test]
fn an_attachment_shrinks_to_fit_in_a_terminal() {
    let mut c = core();
    c.set_environment(crate::element::Environment {
        cell: Some(size_pt(8.0, 16.0)),
        ..Default::default()
    });
    let insert = |parent, child| Op::Insert {
        parent,
        child,
        before: None,
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 3,
                text: "ab".into(),
            },
            Op::Create {
                id: 4,
                tag: Tag::View,
            },
            Op::Create {
                id: 5,
                tag: Tag::Text,
            },
            Op::CreateText {
                id: 6,
                text: "xy".into(),
            },
            insert(5, 6),
            insert(4, 5),
            insert(2, 3),
            insert(2, 4),
            insert(ROOT_ID, 2),
        ],
    );
    let mut batch = c.commit().unwrap();
    while let Some(next) = c.commit() {
        batch.items.extend(next.items);
    }
    let text = batch
        .items
        .iter()
        .rev()
        .find_map(|i| match i {
            MountItem::Text { id: 2, text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("the text is sent");
    let widths: Vec<_> = text.attachments.iter().map(|a| a.width.0).collect();
    assert_eq!(widths, vec![16.0], "two Cells, not the text's width");
}

#[test]
fn node_quota_and_dense_ids() {
    let mut c = core();
    c.set_max_nodes(3);
    // The root is one node.
    for id in 2..4 {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
    }
    assert!(matches!(
        c.apply(Op::Create {
            id: 4,
            tag: Tag::View
        }),
        Err(ApplyError::TooManyNodes(3))
    ));
    let mut c = core();
    c.set_max_nodes(1000);
    // An id that would make the id table enormous.
    let err = c
        .apply(Op::Create {
            id: 4_000_000_000,
            tag: Tag::View,
        })
        .unwrap_err();
    assert!(matches!(err, ApplyError::IdOutOfRange(_)) && err.is_fatal());
}

#[test]
fn the_id_table_follows_the_nodes_alive_not_every_id_made() {
    let mut c = core();
    // A stream of short-lived nodes with ever higher ids, as an app that
    // re-renders for hours makes them.
    let mut last = None;
    for id in (2..2_000_000).step_by(2) {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        if let Some(old) = last.replace(id) {
            c.apply(Op::Release { id: old }).unwrap();
        }
        if id % 20_000 == 0 {
            c.commit();
        }
    }
    c.commit();
    assert!(
        c.slots.pages() <= 2,
        "{} pages for {} nodes",
        c.slots.pages(),
        c.slots.len()
    );
    // The newest node and the root are still known.
    assert!(c.key(1_999_998).is_ok());
    assert!(c.key(ROOT_ID).is_ok());
}

#[test]
fn refused_urls_fail_and_send_nothing() {
    let mut c = core();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "network": { "hosts": ["cdn.example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    let image = |id, uri: &str| {
        vec![
            Op::Create {
                id,
                tag: Tag::Image,
            },
            Op::Listen {
                id,
                event: EventKind::Error,
                enabled: true,
            },
            Op::SetProp {
                id,
                prop: Prop::Source(Some(ImageSource {
                    uri: uri.into(),
                    size: None,
                    scales: ImageScales::NONE,
                    data: None,
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = image(2, "https://cdn.example.com/a.png");
    ops.extend(image(3, "https://tracker.io/pixel.gif"));
    ops.push(Op::Command {
        id: ROOT_ID,
        command: Command::StatusBar(Default::default()),
    });
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let sources: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Image { id, source, .. } => {
                Some((*id, source.as_ref().map(|s| s.uri.to_string())))
            }
            _ => None,
        })
        .collect();
    // The refused image loads nothing.
    assert_eq!(
        sources,
        [
            (2, Some("https://cdn.example.com/a.png".to_owned())),
            (3, None)
        ]
    );
    // (The tokens `core()` set go to the platform as ever.)
    assert!(!batch.items.iter().any(|i| matches!(
        i,
        MountItem::Command { command, .. } if !matches!(command, Command::Tokens(_))
    )));
    let events = js_events(&mut c);
    let [(3, EventKind::Error, EventPayload::Map(fields))] = &events[..] else {
        panic!("expected the refused image's error: {events:?}");
    };
    let field = |key| fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
    assert!(
        matches!(field("message"), Some(crate::PayloadValue::Str(m)) if m.contains("`tracker.io`"))
    );
    assert_eq!(
        field("code"),
        Some(&crate::PayloadValue::Str("ERR_ACCESS_DENIED".into()))
    );
}

/// An image or a video loads the URL the check granted, as WHATWG's parser
/// reads it: `//` takes the base's scheme, dot segments are resolved, and a
/// source naming a host the app is not granted loads nothing.
#[test]
fn media_sources_load_the_url_the_check_granted() {
    let mut c = core();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "network": { "hosts": ["docs.example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    c.set_base_url(Some("https://app.example/index.html".into()));
    let image = |id, uri: &str| {
        vec![
            Op::Create {
                id,
                tag: Tag::Image,
            },
            Op::SetProp {
                id,
                prop: Prop::Source(Some(ImageSource {
                    uri: uri.into(),
                    size: None,
                    scales: ImageScales::NONE,
                    data: None,
                })),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = image(2, "//docs.example.com/a/../x.png");
    ops.extend(image(4, "//bank.example/x.png"));
    ops.extend(image(6, "https:\\\\bank.example\\x.png"));
    ops.extend(image(8, "asset:/own.png"));
    ops.extend([
        Op::Create {
            id: 10,
            tag: Tag::Video,
        },
        Op::SetProp {
            id: 10,
            prop: Prop::Native(NativeProp::Src(Some(
                "//docs.example.com/v/../v.mp4".into(),
            ))),
        },
        Op::SetProp {
            id: 10,
            prop: Prop::Native(NativeProp::Poster(Some(
                "//docs.example.com/p/../poster.png".into(),
            ))),
        },
        Op::Insert {
            parent: ROOT_ID,
            child: 10,
            before: None,
        },
    ]);
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let images: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Image { id, source, .. } => {
                Some((*id, source.as_ref().map(|s| s.uri.to_string())))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        images,
        [
            (2, Some("https://docs.example.com/x.png".to_owned())),
            (4, None),
            (6, None),
            (8, Some("asset:/own.png".to_owned())),
        ]
    );
    let video = batch.items.iter().rev().find_map(|i| match i {
        MountItem::NativeProps {
            id: 10,
            props: crate::NativeProps::Video(p),
        } => Some(p),
        _ => None,
    });
    let video = video.expect("the video's props");
    assert_eq!(
        video.source.as_deref(),
        Some("https://docs.example.com/v.mp4")
    );
    assert_eq!(
        video.poster.as_deref(),
        Some("https://docs.example.com/poster.png")
    );
}

/// A placeholder loads the URL the check granted, as the image's source
/// does, and shows nothing when its host is not granted.
#[test]
fn placeholders_load_the_url_the_check_granted() {
    let mut c = core();
    c.set_access(Arc::new(crate::access::Access {
        declared: crate::access::Capabilities::from_json(
            &serde_json::json!({ "network": { "hosts": ["docs.example.com"] } }),
        )
        .unwrap(),
        granted: None,
    }));
    c.set_base_url(Some("https://app.example/index.html".into()));
    let placeholder = |id, uri: &str| {
        vec![
            Op::Create {
                id,
                tag: Tag::Image,
            },
            Op::SetProp {
                id,
                prop: Prop::Image(ImageProp::Placeholder(Some(ImageSource {
                    uri: uri.into(),
                    size: None,
                    scales: ImageScales::NONE,
                    data: None,
                }))),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ]
    };
    let mut ops = placeholder(2, "//docs.example.com/a/../p.png");
    ops.extend(placeholder(4, "//bank.example/p.png"));
    ops.extend(placeholder(6, "asset:/../outside.png"));
    ops.extend(placeholder(8, "asset:/inside.png"));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let placeholders: Vec<_> = batch
        .items
        .iter()
        .filter_map(|i| match i {
            MountItem::Image { id, options, .. } => {
                Some((*id, options.placeholder.as_ref().map(|s| s.uri.to_string())))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        placeholders,
        [
            (2, Some("https://docs.example.com/p.png".to_owned())),
            (4, None),
            (6, None),
            (8, Some("asset:/inside.png".to_owned())),
        ]
    );
}

/// A refusal names the host to grant, or, for a URL no host grant can
/// cover, how to write it: adding the URL itself would never grant it.
#[test]
fn refusals_name_the_host_to_grant_or_how_to_write_the_url() {
    let refusal = |uri| super::not_granted("the web page", uri, "webview.hosts");
    assert!(
        refusal("https://docs.example.com/a").contains("add `docs.example.com` to capabilities")
    );
    for uri in ["https://bank.example\\@docs.example.com/", "not a url"] {
        let message = refusal(uri);
        assert!(!message.contains("add `"), "{message}");
        assert!(message.contains("%5C"), "{message}");
    }
    // The hosts are of http(s) pages: adding `app` would grant nothing.
    let message = refusal("app-assets://app/index.html");
    assert!(!message.contains("add `"), "{message}");
    assert!(message.contains("not `app-assets:` ones"), "{message}");
}

#[test]
fn commands_unculling_buttons_extend_overflow_up_to_the_clip() {
    let mut c = core();
    apply(&mut c, add_root_node(2, Tag::Scroll));
    c.apply(class_op(2, "h-[100px]")).unwrap();
    views(
        &mut c,
        &[
            (3, 2, "h-[250px]"),
            (4, 2, "w-[140px] h-10 overflow-hidden"),
            (5, 4, "w-[100px] h-10"),
            (6, 5, "absolute top-0 -right-8 size-8"),
            (7, 5, "absolute top-0 -right-16 size-8"),
        ],
    );
    assert!(!created_in(&c.commit().unwrap()).contains(&5));
    // Inside the reclaim margin, each button stays made after its command.
    for (id, width) in [(6, 132.0), (7, 164.0)] {
        c.apply(Op::Command {
            id,
            command: Command::Focus,
        })
        .unwrap();
        let batch = c.commit().unwrap();
        assert!(created_in(&batch).contains(&id));
        assert_eq!(overflow(&batch, 5), Some(Some(rect(0.0, 0.0, width, 40.0))));
        assert_eq!(overflow(&batch, 4), None);
    }
}

#[test]
fn start_and_end_follow_the_writing_direction() {
    let s = StyleValue::Str;
    let n = StyleValue::Number;
    let item = [("width", n(50.0)), ("height", n(20.0))];
    let grid = |justify: &'static str, direction: &'static str| {
        [
            ("display", s("grid")),
            ("width", n(300.0)),
            ("height", n(100.0)),
            ("gridTemplateColumns", s("100px")),
            ("gridTemplateRows", s("40px")),
            ("justifyItems", s(justify)),
            ("alignItems", s("end")),
            ("direction", s(direction)),
        ]
    };
    let f = grid_frames(&grid("start", "ltr"), &[&item]);
    assert_eq!((f[0].origin.x.0, f[0].origin.y.0), (0.0, 20.0));
    let f = grid_frames(&grid("end", "ltr"), &[&item]);
    assert_eq!(f[0].origin.x.0, 50.0);
    // Right to left, the track is at the right and its start is its right.
    let f = grid_frames(&grid("start", "rtl"), &[&item]);
    assert_eq!(f[0].origin.x.0, 250.0);
    let f = grid_frames(&grid("end", "rtl"), &[&item]);
    assert_eq!(f[0].origin.x.0, 200.0);
    // Per item, and `self-start` / `self-end`.
    let f = grid_frames(
        &grid("start", "ltr"),
        &[&[
            ("width", n(50.0)),
            ("justifySelf", s("self-end")),
            ("alignSelf", s("start")),
        ]],
    );
    assert_eq!((f[0].origin.x.0, f[0].origin.y.0), (50.0, 0.0));
    // Tracks: `justifyContent: end` puts the column at the end.
    let mut end = grid("start", "ltr").to_vec();
    end.push(("justifyContent", s("end")));
    assert_eq!(grid_frames(&end, &[&item])[0].origin.x.0, 200.0);
    let mut end = grid("start", "rtl").to_vec();
    end.push(("justifyContent", s("end")));
    assert_eq!(grid_frames(&end, &[&item])[0].origin.x.0, 50.0);
    // In flex containers too.
    let f = grid_frames(
        &[
            ("width", n(300.0)),
            ("alignItems", s("end")),
            ("justifyContent", s("end")),
            ("height", n(100.0)),
        ],
        &[&item],
    );
    assert_eq!((f[0].origin.x.0, f[0].origin.y.0), (250.0, 80.0));
}

#[test]
fn accessibility_controls_decode_ignores_invalid_entries_with_warnings() {
    use serde_json::json;

    use crate::{
        element::ElementTarget,
        js::host::{HostCx, HostProps},
    };
    for (value, want, warns) in [
        (
            json!([{ "$node": 4 }, "bad", null, { "$node": 6 }]),
            &[4, 6][..],
            2,
        ),
        (json!(["bad", 42]), &[], 2),
        (json!("bad"), &[], 1),
        (json!(null), &[], 0),
        (json!({ "$node": 8 }), &[8], 0),
    ] {
        let mut cx = HostCx::default();
        let prop = <Prop as HostProps>::decode("accessibilityControls", &J(value), &mut cx);
        let want: Vec<_> = want.iter().copied().map(ElementTarget::of_node).collect();
        assert_eq!(
            prop,
            Some(Some(Prop::Accessibility(AccessibilityProp::Controls(want))))
        );
        assert_eq!(cx.warnings.len(), warns);
        assert!(
            cx.warnings
                .iter()
                .all(|w| w.contains("accessibilityControls"))
        );
    }
}

#[test]
fn rounding_lands_on_device_pixels() {
    // At one pixel per point, Taffy's rounding to whole points.
    for v in [0.0, 0.4, 0.5, 1.49, 120.6, -0.5] {
        assert_eq!(super::round(v, 1.0), (v + 0.5).floor(), "{v}");
    }
    assert_eq!(super::ceil_to_pixel(Points(21.333_334), 1.0), Points(22.0));
    // At 2.625: 21 points are 55.125 pixels, rounded up to 56.
    let ratio = 2.625;
    let up = super::ceil_to_pixel(Points(21.0), ratio);
    assert!((up.0 * ratio - 56.0).abs() < 1.0e-3, "{up:?}");
    // 56 pixels measured stay 56, whatever `f32` makes of `56 / 2.625`.
    let measured = Points(56.0 / ratio);
    let up = super::ceil_to_pixel(measured, ratio);
    assert!((up.0 * ratio - 56.0).abs() < 1.0e-3, "{up:?}");
    assert!((super::round(4.0, ratio) * ratio - 11.0).abs() < 1.0e-3);
    // A box under a pixel thick whose edges round to one pixel takes the
    // pixel on the side most of it is on (the later one on a tie); one of
    // no length, or of a length zero but for `f32`, takes none.
    assert_eq!(super::edges(199.5, 0.5, 1.0), (199.0, 200.0));
    assert_eq!(super::edges(10.5, 0.4, 1.0), (10.0, 11.0));
    assert_eq!(super::edges(99.75, 0.5, 1.0), (100.0, 101.0));
    assert_eq!(super::edges(0.0, 0.5, 1.0), (0.0, 1.0));
    assert_eq!(super::edges(199.5, 0.5, 2.0), (399.0, 400.0));
    assert_eq!(super::edges(10.0, 0.0, 1.0), (10.0, 10.0));
    assert_eq!(super::edges(10.0, 1.0e-5, 1.0), (10.0, 10.0));
    // A width a hair over a whole pixel is not taken back under it: the
    // text measured again in that width would no longer fit.
    assert_eq!(super::ceil_to_pixel(Points(78.000_49), 1.0), Points(79.0));
    assert_eq!(super::ceil_to_pixel(Points(78.000_49), 2.0), Points(78.5));
    let up = super::ceil_to_pixel(Points(78.000_49), ratio);
    assert!(
        up.0 >= 78.000_49 && up.0 * ratio - (78.000_49 * ratio).ceil() < 1.0e-3,
        "{up:?}"
    );
}

#[test]
fn frames_stay_on_device_pixels_at_fractional_ratios() {
    // A view 4 points down (10.5 pixels at 2.625) holding a child as tall as
    // itself: rounded to whole points, the platform rounding each frame to
    // pixels in its parent made the child 79 pixels in a 78 pixel parent.
    let ratio = 2.625;
    let mut c = core();
    at_ratio(&mut c, ratio);
    let mut ops = Vec::new();
    for (id, parent) in [(2, ROOT_ID), (3, 2), (4, 3)] {
        ops.push(Op::Create { id, tag: Tag::View });
        ops.push(Op::Insert {
            parent,
            child: id,
            before: None,
        });
    }
    ops.push(style_op(2, &[("paddingTop", StyleValue::Number(4.0))]));
    ops.push(style_op(3, &[("height", StyleValue::Number(30.0))]));
    ops.push(style_op(4, &[("height", StyleValue::Number(30.0))]));
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    let pixels = |v: Points| v.0 * ratio;
    let whole = |v: f32| (v - v.round()).abs() < 1.0e-3;
    let outer = frame_of(&batch, 3).expect("outer frame");
    let inner = frame_of(&batch, 4).expect("inner frame");
    for v in [
        outer.origin.y,
        outer.size.height,
        inner.origin.y,
        inner.size.height,
    ] {
        assert!(whole(pixels(v)), "{} pixels", pixels(v));
    }
    assert_eq!(
        pixels(outer.size.height).round(),
        pixels(inner.size.height).round()
    );
}

#[test]
fn bordered_children_sit_flush_against_snapped_borders_at_fractional_ratios() {
    use StyleValue::{Number, Str};
    for offset in [0.0, 10.2, 10.4, 10.6, 10.8] {
        let mut c = core();
        let mut ops = styled_view(
            2,
            ROOT_ID,
            &[
                ("paddingLeft", Number(offset)),
                ("paddingTop", Number(10.0)),
                ("flexDirection", Str("column")),
                ("gap", Number(12.0)),
            ],
        );
        // At 1.25x, a 38 pt pitch alternates between 32 and 33 px outer heights.
        for parent in [3, 6] {
            ops.extend(styled_view(
                parent,
                2,
                &[
                    ("width", Number(26.0)),
                    ("height", Number(26.0)),
                    ("borderWidth", Number(1.0)),
                    ("overflow", Str("hidden")),
                ],
            ));
            ops.extend(styled_view(
                parent + 1,
                parent,
                &[
                    ("position", Str("absolute")),
                    ("left", Number(0.0)),
                    ("right", Number(0.0)),
                    ("top", Number(0.0)),
                    ("bottom", Number(0.0)),
                ],
            ));
            ops.extend(styled_view(
                parent + 2,
                parent,
                &[("width", Str("100%")), ("height", Str("100%"))],
            ));
        }
        apply(&mut c, ops);
        // Reuse the same tree to catch compounding an earlier ratio's rounding.
        let mut mounted = [0.0; 2];
        for (ratio, pixels) in [
            (1.0, 1.0),
            (1.25, 1.0),
            (1.5, 1.0),
            (1.75, 1.0),
            (2.0, 2.0),
            (2.625, 2.0),
            (2.8125, 2.0),
            (1.0, 1.0),
        ] {
            at_ratio(&mut c, ratio);
            let batch = c.commit().unwrap();
            for (i, parent) in [3, 6].into_iter().enumerate() {
                if let Some(view) = view_style_of(&batch, parent) {
                    mounted[i] = view.borders.widths.top.0;
                }
                assert!((mounted[i] * ratio - pixels).abs() < 0.001);
                let p = c.measure(parent).unwrap().frame;
                for id in [parent + 1, parent + 2] {
                    let child = c.measure(id).unwrap().frame;
                    for edge in [
                        child.origin.x,
                        child.origin.y,
                        p.size.width - child.origin.x - child.size.width,
                        p.size.height - child.origin.y - child.size.height,
                    ] {
                        assert!(
                            (edge.0 * ratio - pixels).abs() < 0.001,
                            "ratio {ratio}, offset {offset}, child {id}: {edge:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn switching_to_a_terminal_restores_the_declared_border() {
    let mut c = core();
    at_ratio(&mut c, 1.5);
    apply(
        &mut c,
        styled_view(2, ROOT_ID, &[("borderWidth", StyleValue::Number(0.3))]),
    );
    c.commit().unwrap();
    let layout = c.nodes[c.key(2).unwrap() as usize].layout.unwrap();
    for (cell, width) in [(Some(size_pt(8.0, 16.0)), 0.3), (None, 1.0 / 1.5)] {
        c.set_environment(crate::element::Environment {
            pixel_ratio: 1.5,
            cell,
            ..Default::default()
        });
        drop(c.commit());
        assert_eq!(
            c.layout.style(layout).border.top,
            taffy::LengthPercentage::length(width)
        );
    }
}

#[test]
fn cached_border_classes_match_new_nodes_after_a_ratio_change() {
    let mut c = core();
    at_ratio(&mut c, 1.25);
    view_with_classes(&mut c, 2, "border w-8 h-8");
    c.commit().unwrap();
    at_ratio(&mut c, 1.5);
    view_with_classes(&mut c, 4, "border w-8 h-8");
    let batch = c.commit().unwrap();
    for id in [2, 4] {
        let layout = c.nodes[c.key(id).unwrap() as usize].layout.unwrap();
        assert_eq!(
            c.layout.style(layout).border.left,
            taffy::LengthPercentage::length(1.0 / 1.5)
        );
        assert_eq!(
            view_style_of(&batch, id).unwrap().borders.widths.left,
            px(1.0 / 1.5)
        );
    }
}

#[test]
fn half_point_rules_keep_a_device_pixel_and_their_neighbours_meet() {
    // One pixel per point (a 100% display, the headless default): the
    // rules' edges both round to one pixel, and the rules took none.
    let batch = half_point_rules(1.0);
    let frame = |id| frame_of(&batch, id).expect("frame");
    let (above, rule, below) = (frame(4), frame(5), frame(6));
    assert_eq!(rule.size.height, Points(1.0), "{rule:?}");
    // Its pixel is the one most of it is on, inside the column: the block
    // above keeps its rounded edge and the block below starts on it, with
    // no gap, as without the rule.
    assert_eq!(rule.origin.y, Points(10.0));
    assert_eq!(above.origin.y + above.size.height, Points(11.0));
    assert_eq!(below.origin.y, Points(11.0));
    let pinned = frame(7);
    assert_eq!(pinned.size.width, Points(1.0), "{pinned:?}");
    assert_eq!(pinned.origin.x + pinned.size.width, Points(200.0));
    assert_eq!(pinned.size.height, Points(260.0));
    // A child as wide as the rule is on the rule's pixel, not moved again.
    assert_eq!(frame(8), rect(0.0, 0.0, 1.0, 10.0));

    // Two pixels per point: half a point is a pixel, kept as it is.
    let batch = half_point_rules(2.0);
    let frame = |id| frame_of(&batch, id).expect("frame");
    assert_eq!(frame(5), rect(0.0, 10.5, 200.0, 0.5));
    assert_eq!(frame(6).origin.y, Points(11.0));
    assert_eq!(frame(7), rect(199.5, 40.0, 0.5, 260.0));
    assert_eq!(frame(8), rect(0.0, 0.0, 0.5, 10.0));
}

#[test]
fn static_boxes_use_taffys_containing_block() {
    let mut c = core();
    for (id, classes, parent) in [
        (2, "relative w-[300px] h-[300px] p-[40px]", ROOT_ID),
        (3, "static w-[200px] h-[100px]", 2),
        (4, "absolute top-0 left-0 size-[10px]", 3),
    ] {
        c.apply(Op::Create { id, tag: Tag::View }).unwrap();
        c.apply(class_op(id, classes)).unwrap();
        c.apply(Op::Insert {
            parent,
            child: id,
            before: None,
        })
        .unwrap();
    }
    c.commit().unwrap();
    assert_eq!(c.measure(4).unwrap().page, point(px(0.0), px(0.0)));
    assert_eq!(
        c.measure(4).unwrap().frame.origin,
        point(px(-40.0), px(-40.0))
    );
    c.apply(class_op(3, "relative w-[200px] h-[100px]"))
        .unwrap();
    c.commit().unwrap();
    assert_eq!(c.measure(4).unwrap().page, point(px(40.0), px(40.0)));
}

/// Placeholders in a row whose rendered siblings share what they leave
/// (`flexGrow`) settle on a size: sized 7 they leave the siblings 8, sized
/// 8 they leave them 7, and they must not swap between the two at every
/// layout, holding back the scroll view's content for good.
#[test]
fn placeholders_sized_by_siblings_that_share_their_room_settle() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    // In the viewport.
    ops.extend(child_view(10, 2, 50.0, &[]));
    ops.extend(child_view(12, 2, 500.0, &[]));
    // Far below it: a row 30 wide of two rendered views and two
    // placeholders, the rendered ones growing into what is left.
    ops.extend(child_view(
        20,
        2,
        16.0,
        &[
            ("width", StyleValue::Number(30.0)),
            ("flexDirection", StyleValue::Str("row")),
        ],
    ));
    for id in [22, 24] {
        ops.extend(child_view(
            id,
            20,
            16.0,
            &[("flexGrow", StyleValue::Number(1.0))],
        ));
    }
    for id in [26, 28] {
        ops.extend([
            Op::Create { id, tag: Tag::View },
            Op::Placeholder { id },
            Op::Insert {
                parent: 20,
                child: id,
                before: None,
            },
        ]);
    }
    apply(&mut c, ops);
    let batch = c.commit().unwrap();
    assert!(created_in(&batch).contains(&10));
    // Settled: another layout sizes them no more.
    c.set_scroll_offset(2, point(Points::ZERO, Points(10.0)), 0);
    c.commit();
    let width = |c: &mut Core<FakeEngine>, id| c.measure(id).unwrap().frame.size.width.0;
    let settled = (width(&mut c, 26), width(&mut c, 22));
    c.set_scroll_offset(2, point(Points::ZERO, Points(20.0)), 0);
    c.commit();
    assert_eq!((width(&mut c, 26), width(&mut c, 22)), settled);
}

#[test]
fn a_videos_fit_is_its_object_fit_unless_rust_sets_one() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Video,
            },
            style_op(2, &[("objectFit", StyleValue::Str("cover"))]),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let fit = |batch: MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::NativeProps {
                id: 2,
                props: crate::NativeProps::Video(v),
            } => Some(v.resize_mode),
            _ => None,
        })
    };
    assert_eq!(fit(c.commit().unwrap()), Some(ResizeMode::Cover));
    apply(
        &mut c,
        vec![style_op(2, &[("objectFit", StyleValue::Str("none"))])],
    );
    assert_eq!(fit(c.commit().unwrap()), Some(ResizeMode::Center));
}

#[test]
fn audio_session_reaches_the_video() {
    // A lesson's speech plays in silent mode: the prop reaches the
    // platform's player.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Video,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Native(crate::NativeProp::AudioSession(
                    crate::AudioSession::Playback,
                )),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let items = c.commit().unwrap();
    let props = items
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::NativeProps {
                id: 2,
                props: crate::NativeProps::Video(v),
            } => Some(v),
            _ => None,
        })
        .expect("the video's props");
    assert_eq!(props.audio_session, crate::AudioSession::Playback);
}

#[test]
fn unbind_without_static_sends_none() {
    let mut c = core();
    native_with_animated_prop(&mut c, Some(7));
    c.commit().unwrap();
    apply(&mut c, vec![animated_prop_op("progress", None)]);
    let batch = c.commit().unwrap();
    assert_eq!(component_props_of(&batch), vec![("progress".into(), None)]);
    assert_eq!(animation_bindings_of(&batch), Some(vec![]));
}

#[test]
fn rebinding_reuses_the_slot() {
    let mut c = core();
    native_with_animated_prop(&mut c, Some(7));
    c.commit().unwrap();
    apply(&mut c, vec![animated_prop_op("progress", Some(8))]);
    let batch = c.commit().unwrap();
    // Same table, no new names.
    assert_eq!(component_bindings_of(&batch), None);
    assert_eq!(
        animation_bindings_of(&batch),
        Some(vec![(AnimationProp::ComponentSlot(0), 8)])
    );
}

#[test]
fn late_named_component_gets_bindings() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Native,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
            animated_prop_op("progress", Some(7)),
        ],
    );
    c.commit().unwrap();
    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::Component("com.example.thing".into()),
        }],
    );
    let batch = c.commit().unwrap();
    let at = |pred: &dyn Fn(&MountItem) -> bool| batch.items.iter().position(pred).unwrap();
    let component = at(&|i| matches!(i, MountItem::Component { id: 2, .. }));
    let names = at(&|i| matches!(i, MountItem::ComponentPropSlots { id: 2, .. }));
    let bindings = at(&|i| matches!(i, MountItem::AnimationBindings { id: 2, .. }));
    assert!(component < names && names < bindings);
}

#[test]
fn a_follower_in_a_column_follows_vertically_inside_its_margins() {
    let mut c = core();
    follow_row(&mut c, true);
    let batch = c.commit().unwrap();
    // Under 4 (30), inside margins of 2; at the left, 3 wide.
    assert_eq!(frame_of(&batch, 8), Some(rect(0.0, 32.0, 3.0, 36.0)));
}

#[test]
fn shader_uniform_updates_rebind_only_when_slots_change() {
    use crate::shader::{
        ShaderUniforms,
        UniformValue::{Animated, Number},
    };

    let mut c = core();
    let uniforms = |x, y| Op::SetProp {
        id: 2,
        prop: Prop::Uniforms(ShaderUniforms(vec![("x".into(), x), ("y".into(), y)])),
    };
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::Shader,
            },
            Op::SetProp {
                id: 2,
                prop: Prop::ShaderSource(Some(
                    "struct Uniforms { x: f32, y: f32 }\n\
                     fn shade(uv: vec2f) -> vec4f { return vec4f(uv, uniforms.x, uniforms.y); }"
                        .into(),
                )),
            },
            uniforms(Number(0.0), Animated(7)),
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    // Many changes in a turn still cost one shader item.
    apply(
        &mut c,
        vec![
            uniforms(Number(1.0), Animated(7)),
            uniforms(Number(2.0), Animated(7)),
        ],
    );
    let batch = c.commit().unwrap();
    assert!(
        matches!(batch.items.as_slice(), [MountItem::Shader { id: 2, layer: Some(l) }]
        if l.uniforms[0] == 2f32.to_bits() && l.slots[0].word == 1)
    );
    apply(&mut c, vec![uniforms(Number(2.0), Animated(7))]);
    assert!(c.commit().is_none());

    // A settled animation must be replayed when its word moves, or
    // when the renderer starts a different program with the same slots.
    let binding = Some(vec![(AnimationProp::CanvasArg(0), 7)]);
    apply(&mut c, vec![uniforms(Animated(7), Number(3.0))]);
    let batch = c.commit().unwrap();
    assert_eq!(animation_bindings_of(&batch), binding);
    assert!(batch.items.iter().any(|item| matches!(item,
        MountItem::Shader { id: 2, layer: Some(l) } if l.slots[0].word == 0)));

    apply(
        &mut c,
        vec![Op::SetProp {
            id: 2,
            prop: Prop::ShaderSource(Some(
                "struct Uniforms { x: f32, y: f32 }\n\
                 fn shade(uv: vec2f) -> vec4f { return vec4f(uniforms.x, uniforms.y, uv); }"
                    .into(),
            )),
        }],
    );
    assert_eq!(animation_bindings_of(&c.commit().unwrap()), binding);
    apply(&mut c, vec![uniforms(Number(0.0), Number(3.0))]);
    assert_eq!(animation_bindings_of(&c.commit().unwrap()), Some(vec![]));
}

#[test]
fn a_pipeline_refusal_does_not_follow_a_source_to_another_node_or_lifetime() {
    let mut c = core();
    let mount = |c: &mut Core<FakeEngine>, id| {
        apply(
            c,
            vec![
                Op::Create {
                    id,
                    tag: Tag::Shader,
                },
                Op::Listen {
                    id,
                    event: EventKind::Error,
                    enabled: true,
                },
                Op::SetProp {
                    id,
                    prop: Prop::ShaderSource(Some(
                        "fn shade(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }".into(),
                    )),
                },
                Op::Insert {
                    parent: ROOT_ID,
                    child: id,
                    before: None,
                },
            ],
        );
        c.commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::Shader {
                    id: view,
                    layer: Some(layer),
                } if id == view => Some(layer.source_revision),
                _ => None,
            })
            .unwrap()
    };
    let old = mount(&mut c, 2);
    let other = mount(&mut c, 4);
    assert_eq!(c.shader_pipeline_refused(4, old), None);
    c.apply(Op::Remove {
        parent: ROOT_ID,
        child: 2,
    })
    .unwrap();
    c.commit();
    assert_eq!(c.shader_pipeline_refused(2, old), None);
    c.apply(Op::Release { id: 2 }).unwrap();
    c.commit();
    assert_eq!(c.shader_pipeline_refused(2, old), None);
    let new = mount(&mut c, 2);
    assert_eq!(c.shader_pipeline_refused(2, old), None);
    c.reattach_shader_refusals(|_, _| panic!("a released fill has no pending refusal"));
    let error = Some(EventPayload::Error {
        message: "Shader pipeline refused".into(),
    });
    assert_eq!(c.shader_pipeline_refused(2, new), error);
    assert_eq!(c.shader_pipeline_refused(4, other), error);
    let mut replacement = core();
    let current = mount(&mut replacement, 2);
    assert_eq!(replacement.shader_pipeline_refused(2, old), None);
    assert_eq!(replacement.shader_pipeline_refused(2, current), error);
}

/// A paragraph's first line starts `textIndent` in: its first word needs
/// that much more room to stay whole.
#[test]
fn the_longest_word_counts_a_paragraphs_indent() {
    let engine = WordsEngine::default();
    let mut cache = MeasureCache::default();
    // "event" 40 + 16, "aa" 16, "bbbbbbb" 56 + 16 after the line break.
    let mut cx = styled_words("event aa\nbbbbbbb");
    cx.options = crate::TextOptions::default().indent(Points(16.0));
    assert_eq!(
        min_content_width(&engine, &mut cache, &mut cx),
        Points(72.0)
    );
    let mut cx = styled_words("event aa bbbbbbb");
    cx.options = crate::TextOptions::default().indent(Points(16.0));
    assert_eq!(
        min_content_width(&engine, &mut cache, &mut cx),
        Points(56.0)
    );
}

/// A text whose lines change just ahead of its width stops being measured
/// ahead: it would be typeset twice per width.
#[test]
fn a_failed_measurement_ahead_is_not_repeated() {
    let engine = WordsEngine {
        greedy: true,
        ..WordsEngine::default()
    };
    let mut cache = MeasureCache::default();
    // A word joins the first line at 168: 8 past 160.
    let mut cx = words_context("aaaaaaaaaa bbbbbbbbbb", 0);
    measure_text(&engine, &mut cache, &mut cx, Some(100.0));
    let before = engine.measures.get();
    let size = measure_text(&engine, &mut cache, &mut cx, Some(165.0));
    assert_eq!(size, size_pt(80.0, 32.0));
    assert_eq!(
        engine.measures.get(),
        before + 2,
        "ahead, then at the width"
    );
    let before = engine.measures.get();
    let size = measure_text(&engine, &mut cache, &mut cx, Some(167.0));
    assert_eq!(size, size_pt(80.0, 32.0));
    assert_eq!(engine.measures.get(), before + 1, "at the width only");
}

#[test]
fn a_backdrop_is_pictured_again_only_when_what_is_under_it_changes() {
    let mut c = backdrop_between();
    // Over it, or in what draws over it: not in its backdrop.
    assert!(!pictures_backdrop_again(&mut c, 8, "red"));
    assert!(!pictures_backdrop_again(&mut c, 7, "red"));
    // Under it, and its ancestor's own box.
    assert!(pictures_backdrop_again(&mut c, 5, "red"));
    assert!(pictures_backdrop_again(&mut c, ROOT_ID, "red"));
}

/// A turn between two display frames ([`Core::hold_paced_mounts`]) leaves
/// the overscan waiting; the next frame's turn makes its slice (#2472).
#[test]
fn a_turn_between_frames_leaves_the_overscan_waiting() {
    let mut c = core();
    let mut ops = vec![
        Op::Create {
            id: 2,
            tag: Tag::Scroll,
        },
        style_op(2, &[("height", StyleValue::Number(100.0))]),
        Op::Insert {
            parent: ROOT_ID,
            child: 2,
            before: None,
        },
    ];
    for i in 0..400u32 {
        ops.extend(child_view(10 + i, 2, 1.0, &[]));
    }
    apply(&mut c, ops);
    c.begin_mount_turn();
    c.commit().unwrap();
    assert!(c.has_paced_mounts());
    c.begin_mount_turn();
    c.hold_paced_mounts();
    let made = c.commit().map(|b| created_in(&b)).unwrap_or_default();
    assert!(made.is_empty(), "{made:?}");
    assert!(c.has_paced_mounts());
    c.begin_mount_turn();
    let made = created_in(&c.commit().unwrap());
    assert_eq!(made.len(), super::pace::PACE_VIEWS);
}

#[test]
fn appending_beside_ranked_siblings_and_unculling_stay_linear() {
    let append_work = |n: u32, mode: &str| -> usize {
        let mut c = core();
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
            ],
        );
        match mode {
            "one_z" => {
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 3,
                            tag: Tag::View,
                        },
                        style_op(3, &[("zIndex", StyleValue::Number(10.0))]),
                        Op::Insert {
                            parent: 2,
                            child: 3,
                            before: None,
                        },
                    ],
                );
            }
            "two_sticky_unordered" => {
                // Insert two tied sticky headers out of order (second inserted at front)
                // so `ranked_ordered` starts false, then append N rank-0 rows.
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 3,
                            tag: Tag::View,
                        },
                        Op::Create {
                            id: 4,
                            tag: Tag::View,
                        },
                        Op::Create {
                            id: 5,
                            tag: Tag::View,
                        },
                        Op::Insert {
                            parent: 2,
                            child: 3,
                            before: None,
                        },
                        Op::Insert {
                            parent: 2,
                            child: 4,
                            before: None,
                        },
                        Op::Insert {
                            parent: 2,
                            child: 5,
                            before: None,
                        },
                        style_op(
                            4,
                            &[
                                ("position", StyleValue::Str("sticky")),
                                ("top", StyleValue::Number(0.0)),
                            ],
                        ),
                        style_op(
                            3,
                            &[
                                ("position", StyleValue::Str("sticky")),
                                ("top", StyleValue::Number(0.0)),
                            ],
                        ),
                    ],
                );
            }
            "removed_z" => {
                apply(
                    &mut c,
                    vec![
                        Op::Create {
                            id: 3,
                            tag: Tag::View,
                        },
                        style_op(3, &[("zIndex", StyleValue::Number(10.0))]),
                        Op::Insert {
                            parent: 2,
                            child: 3,
                            before: None,
                        },
                    ],
                );
                c.commit();
                apply(
                    &mut c,
                    vec![
                        Op::Remove {
                            parent: 2,
                            child: 3,
                        },
                        Op::Release { id: 3 },
                    ],
                );
            }
            _ => unreachable!(),
        }
        c.commit();
        c.components.placing_work.set(0);
        for i in 0..n {
            let id = 10 + i;
            c.apply(Op::Create { id, tag: Tag::View }).unwrap();
            c.apply(Op::Insert {
                parent: 2,
                child: id,
                before: None,
            })
            .unwrap();
        }
        c.commit();
        c.components.placing_work.get()
    };

    for mode in ["one_z", "two_sticky_unordered", "removed_z"] {
        let (few, many) = (append_work(400, mode), append_work(1_600, mode));
        assert!(
            many <= 5 * few.max(1),
            "mode={mode}: placing_work grew quadratically: {few} (400) -> {many} (1600)"
        );
    }

    // Unculling N rows (with and without an already-created tail anchor) stays linear.
    let uncull_work = |n: u32, tail_anchor: bool| -> usize {
        let mut c = culled_rows(n, 20.0);
        if tail_anchor {
            let tail_id = 10 + 2 * n;
            apply(
                &mut c,
                vec![
                    Op::Create {
                        id: tail_id,
                        tag: Tag::View,
                    },
                    style_op(
                        tail_id,
                        &[
                            ("height", StyleValue::Number(20.0)),
                            ("position", StyleValue::Str("sticky")),
                            ("top", StyleValue::Number(0.0)),
                        ],
                    ),
                    Op::Insert {
                        parent: 4,
                        child: tail_id,
                        before: None,
                    },
                ],
            );
            c.commit();
        }
        c.components.placing_work.set(0);
        c.set_content_culling(false);
        let batch = c.commit().unwrap();
        // Verify every row is created and inserted cleanly.
        let last_row = 10 + 2 * (n - 1);
        assert!(created_in(&batch).contains(&last_row));
        c.components.placing_work.get()
    };

    for tail_anchor in [false, true] {
        let (few, many) = (
            uncull_work(400, tail_anchor),
            uncull_work(1_600, tail_anchor),
        );
        assert!(
            many <= 5 * few.max(1),
            "tail_anchor={tail_anchor}: uncull placing_work grew quadratically: {few} (400) -> {many} (1600)"
        );
    }
}

/// Relations indexed by `Key` keep `sync_relations`, updates, description
/// restoration, and releases consistent across arbitrary orderings.
#[test]
fn relations_indexed_sync_restore_and_release() {
    let mut c = core();
    add(&mut c, 2, Tag::View, ROOT_ID, &[]);
    let n = 64u32;
    for i in 0..n {
        let src = 10 + i * 3;
        let dst = src + 1;
        let desc = src + 2;
        apply(
            &mut c,
            vec![
                Op::Create {
                    id: src,
                    tag: Tag::View,
                },
                Op::Create {
                    id: dst,
                    tag: Tag::View,
                },
                Op::Create {
                    id: desc,
                    tag: Tag::Text,
                },
                Op::Insert {
                    parent: 2,
                    child: src,
                    before: None,
                },
                Op::Insert {
                    parent: 2,
                    child: dst,
                    before: None,
                },
                Op::Insert {
                    parent: 2,
                    child: desc,
                    before: None,
                },
                Op::SetProp {
                    id: src,
                    prop: Prop::Accessibility(AccessibilityProp::Description(Some(
                        format!("own-{i}").into(),
                    ))),
                },
                Op::SetProp {
                    id: desc,
                    prop: Prop::Accessibility(AccessibilityProp::Label(Some(
                        format!("ext-{i}").into(),
                    ))),
                },
                Op::SetProp {
                    id: src,
                    prop: Prop::Accessibility(AccessibilityProp::Controls(vec![
                        crate::element::ElementTarget::of_node(dst),
                    ])),
                },
                Op::SetProp {
                    id: src,
                    prop: Prop::Accessibility(AccessibilityProp::DescribedBy(Some(
                        crate::element::ElementTarget::of_node(desc),
                    ))),
                },
            ],
        );
    }
    c.commit();
    for i in 0..n {
        let src = 10 + i * 3;
        let dst = src + 1;
        let key = c.key(src).unwrap();
        let a = &c.nodes[key as usize].props.as_ref().unwrap().accessibility;
        assert_eq!(a.controls, vec![dst]);
        assert_eq!(a.description.as_deref(), Some(format!("ext-{i}").as_str()));
    }
    // Clear DescribedBy on even indices (restores own description) and release odd indices.
    for i in 0..n {
        let src = 10 + i * 3;
        if i % 2 == 0 {
            apply(
                &mut c,
                vec![
                    Op::SetProp {
                        id: src,
                        prop: Prop::Accessibility(AccessibilityProp::DescribedBy(None)),
                    },
                    Op::SetProp {
                        id: src,
                        prop: Prop::Accessibility(AccessibilityProp::Controls(Vec::new())),
                    },
                ],
            );
        } else {
            apply(
                &mut c,
                vec![
                    Op::Remove {
                        parent: 2,
                        child: src,
                    },
                    Op::Release { id: src },
                ],
            );
        }
    }
    c.commit();
    assert!(c.relators.is_empty());
    for i in (0..n).step_by(2) {
        let src = 10 + i * 3;
        let key = c.key(src).unwrap();
        let a = &c.nodes[key as usize].props.as_ref().unwrap().accessibility;
        assert!(a.controls.is_empty());
        assert_eq!(a.description.as_deref(), Some(format!("own-{i}").as_str()));
    }
}

/// Verifies that every relayout boundary expansion (`ScrollView`, `flex-1` /
/// definite flex-basis, `w-full`/`h-full` percentages, stretched cross sizes,
/// `flexShrink: 1` with non-content minimum, out-of-flow definite boxes, and
/// nested boundaries) produces bit-for-bit identical unrounded layouts, frames,
/// and scroll content sizes to a fresh full-tree layout while keeping
/// `layout.computed` O(depth) — and never falsely contains baseline-aligned,
/// `aspectRatio`, `min-size: auto` shrinking, auto-sized `ScrollView`,
/// `flex-wrap`, `position: static`, or auto-parent `flex-1` containers.
#[test]
fn boundary_relayout_matches_full_relayout_across_containers() {
    use StyleValue::{Number, Str};

    fn make_core(w: f32, h: f32) -> Core<crate::ApproxTextEngine> {
        let mut c = Core::new(crate::ApproxTextEngine, size_pt(w, h));
        c.set_tokens(crate::element::tokens::sample());
        c
    }

    type LayoutBits = (
        u32,
        u32,
        u32,
        u32,
        [u32; 4],
        (bool, bool),
        [u32; 12],
        [u32; 2],
    );

    fn layout_bits(l: &taffy::Layout, is_scroll: bool) -> LayoutBits {
        let o = l.scrollable_overflow_rect;
        let rev = o.is_reversed();
        // `answers_alike` intentionally leaves a non-scroll box's in-box
        // `scrollable_overflow_rect` unrefreshed when overflow stays inside the
        // box (a non-scroll box only contributes overflow that leaves its box).
        let (left, right, top, bottom) = if is_scroll {
            (o.left(), o.right(), o.top(), o.bottom())
        } else {
            (
                o.left().min(0.0),
                o.right().max(l.size.width),
                o.top().min(0.0),
                o.bottom().max(l.size.height),
            )
        };
        (
            l.location.x.to_bits(),
            l.location.y.to_bits(),
            l.size.width.to_bits(),
            l.size.height.to_bits(),
            [
                left.to_bits(),
                right.to_bits(),
                top.to_bits(),
                bottom.to_bits(),
            ],
            (rev.x, rev.y),
            [
                l.padding.left.to_bits(),
                l.padding.right.to_bits(),
                l.padding.top.to_bits(),
                l.padding.bottom.to_bits(),
                l.border.left.to_bits(),
                l.border.right.to_bits(),
                l.border.top.to_bits(),
                l.border.bottom.to_bits(),
                l.margin.left.to_bits(),
                l.margin.right.to_bits(),
                l.margin.top.to_bits(),
                l.margin.bottom.to_bits(),
            ],
            [
                l.scrollbar_size.width.to_bits(),
                l.scrollbar_size.height.to_bits(),
            ],
        )
    }

    fn frame_bits(f: Bounds<Points>) -> [u32; 4] {
        [
            f.origin.x.0.to_bits(),
            f.origin.y.0.to_bits(),
            f.size.width.0.to_bits(),
            f.size.height.0.to_bits(),
        ]
    }

    fn assert_bit_identical(
        inc: &Core<crate::ApproxTextEngine>,
        fresh: &Core<crate::ApproxTextEngine>,
        ids: &[NodeId],
        label: &str,
    ) {
        for &id in ids {
            let k_inc = inc
                .key(id)
                .unwrap_or_else(|_| panic!("{label}: missing inc id {id}"));
            let k_fresh = fresh
                .key(id)
                .unwrap_or_else(|_| panic!("{label}: missing fresh id {id}"));
            let n_inc = &inc.nodes[k_inc as usize];
            let n_fresh = &fresh.nodes[k_fresh as usize];
            assert_eq!(
                frame_bits(n_inc.frame),
                frame_bits(n_fresh.frame),
                "{label}: frame mismatch on node {id}: inc={:?} fresh={:?}",
                n_inc.frame,
                n_fresh.frame
            );
            if let (Some(l_inc), Some(l_fresh)) = (n_inc.layout, n_fresh.layout) {
                let u_inc = inc.layout.unrounded_layout(l_inc);
                let u_fresh = fresh.layout.unrounded_layout(l_fresh);
                let is_scroll = n_inc.kind == Kind::Scroll;
                assert_eq!(
                    layout_bits(u_inc, is_scroll),
                    layout_bits(u_fresh, is_scroll),
                    "{label}: unrounded layout mismatch on node {id}:\n  inc={u_inc:?}\n  fresh={u_fresh:?}"
                );
            }
            let s_inc = n_inc.scroll.as_ref().and_then(|s| s.content);
            let s_fresh = n_fresh.scroll.as_ref().and_then(|s| s.content);
            assert_eq!(
                s_inc.map(|s| (s.width.0.to_bits(), s.height.0.to_bits())),
                s_fresh.map(|s| (s.width.0.to_bits(), s.height.0.to_bits())),
                "{label}: scroll content_size mismatch on node {id}: inc={s_inc:?} fresh={s_fresh:?}"
            );
        }
    }

    fn is_boundary_id(c: &Core<crate::ApproxTextEngine>, id: NodeId) -> bool {
        let k = c.key(id).unwrap();
        let l = c.nodes[k as usize].layout.unwrap();
        c.layout.is_boundary(l)
    }

    fn mk_text(
        id: NodeId,
        raw: NodeId,
        parent: NodeId,
        content: &str,
        props: &[(&str, StyleValue<'_>)],
    ) -> Vec<Op> {
        let mut ops = vec![
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: raw,
                text: content.into(),
            },
            Op::Insert {
                parent: id,
                child: raw,
                before: None,
            },
            Op::Insert {
                parent,
                child: id,
                before: None,
            },
        ];
        if !props.is_empty() {
            ops.insert(1, style_op(id, props));
        }
        ops
    }

    fn add_filler_siblings(
        ops: &mut Vec<Op>,
        ids: &mut Vec<NodeId>,
        parent: NodeId,
        base: NodeId,
        count: u32,
    ) {
        for i in 0..count {
            let id = base + i;
            ids.push(id);
            ops.extend(styled_view(id, parent, &[("height", Number(12.0))]));
        }
    }

    // -------------------------------------------------------------------------
    // Case 1: Definite-px ScrollView surrounded by 200 siblings; child grows
    // vertically so ScrollView's content_size grows from 40 -> 800.
    // -------------------------------------------------------------------------
    {
        let build = |child_h: f32, text: &str| {
            let mut ops = Vec::new();
            let mut ids = vec![ROOT_ID, 2, 3, 4, 5, 6];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("flexDirection", Str("row")),
                    ("width", Number(800.0)),
                    ("height", Number(600.0)),
                ],
            ));
            ops.extend(styled_view(
                3,
                2,
                &[("width", Number(200.0)), ("height", Number(600.0))],
            ));
            add_filler_siblings(&mut ops, &mut ids, 3, 1000, 200);
            ops.push(Op::Create {
                id: 4,
                tag: Tag::Scroll,
            });
            ops.push(style_op(
                4,
                &[("width", Number(300.0)), ("height", Number(200.0))],
            ));
            ops.push(Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            });
            ops.extend(styled_view(5, 4, &[("height", Number(child_h))]));
            ops.extend(mk_text(6, 7, 5, text, &[]));
            (ops, ids)
        };
        let (ops, ids) = build(40.0, "short");
        let mut inc = make_core(800.0, 600.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            is_boundary_id(&inc, 4),
            "definite-px ScrollView must be a boundary"
        );

        inc.layout.computed = 0;
        apply(
            &mut inc,
            vec![
                style_op(5, &[("height", Number(800.0))]),
                Op::SetText {
                    id: 7,
                    text: "much longer scrolled content line".into(),
                },
            ],
        );
        let batch = inc.commit().unwrap();
        assert!(
            inc.layout.computed <= 10,
            "definite-px ScrollView relayout should be O(depth), got {}",
            inc.layout.computed
        );
        assert_eq!(scroll_content_size(&batch, 4), Some(size_pt(300.0, 800.0)));

        let (fresh_ops, _) = build(800.0, "much longer scrolled content line");
        let mut fresh = make_core(800.0, 600.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case1_definite_scrollview");
    }

    // -------------------------------------------------------------------------
    // Case 2: Dashboard split layout (Sidebar with 200 items + flex-1 MainCol
    // -> fixed TopBar + flex-1 min-h-0 ScrollView -> wrapping text).
    // -------------------------------------------------------------------------
    {
        let build = |body_text: &str| {
            let mut ops = Vec::new();
            let mut ids = vec![ROOT_ID, 2, 3, 4, 5, 6, 7, 8];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[("flexDirection", Str("row")), ("flex", Number(1.0))],
            ));
            ops.extend(styled_view(3, 2, &[("width", Number(220.0))]));
            add_filler_siblings(&mut ops, &mut ids, 3, 2000, 200);
            ops.extend(styled_view(
                4,
                2,
                &[("flex", Number(1.0)), ("minWidth", Number(0.0))],
            ));
            ops.extend(styled_view(5, 4, &[("height", Number(56.0))]));
            ops.push(Op::Create {
                id: 6,
                tag: Tag::Scroll,
            });
            ops.push(style_op(
                6,
                &[("flex", Number(1.0)), ("minHeight", Number(0.0))],
            ));
            ops.push(Op::Insert {
                parent: 4,
                child: 6,
                before: None,
            });
            ops.extend(styled_view(7, 6, &[("padding", Number(12.0))]));
            ops.extend(mk_text(8, 9, 7, body_text, &[]));
            (ops, ids)
        };
        let (ops, ids) = build("One line");
        let mut inc = make_core(800.0, 600.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            is_boundary_id(&inc, 3),
            "stretched fixed-width sidebar must be a boundary"
        );
        assert!(
            is_boundary_id(&inc, 4),
            "flex-1 main column must be a boundary"
        );
        assert!(
            is_boundary_id(&inc, 5),
            "fixed-height topbar must be a boundary"
        );
        assert!(
            is_boundary_id(&inc, 6),
            "flex-1 ScrollView must be a boundary"
        );

        let long_text = "word ".repeat(300);
        inc.layout.computed = 0;
        apply(
            &mut inc,
            vec![Op::SetText {
                id: 9,
                text: long_text.clone(),
            }],
        );
        let batch = inc.commit().unwrap();
        assert!(
            inc.layout.computed <= 12,
            "flex-1 ScrollView content growth should stay inside ScrollView, got {} layouts",
            inc.layout.computed
        );
        assert!(
            scroll_content_size(&batch, 6).is_some_and(|s| s.height.0 > 100.0),
            "flex-1 ScrollView must emit updated ScrollContent"
        );

        let (fresh_ops, _) = build(&long_text);
        let mut fresh = make_core(800.0, 600.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case2_flex1_scrollview_grow");

        // Shrink back and verify bit-identical again.
        inc.layout.computed = 0;
        apply(
            &mut inc,
            vec![Op::SetText {
                id: 9,
                text: "Back to short".into(),
            }],
        );
        inc.commit();
        assert!(inc.layout.computed <= 12);
        let (fresh_ops2, _) = build("Back to short");
        let mut fresh2 = make_core(800.0, 600.0);
        apply(&mut fresh2, fresh_ops2);
        fresh2.commit();
        assert_bit_identical(&inc, &fresh2, &ids, "case2_flex1_scrollview_shrink");
    }

    // -------------------------------------------------------------------------
    // Case 3: w-full h-full ScrollView with 200 fixed-height rows; mutating
    // text inside row #100 stays O(1) inside row #100 alone.
    // -------------------------------------------------------------------------
    {
        let build = |row100_text: &str| {
            let mut ops = Vec::new();
            let mut ids = vec![ROOT_ID, 2];
            ops.push(Op::Create {
                id: 2,
                tag: Tag::Scroll,
            });
            ops.push(style_op(
                2,
                &[("width", Str("100%")), ("height", Str("100%"))],
            ));
            ops.push(Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            });
            for i in 0..200u32 {
                let row = 10 + i * 4;
                let col = row + 1;
                let txt = row + 2;
                let raw = row + 3;
                ids.extend([row, col, txt]);
                ops.extend(styled_view(
                    row,
                    2,
                    &[("flexDirection", Str("row")), ("height", Number(44.0))],
                ));
                ops.extend(styled_view(
                    col,
                    row,
                    &[("flex", Number(1.0)), ("minWidth", Number(0.0))],
                ));
                let label = if i == 100 { row100_text } else { "Row label" };
                ops.extend(mk_text(txt, raw, col, label, &[]));
            }
            (ops, ids)
        };
        let (ops, ids) = build("Row 100");
        let mut inc = make_core(800.0, 600.0);
        apply(&mut inc, ops);
        inc.commit();
        let row100 = 10 + 100 * 4;
        let col100 = row100 + 1;
        let raw100 = row100 + 3;
        assert!(
            is_boundary_id(&inc, 2),
            "w-full h-full ScrollView must be a boundary"
        );
        assert!(
            is_boundary_id(&inc, row100),
            "fixed-height row in ScrollView must be a boundary"
        );
        assert!(
            is_boundary_id(&inc, col100),
            "flex-1 col in fixed-height row must be a boundary"
        );

        inc.layout.computed = 0;
        apply(
            &mut inc,
            vec![Op::SetText {
                id: raw100,
                text: "Updated row 100 text content".into(),
            }],
        );
        inc.commit();
        assert!(
            inc.layout.computed <= 8,
            "single row edit in 200-row w-full h-full ScrollView should be O(depth), got {}",
            inc.layout.computed
        );

        let (fresh_ops, _) = build("Updated row 100 text content");
        let mut fresh = make_core(800.0, 600.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case3_wfull_hfull_scroll_row");
    }

    // -------------------------------------------------------------------------
    // Case 4: Fixed-size cards with flexShrink: 1.0 + overflow: hidden /
    // min-w-0 min-h-0 (including inside an auto-sized parent!).
    // -------------------------------------------------------------------------
    {
        let build = |inner_h: f32, txt: &str| {
            let mut ops = Vec::new();
            let mut ids = vec![ROOT_ID, 2, 3, 4, 5];
            // Auto-sized row container (neither width nor height is definite).
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("flexDirection", Str("row")),
                    ("alignSelf", Str("flex-start")),
                ],
            ));
            add_filler_siblings(&mut ops, &mut ids, 2, 3000, 100);
            ops.extend(styled_view(
                3,
                2,
                &[
                    ("width", Number(140.0)),
                    ("height", Number(60.0)),
                    ("flexShrink", Number(1.0)),
                    ("minWidth", Number(0.0)),
                    ("minHeight", Number(0.0)),
                    ("overflow", Str("hidden")),
                ],
            ));
            ops.extend(styled_view(4, 3, &[("height", Number(inner_h))]));
            ops.extend(mk_text(5, 6, 4, txt, &[]));
            (ops, ids)
        };
        let (ops, ids) = build(20.0, "KPI 1");
        let mut inc = make_core(800.0, 600.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            is_boundary_id(&inc, 3),
            "fixed card with flexShrink:1 + min-0 + overflow:hidden must be a boundary"
        );

        inc.layout.computed = 0;
        apply(
            &mut inc,
            vec![
                style_op(4, &[("height", Number(300.0))]),
                Op::SetText {
                    id: 6,
                    text: "KPI 999999999 overflowing clipped box".into(),
                },
            ],
        );
        inc.commit();
        assert!(
            inc.layout.computed <= 16,
            "overflowing inside overflow:hidden fixed card should stay contained, got {}",
            inc.layout.computed
        );

        let (fresh_ops, _) = build(300.0, "KPI 999999999 overflowing clipped box");
        let mut fresh = make_core(800.0, 600.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case4_shrink1_clipped_card");
    }

    // -------------------------------------------------------------------------
    // Case 5: Nested boundaries + overflow escalation from visible inner box
    // into outer ScrollView boundary (sidebar's 200 items stay untouched).
    // -------------------------------------------------------------------------
    {
        let build = |child_h: f32| {
            let mut ops = Vec::new();
            let mut ids = vec![ROOT_ID, 2, 3, 4, 5, 6];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[("flexDirection", Str("row")), ("flex", Number(1.0))],
            ));
            ops.extend(styled_view(3, 2, &[("width", Number(200.0))]));
            add_filler_siblings(&mut ops, &mut ids, 3, 4000, 200);
            ops.push(Op::Create {
                id: 4,
                tag: Tag::Scroll,
            });
            ops.push(style_op(4, &[("flex", Number(1.0))]));
            ops.push(Op::Insert {
                parent: 2,
                child: 4,
                before: None,
            });
            ops.extend(styled_view(
                5,
                4,
                &[("width", Number(120.0)), ("height", Number(50.0))],
            ));
            ops.extend(styled_view(6, 5, &[("height", Number(child_h))]));
            (ops, ids)
        };
        let (ops, ids) = build(10.0);
        let mut inc = make_core(800.0, 600.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(is_boundary_id(&inc, 4));
        assert!(is_boundary_id(&inc, 5));

        // Step A: stays inside inner box 5 (10 -> 35 <= 50).
        inc.layout.computed = 0;
        apply(&mut inc, vec![style_op(6, &[("height", Number(35.0))])]);
        inc.commit();
        assert!(
            inc.layout.computed <= 6,
            "within inner boundary, got {}",
            inc.layout.computed
        );
        let (fresh_a, _) = build(35.0);
        let mut fa = make_core(800.0, 600.0);
        apply(&mut fa, fresh_a);
        fa.commit();
        assert_bit_identical(&inc, &fa, &ids, "case5_nested_within");

        // Step B: overflows inner box 5 (35 -> 600 > 50) -> escalates to ScrollView 4,
        // still never touching sidebar 3's 200 items!
        inc.layout.computed = 0;
        apply(&mut inc, vec![style_op(6, &[("height", Number(600.0))])]);
        let batch = inc.commit().unwrap();
        assert!(
            inc.layout.computed <= 12,
            "escalation to outer ScrollView should not touch sidebar, got {}",
            inc.layout.computed
        );
        assert_eq!(scroll_content_size(&batch, 4), Some(size_pt(600.0, 600.0)));
        let (fresh_b, _) = build(600.0);
        let mut fb = make_core(800.0, 600.0);
        apply(&mut fb, fresh_b);
        fb.commit();
        assert_bit_identical(&inc, &fb, &ids, "case5_nested_escalate");
    }

    // -------------------------------------------------------------------------
    // Case 6: Negative soundness tests — MUST NOT falsely contain and MUST match
    // fresh full-tree layout bit-for-bit!
    // -------------------------------------------------------------------------

    // 6a. alignItems: baseline
    {
        let build = |fs: f32| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 4, 6];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("flexDirection", Str("row")),
                    ("alignItems", Str("baseline")),
                ],
            ));
            ops.extend(styled_view(
                3,
                2,
                &[("width", Number(100.0)), ("height", Number(60.0))],
            ));
            ops.extend(mk_text(4, 5, 3, "Base", &[("fontSize", Number(fs))]));
            ops.extend(mk_text(6, 7, 2, "Peer", &[("fontSize", Number(14.0))]));
            (ops, ids)
        };
        let (ops, ids) = build(10.0);
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 3),
            "baseline-aligned box must NOT be a boundary"
        );
        apply(&mut inc, vec![style_op(4, &[("fontSize", Number(28.0))])]);
        inc.commit();
        let (fresh_ops, _) = build(28.0);
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6a_baseline");
    }

    // 6b. aspectRatio
    {
        let build = |txt: &str| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 5];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("width", Number(100.0)),
                    ("aspectRatio", Number(2.0)),
                    ("minHeight", Str("auto")),
                ],
            ));
            ops.extend(mk_text(3, 4, 2, txt, &[]));
            ops.extend(styled_view(5, ROOT_ID, &[("height", Number(20.0))]));
            (ops, ids)
        };
        let (ops, ids) = build("hi");
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 2),
            "aspectRatio container must NOT be a boundary"
        );
        let long = "wrapping text ".repeat(20);
        apply(
            &mut inc,
            vec![Op::SetText {
                id: 4,
                text: long.clone(),
            }],
        );
        inc.commit();
        let (fresh_ops, _) = build(&long);
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6b_aspect_ratio");
    }

    // 6c. overflow: visible + minWidth: auto + flexShrink: 1.0 (CSS Flexbox §4.5)
    {
        let build = |txt: &str| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 4, 6];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("flexDirection", Str("row")),
                    ("width", Number(140.0)),
                    ("height", Number(60.0)),
                ],
            ));
            ops.extend(styled_view(
                3,
                2,
                &[
                    ("width", Number(100.0)),
                    ("height", Number(50.0)),
                    ("flexShrink", Number(1.0)),
                    ("minWidth", Str("auto")),
                ],
            ));
            ops.extend(mk_text(4, 5, 3, txt, &[]));
            ops.extend(styled_view(
                6,
                2,
                &[
                    ("width", Number(100.0)),
                    ("height", Number(50.0)),
                    ("flexShrink", Number(1.0)),
                ],
            ));
            (ops, ids)
        };
        let (ops, ids) = build("a");
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 3),
            "overflow:visible + minWidth:auto + flexShrink:1 must NOT be a boundary"
        );
        apply(
            &mut inc,
            vec![Op::SetText {
                id: 5,
                text: "UnbreakableLongToken".into(),
            }],
        );
        inc.commit();
        let (fresh_ops, _) = build("UnbreakableLongToken");
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6c_min_auto_shrink");
    }

    // 6d. Auto-sized ScrollView (height: auto) must NOT be a boundary
    {
        let build = |h: f32| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 4];
            ops.push(Op::Create {
                id: 2,
                tag: Tag::Scroll,
            });
            ops.push(Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            });
            ops.extend(styled_view(3, 2, &[("height", Number(h))]));
            ops.extend(styled_view(4, ROOT_ID, &[("height", Number(30.0))]));
            (ops, ids)
        };
        let (ops, ids) = build(40.0);
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 2),
            "auto-height ScrollView must NOT be a boundary"
        );
        apply(&mut inc, vec![style_op(3, &[("height", Number(180.0))])]);
        inc.commit();
        let (fresh_ops, _) = build(180.0);
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6d_auto_scrollview");
    }

    // 6e. flexWrap: wrap with stretched auto-cross-size child
    {
        let build = |h: f32| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 4, 5];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("flexDirection", Str("row")),
                    ("flexWrap", Str("wrap")),
                    ("width", Number(200.0)),
                    ("height", Number(200.0)),
                ],
            ));
            ops.extend(styled_view(3, 2, &[("width", Number(150.0))]));
            ops.extend(styled_view(4, 3, &[("height", Number(h))]));
            ops.extend(styled_view(
                5,
                2,
                &[("width", Number(150.0)), ("height", Number(20.0))],
            ));
            (ops, ids)
        };
        let (ops, ids) = build(30.0);
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 3),
            "wrapped auto-cross child must NOT be a boundary"
        );
        apply(&mut inc, vec![style_op(4, &[("height", Number(90.0))])]);
        inc.commit();
        let (fresh_ops, _) = build(90.0);
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6e_flex_wrap");
    }

    // 6f. position: static container with position: absolute descendant
    {
        let build = |txt: &str| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 4, 5];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[("width", Number(300.0)), ("height", Number(200.0))],
            ));
            ops.extend(styled_view(
                3,
                2,
                &[
                    ("position", Str("static")),
                    ("width", Number(100.0)),
                    ("height", Number(100.0)),
                ],
            ));
            ops.extend(styled_view(
                4,
                3,
                &[("position", Str("absolute")), ("right", Number(0.0))],
            ));
            ops.extend(mk_text(5, 6, 4, txt, &[]));
            (ops, ids)
        };
        let (ops, ids) = build("hi");
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 3),
            "position:static must NOT be a boundary"
        );
        apply(
            &mut inc,
            vec![Op::SetText {
                id: 6,
                text: "much wider absolute label".into(),
            }],
        );
        inc.commit();
        let (fresh_ops, _) = build("much wider absolute label");
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6f_static_absolute");
    }

    // 6g. flex-1 inside an auto-sized flex-row parent (shrink-to-fit reads child)
    {
        let build = |txt: &str| {
            let mut ops = Vec::new();
            let ids = vec![ROOT_ID, 2, 3, 4, 6];
            ops.extend(styled_view(
                2,
                ROOT_ID,
                &[
                    ("flexDirection", Str("row")),
                    ("alignSelf", Str("flex-start")),
                ],
            ));
            ops.extend(styled_view(
                3,
                2,
                &[("flex", Number(1.0)), ("height", Number(40.0))],
            ));
            ops.extend(mk_text(4, 5, 3, txt, &[]));
            ops.extend(styled_view(
                6,
                2,
                &[("width", Number(40.0)), ("height", Number(40.0))],
            ));
            (ops, ids)
        };
        let (ops, ids) = build("x");
        let mut inc = make_core(400.0, 300.0);
        apply(&mut inc, ops);
        inc.commit();
        assert!(
            !is_boundary_id(&inc, 3),
            "flex-1 inside auto-width parent must NOT be a boundary"
        );
        apply(
            &mut inc,
            vec![Op::SetText {
                id: 5,
                text: "expanded content widens parent".into(),
            }],
        );
        inc.commit();
        let (fresh_ops, _) = build("expanded content widens parent");
        let mut fresh = make_core(400.0, 300.0);
        apply(&mut fresh, fresh_ops);
        fresh.commit();
        assert_bit_identical(&inc, &fresh, &ids, "case6g_flex1_in_auto_parent");
    }

    // -------------------------------------------------------------------------
    // Case 7: Seeded randomized container matrix (40 trees × 3 mutations)
    // -------------------------------------------------------------------------
    let mut seed: u64 = 0x51a7_b0ad_1337_c0de;
    let mut next_u64 = || {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    for trial in 0..40u32 {
        let dir_row = next_u64() % 2 == 0;
        let wrap = next_u64() % 4 == 0;
        let baseline = next_u64() % 6 == 0;
        let parent_auto = next_u64() % 4 == 0;
        let child_kind = (next_u64() % 7) as u8;
        let child_scroll = next_u64() % 3 == 0;
        let child_clip = next_u64() % 3 == 0;
        let min_auto = next_u64() % 4 == 0;

        let build_trial = |leaf_text: &str, leaf_h: f32, extra: bool| {
            let mut ops = Vec::new();
            let mut ids = vec![ROOT_ID, 2, 3, 4, 5, 8];
            let mut p_props: Vec<(&str, StyleValue<'_>)> =
                vec![("flexDirection", Str(if dir_row { "row" } else { "column" }))];
            if wrap {
                p_props.push(("flexWrap", Str("wrap")));
            }
            if baseline {
                p_props.push(("alignItems", Str("baseline")));
            }
            if !parent_auto {
                p_props.push(("width", Number(360.0)));
                p_props.push(("height", Number(240.0)));
            } else {
                p_props.push(("alignSelf", Str("flex-start")));
            }
            ops.extend(styled_view(2, ROOT_ID, &p_props));

            let mut c_props: Vec<(&str, StyleValue<'_>)> = Vec::new();
            match child_kind {
                0 => {
                    c_props.push(("width", Number(140.0)));
                    c_props.push(("height", Number(80.0)));
                }
                1 => {
                    c_props.push(("width", Number(140.0)));
                    c_props.push(("height", Number(80.0)));
                    c_props.push(("flexShrink", Number(1.0)));
                }
                2 => {
                    c_props.push(("flex", Number(1.0)));
                }
                3 => {
                    c_props.push(("width", Str("50%")));
                    c_props.push(("height", Str("100%")));
                }
                4 => {
                    c_props.push(("position", Str("absolute")));
                    c_props.push(("left", Number(10.0)));
                    c_props.push(("right", Number(10.0)));
                    c_props.push(("top", Number(10.0)));
                    c_props.push(("bottom", Number(10.0)));
                }
                5 => {
                    c_props.push(("width", Number(120.0)));
                    c_props.push(("aspectRatio", Number(1.5)));
                }
                _ => {
                    c_props.push(("flexBasis", Str("40%")));
                    c_props.push(("flexGrow", Number(1.0)));
                    c_props.push(("flexShrink", Number(1.0)));
                }
            }
            if min_auto {
                c_props.push(("minWidth", Str("auto")));
                c_props.push(("minHeight", Str("auto")));
            }
            if child_clip {
                c_props.push(("overflow", Str("hidden")));
            }
            ops.push(Op::Create {
                id: 3,
                tag: if child_scroll { Tag::Scroll } else { Tag::View },
            });
            ops.push(style_op(3, &c_props));
            ops.push(Op::Insert {
                parent: 2,
                child: 3,
                before: None,
            });

            ops.extend(styled_view(4, 3, &[("height", Number(leaf_h))]));
            ops.extend(mk_text(5, 6, 4, leaf_text, &[]));
            if extra {
                ids.push(7);
                ops.extend(styled_view(
                    7,
                    3,
                    &[("height", Number(150.0)), ("width", Number(220.0))],
                ));
            }
            ops.extend(styled_view(
                8,
                2,
                &[("width", Number(100.0)), ("height", Number(60.0))],
            ));
            (ops, ids)
        };

        let (ops, _) = build_trial("init", 24.0, false);
        let mut inc = make_core(500.0, 400.0);
        apply(&mut inc, ops);
        inc.commit();

        // Mutation 1: grow text + height
        let long_s = "alpha beta gamma ".repeat(8);
        apply(
            &mut inc,
            vec![
                Op::SetText {
                    id: 6,
                    text: long_s.clone(),
                },
                style_op(4, &[("height", Number(160.0))]),
            ],
        );
        inc.commit();
        let (f1, ids1) = build_trial(&long_s, 160.0, false);
        let mut fresh1 = make_core(500.0, 400.0);
        apply(&mut fresh1, f1);
        fresh1.commit();
        assert_bit_identical(&inc, &fresh1, &ids1, &format!("trial_{trial}_mut1"));

        // Mutation 2: insert overflowing sibling inside container 3
        apply(
            &mut inc,
            styled_view(7, 3, &[("height", Number(150.0)), ("width", Number(220.0))]),
        );
        inc.commit();
        let (f2, ids2) = build_trial(&long_s, 160.0, true);
        let mut fresh2 = make_core(500.0, 400.0);
        apply(&mut fresh2, f2);
        fresh2.commit();
        assert_bit_identical(&inc, &fresh2, &ids2, &format!("trial_{trial}_mut2"));

        // Mutation 3: shrink text + height back
        apply(
            &mut inc,
            vec![
                Op::SetText {
                    id: 6,
                    text: "ok".into(),
                },
                style_op(4, &[("height", Number(18.0))]),
            ],
        );
        inc.commit();
        let (f3, ids3) = build_trial("ok", 18.0, true);
        let mut fresh3 = make_core(500.0, 400.0);
        apply(&mut fresh3, f3);
        fresh3.commit();
        assert_bit_identical(&inc, &fresh3, &ids3, &format!("trial_{trial}_mut3"));
    }
}

/// Commits are timed by phase only while asked, and the phases add up to
/// no more than the commit took.
#[test]
fn commit_phases_are_timed_only_when_asked() {
    use std::time::Duration;
    let mut c = core();
    view_with_classes(&mut c, 2, "p-4 bg-red-500");
    c.commit().unwrap();
    assert_eq!(c.take_commit_phases(), CommitPhases::default());
    c.set_phase_timing(true);
    view_with_classes(&mut c, 3, "p-2 bg-blue-500");
    let start = crate::time::Instant::now();
    c.commit().unwrap();
    let took = start.elapsed();
    let phases = c.take_commit_phases();
    assert!(phases.total() > Duration::ZERO, "{phases:?}");
    assert!(phases.total() <= took, "{phases:?} in {took:?}");
    assert!(phases.layout > Duration::ZERO, "{phases:?}");
    // The engine times the ops it applies.
    assert_eq!(phases.apply, Duration::ZERO);
    // Taken once.
    assert_eq!(c.take_commit_phases(), CommitPhases::default());
    c.set_phase_timing(false);
    view_with_classes(&mut c, 4, "p-1");
    c.commit().unwrap();
    assert_eq!(c.take_commit_phases(), CommitPhases::default());
}

/// The work counts tell what the caches held from what was computed: the
/// layouts, texts and class styles a commit took from its caches, and the
/// list cells it handed out to bind.
#[test]
fn work_counts_tell_cache_hits_from_misses() {
    let mut c = core();
    let text = |id: NodeId| {
        vec![
            Op::Create { id, tag: Tag::Text },
            Op::CreateText {
                id: id + 1,
                text: "same words".into(),
            },
            Op::Insert {
                parent: id,
                child: id + 1,
                before: None,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: id,
                before: None,
            },
        ]
    };
    view_with_classes(&mut c, 2, "p-4 bg-red-500");
    apply(&mut c, text(10));
    c.commit().unwrap();
    let before = c.work_counts();
    // The same classes and the same text again: from the caches.
    view_with_classes(&mut c, 3, "p-4 bg-red-500");
    apply(&mut c, text(20));
    c.commit().unwrap();
    let work = c.work_counts().since(before);
    assert_eq!(
        (work.style_cache_hits, work.style_cache_misses),
        (1, 0),
        "{work:?}"
    );
    assert_eq!(work.text_measures, 0, "{work:?}");
    assert!(work.text_cache_hits > 0, "{work:?}");
    assert!(work.layouts > 0 && work.layout_cache_hits > 0, "{work:?}");
    // New classes miss.
    let before = c.work_counts();
    view_with_classes(&mut c, 4, "p-3 bg-green-500");
    c.commit().unwrap();
    let work = c.work_counts().since(before);
    assert_eq!(
        (work.style_cache_hits, work.style_cache_misses),
        (0, 1),
        "{work:?}"
    );
    // A view without classes has no class style to resolve.
    let before = c.work_counts();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 30,
                tag: Tag::View,
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 30,
                before: None,
            },
        ],
    );
    c.commit().unwrap();
    let work = c.work_counts().since(before);
    assert_eq!(
        (work.style_cache_hits, work.style_cache_misses),
        (0, 0),
        "{work:?}"
    );

    // A list hands out the cells of its window and overscan.
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::List,
            },
            style_op(2, &[("height", StyleValue::Number(400.0))]),
            Op::SetProp {
                id: 2,
                prop: Prop::EstimatedItemSize(px(50.0)),
            },
            Op::SetProp {
                id: 2,
                prop: Prop::Count(1000),
            },
            Op::Insert {
                parent: ROOT_ID,
                child: 2,
                before: None,
            },
        ],
    );
    let before = c.work_counts();
    c.commit();
    let (mut next_id, mut cells) = (100, Vec::new());
    let bound = render_binds(&mut c, &mut next_id, &mut cells, 50.0);
    assert_eq!(c.work_counts().since(before).list_binds, bound as u64);
}

#[test]
fn a_small_step_to_the_end_does_not_pin() {
    let mut c = long_document(400);
    let batch = c.commit().unwrap();
    let content = scroll_content_size(&batch, 2).unwrap().height.0;
    c.set_scroll_offset(2, point(Points::ZERO, Points(content - 140.0)), 0);
    c.commit();
    // A wheel step reaching the end is no jump: growth below is not
    // followed.
    c.set_scroll_offset(2, point(Points::ZERO, Points(content - 100.0)), 0);
    c.commit();
    let last = 10 + 2 * 399;
    c.apply(style_op(last, &[("height", StyleValue::Number(300.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert_eq!(scrolled_from(&batch, 0.0), 0.0);
}

#[test]
fn a_settled_edge_pin_does_not_follow_later_growth() {
    let (mut c, last) = pinned_at_end();
    // A later commit lays out and finds the end in place: settled (the
    // first row, one line, keeps its height).
    c.apply(style_op(10, &[("height", StyleValue::Number(16.0))]))
        .unwrap();
    c.commit();
    c.apply(style_op(last, &[("height", StyleValue::Number(300.0))]))
        .unwrap();
    let batch = c.commit().unwrap();
    assert!(
        !batch
            .items
            .iter()
            .any(|i| matches!(i, MountItem::ScrollBy { id: 2, .. })),
        "growth after the pin settled is not followed"
    );
}
