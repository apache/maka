use super::*;

fn last_text(c: &mut Core<FakeEngine>) -> Option<String> {
    let batch = c.commit()?;
    batch.items.iter().rev().find_map(|i| match i {
        MountItem::Text { text, .. } => Some(text.text.clone()),
        _ => None,
    })
}

fn insert(parent: NodeId, child: NodeId, before: Option<NodeId>) -> Op {
    Op::Insert {
        parent,
        child,
        before,
    }
}

fn block(c: &mut Core<FakeEngine>, id: NodeId) {
    apply(
        c,
        vec![Op::Create { id, tag: Tag::Text }, insert(ROOT_ID, id, None)],
    );
}

fn raw_nodes(c: &Core<FakeEngine>) -> usize {
    c.nodes
        .iter()
        .filter(|(_, n)| n.kind == Kind::RawText)
        .count()
}

fn run(id: NodeId, text: &str) -> Op {
    Op::CreateText {
        id,
        text: text.into(),
    }
}

#[test]
fn a_blocks_only_run_shows_without_a_node() {
    let mut c = core();
    block(&mut c, 2);
    apply(&mut c, vec![run(3, "hello"), insert(2, 3, None)]);
    assert_eq!(last_text(&mut c).as_deref(), Some("hello"));
    assert_eq!(raw_nodes(&c), 0);
    assert_eq!(c.text_content(2), "hello");
    apply(
        &mut c,
        vec![Op::SetText {
            id: 3,
            text: "world".into(),
        }],
    );
    assert_eq!(last_text(&mut c).as_deref(), Some("world"));
    assert_eq!(raw_nodes(&c), 0);
}

#[test]
fn a_second_child_gives_the_run_its_node_in_order() {
    let mut c = core();
    block(&mut c, 2);
    apply(
        &mut c,
        vec![
            run(3, "a"),
            insert(2, 3, None),
            run(4, "b"),
            insert(2, 4, None),
        ],
    );
    assert_eq!(last_text(&mut c).as_deref(), Some("ab"));
    assert_eq!(raw_nodes(&c), 2);
    // Before the folded run: it gets its node first.
    let mut c = core();
    block(&mut c, 2);
    apply(&mut c, vec![run(3, "b"), insert(2, 3, None)]);
    c.commit();
    apply(&mut c, vec![run(4, "a"), insert(2, 4, Some(3))]);
    assert_eq!(last_text(&mut c).as_deref(), Some("ab"));
    apply(
        &mut c,
        vec![Op::SetText {
            id: 3,
            text: "c".into(),
        }],
    );
    assert_eq!(last_text(&mut c).as_deref(), Some("ac"));
}

#[test]
fn a_folded_run_moves_and_goes() {
    let mut c = core();
    block(&mut c, 2);
    block(&mut c, 5);
    apply(&mut c, vec![run(3, "x"), insert(2, 3, None)]);
    c.commit();
    assert_eq!(c.text_content(2), "x");
    assert!(matches!(
        c.apply(Op::Remove {
            parent: 5,
            child: 3
        }),
        Err(ApplyError::NotAChild(3))
    ));
    apply(
        &mut c,
        vec![Op::Remove {
            parent: 2,
            child: 3,
        }],
    );
    assert_eq!(c.text_content(2), "");
    // Moved to another block without a Remove too.
    apply(&mut c, vec![insert(5, 3, None)]);
    assert_eq!(c.text_content(5), "x");
    apply(&mut c, vec![insert(2, 3, None)]);
    assert_eq!(c.text_content(5), "");
    assert_eq!(c.text_content(2), "x");
    assert_eq!(raw_nodes(&c), 0);
    // Its block goes: it is loose until released.
    apply(
        &mut c,
        vec![
            Op::Remove {
                parent: ROOT_ID,
                child: 2,
            },
            Op::Release { id: 2 },
        ],
    );
    apply(&mut c, vec![insert(5, 3, None)]);
    assert_eq!(c.text_content(5), "x");
    apply(&mut c, vec![Op::Release { id: 3 }]);
    assert_eq!(c.text_content(5), "");
    assert!(c.runs.is_empty() && c.folded.is_empty());
    assert!(matches!(
        c.apply(run(5, "dup")),
        Err(ApplyError::DuplicateNode(5))
    ));
}

