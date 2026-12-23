use super::*;
use crate::{
    element::{Component, Root, Scope},
    prelude::*,
};

thread_local! {
    static ITEMS: Cell<Option<Signal<Vec<u32>>>> = const { Cell::new(None) };
}

/// Key 100 holds 30pt text; the others hold 10pt text.
const BIG: u32 = 100;

#[derive(Default)]
struct BaselineRows;

impl Component for BaselineRows {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let items = signal((0..33u32).collect::<Vec<_>>());
        ITEMS.with(|saved| saved.set(Some(items)));
        let rows = each(
            items,
            |key| *key,
            move |item, _| {
                let size = if item.get_untracked() == BIG {
                    30.0
                } else {
                    10.0
                };
                vec![view().child(text("x").text_size(px(size))).into_element()]
            },
        );
        view()
            .app_class(Some("flex-row items-baseline".into()))
            .child(rows)
    }
}

fn row_tops(c: &Core<BaselineEngine>, host: NodeId) -> Vec<f32> {
    let key = c.key(host).unwrap();
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&row| c.nodes[row as usize].frame.origin.y.0)
        .collect()
}

#[test]
fn a_batched_reorder_aligns_a_joining_row_by_its_first_baseline() {
    let mut c = Core::new(BaselineEngine, size_pt(1000.0, 480.0));
    c.mount_root(&Root::new::<BaselineRows>(|| ()));
    let batch = c.commit().unwrap();
    let host = super::views::root_host(&batch);
    // Every row holds 10pt text: same baseline, all at the top.
    assert_eq!(row_tops(&c, host), vec![0.0; 33]);
    c.layout.assert_aligned_invariants();

    // Reverse the 33 rows and put a detached 30pt row first: 34 rows,
    // past the batch threshold, so one `replace_children` places them.
    let keys: Vec<u32> = [BIG].into_iter().chain((0..33u32).rev()).collect();
    {
        let _entered = c.components.runtime.enter();
        ITEMS.with(Cell::get).unwrap().set(keys);
    }
    c.commit().unwrap();
    assert_eq!(c.components.reorder_batch_plans.get(), 1);
    c.layout.assert_aligned_invariants();
    // 30pt text: height 37.5, baseline 28.5; 10pt text: baseline 9.5.
    // The 10pt rows start at 28.5 - 9.5 = 19. (Aligned by its bottom
    // edge instead, the joining row would put them at 37.5 - 9.5 = 28.)
    let tops = row_tops(&c, host);
    assert_eq!(tops[0], 0.0);
    assert_eq!(&tops[1..], &[19.0; 33]);
}