#[test]
fn folded_runs_count_for_the_node_quota() {
    let mut c = core();
    c.set_max_nodes(3);
    apply(&mut c, vec![run(2, "a"), run(3, "b")]);
    assert!(matches!(
        c.apply(run(4, "c")),
        Err(ApplyError::TooManyNodes(3))
    ));
    assert!(matches!(
        c.apply(Op::Create {
            id: 4,
            tag: Tag::View
        }),
        Err(ApplyError::TooManyNodes(3))
    ));
    apply(&mut c, vec![Op::Release { id: 3 }]);
    apply(
        &mut c,
        vec![Op::Create {
            id: 4,
            tag: Tag::View,
        }],
    );
    assert!(matches!(
        c.apply(run(5, "d")),
        Err(ApplyError::TooManyNodes(3))
    ));
}

#[test]
fn a_node_cannot_reuse_a_folded_runs_id() {
    let mut c = core();
    block(&mut c, 2);
    apply(&mut c, vec![run(3, "hello")]);
    for folded in [false, true] {
        if folded {
            apply(&mut c, vec![insert(2, 3, None)]);
        }
        assert!(matches!(
            c.apply(Op::Create {
                id: 3,
                tag: Tag::Scroll
            }),
            Err(ApplyError::DuplicateNode(3))
        ));
        assert!(c.runs.contains_key(&3));
        assert!(!c.slots.contains(3));
    }
    assert_eq!(c.text_content(2), "hello");
    apply(&mut c, vec![style_op(3, &[])]);
    assert_eq!(raw_nodes(&c), 1);
    assert_eq!(c.text_content(2), "hello");
}

#[test]
fn a_full_slab_keeps_a_blocks_folded_text() {
    let mut c = core();
    block(&mut c, 2);
    apply(&mut c, vec![run(3, "hello"), insert(2, 3, None)]);
    apply(
        &mut c,
        vec![Op::Create {
            id: 4,
            tag: Tag::View,
        }],
    );
    c.commit();
    c.set_max_nodes(3);
    assert!(matches!(
        c.apply(insert(2, 4, None)),
        Err(ApplyError::TooManyNodes(3))
    ));
    assert_eq!(c.text_content(2), "hello");
    assert_eq!(c.folded.len(), 1);
    assert_eq!(raw_nodes(&c), 0);
    c.set_max_nodes(10);
    apply(&mut c, vec![insert(2, 4, None)]);
    assert_eq!(raw_nodes(&c), 1);
    assert_eq!(c.text_content(2), "hello");
    assert!(c.folded.is_empty());
}

#[test]
fn a_run_in_a_span_folds_and_keeps_its_place() {
    // <Text>a<Text bold>b</Text>c</Text>
    let mut c = core();
    block(&mut c, 2);
    apply(
        &mut c,
        vec![
            run(3, "a"),
            insert(2, 3, None),
            Op::Create {
                id: 4,
                tag: Tag::Text,
            },
            run(5, "b"),
            insert(4, 5, None),
            insert(2, 4, None),
            run(6, "c"),
            insert(2, 6, None),
        ],
    );
    assert_eq!(last_text(&mut c).as_deref(), Some("abc"));
    // The span's run stays without a node; the block's got theirs.
    assert_eq!(raw_nodes(&c), 2);
    assert_eq!(c.folded.len(), 1);
}

#[test]
fn a_run_under_a_view_has_its_node() {
    let mut c = core();
    apply(
        &mut c,
        vec![
            Op::Create {
                id: 2,
                tag: Tag::View,
            },
            insert(ROOT_ID, 2, None),
            run(3, "v"),
            insert(2, 3, None),
        ],
    );
    assert_eq!(raw_nodes(&c), 1);
    assert!(c.runs.is_empty());
}
