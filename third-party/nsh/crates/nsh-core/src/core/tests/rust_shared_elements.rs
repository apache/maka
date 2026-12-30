//! Shared elements in Rust components: the two ends in regions, one
//! released with what is in it as the other comes, pair as TSX's do
//! (`core/shared.rs`, `core/shared_layout.rs`).

use super::*;
use crate::{
    AccessibilityRole, LayoutTransition,
    element::{AnyElement, Component, Props, Root, Scope, Signal},
    geometry::rect,
    prelude::*,
};

const MOVE: Option<LayoutTransition> = Some(super::shared::DEFAULT_SHARED_TRANSITION);

/// A row of two 50-wide cells, the second one's content 20 lower (as
/// `shared_scene`): `closed` shows in the first while `open` is false,
/// `opened` in the second while it is true, each in a region of its own
/// (a card in a grid opening as its detail elsewhere). A press on the row
/// flips it.
fn two_cells(
    open: Signal<bool>,
    closed: fn() -> AnyElement,
    opened: fn() -> AnyElement,
) -> AnyElement {
    view()
        .flex_row()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(
            view()
                .w(px(50.0))
                .pt(px(10.0))
                .child(when(move || !open.get(), closed)),
        )
        .child(view().w(px(50.0)).pt(px(30.0)).child(when(open, opened)))
        .into_element()
}

/// A 20×20 card keyed `card` with `sharedBounds`, padded 2, holding a view
/// that fills it.
fn small_card() -> AnyElement {
    view()
        .w(px(20.0))
        .h(px(20.0))
        .p(px(2.0))
        .shared_bounds(Some("card".into()))
        .child(view().flex_1())
        .into_element()
}

/// The 40×40 card it opens as.
fn large_card() -> AnyElement {
    view()
        .w(px(40.0))
        .h(px(40.0))
        .shared_bounds(Some("card".into()))
        .into_element()
}

#[component]
fn OpeningCard() -> impl IntoElement {
    two_cells(signal(false), small_card, large_card)
}

/// [`OpeningCard`], the small card in a view of its own in the region.
#[component]
fn OpeningWrappedCard() -> impl IntoElement {
    two_cells(
        signal(false),
        || view().child(small_card()).into_element(),
        large_card,
    )
}

/// A 20×20 view keyed `photo` with `sharedElement`, holding a view that
/// fills it, opening as a 40×40 one.
#[component]
fn OpeningPhoto() -> impl IntoElement {
    two_cells(
        signal(false),
        || {
            view()
                .w(px(20.0))
                .h(px(20.0))
                .shared_element(Some("photo".into()))
                .child(view().flex_1())
                .into_element()
        },
        || {
            view()
                .w(px(40.0))
                .h(px(40.0))
                .shared_element(Some("photo".into()))
                .into_element()
        },
    )
}

/// A `sharedBounds` card holding a `sharedElement` photo, opening as a
/// larger card holding the photo and a caption over it.
#[component]
fn OpeningCardWithPhoto() -> impl IntoElement {
    two_cells(
        signal(false),
        || {
            view()
                .w(px(20.0))
                .h(px(20.0))
                .p(px(2.0))
                .shared_bounds(Some("card".into()))
                .child(view().flex_1().shared_element(Some("photo".into())))
                .into_element()
        },
        || {
            view()
                .w(px(40.0))
                .h(px(40.0))
                .p(px(4.0))
                .shared_bounds(Some("card".into()))
                .child(view().flex_1().shared_element(Some("photo".into())))
                .child(
                    view()
                        .absolute()
                        .left(px(0.0))
                        .bottom(px(0.0))
                        .w(px(10.0))
                        .h(px(4.0)),
                )
                .into_element()
        },
    )
}

/// The small card closing into nothing: no view comes with its key.
#[component]
fn ClosingCard() -> impl IntoElement {
    two_cells(signal(false), small_card, || view().into_element())
}

/// Places its `corner` slot styled and made a button: the fill goes in a
/// holder, and the button's role to the fill's one element.
#[derive(Default)]
struct Padded;

#[derive(Clone, PartialEq, Props)]
struct PaddedProps {
    corner: crate::element::Prop<Option<Slot>>,
}

impl Component for Padded {
    type Props = PaddedProps;
    type Event = NoEvent;

    fn view(props: PaddedProps, _: Scope<NoEvent>) -> impl IntoElement {
        view().child(
            props
                .corner
                .place(|c| c.p(px(0.0)).role(AccessibilityRole::Button)),
        )
    }
}

/// [`OpeningCard`], the small card filling a [`Padded`]'s corner with a
/// `when` of the app's, alone or before a 10×10 view (`beside`).
fn card_in_slot(beside: bool) -> AnyElement {
    let open = signal(false);
    let card = move || when(move || !open.get(), small_card).into_element();
    let fill = if beside {
        when(true, move || {
            vec![card(), view().w(px(10.0)).h(px(10.0)).into_element()]
        })
        .into_element()
    } else {
        card()
    };
    view()
        .flex_row()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(
            view()
                .w(px(50.0))
                .pt(px(10.0))
                .child(Padded::element(PaddedProps::default()).fill("corner", fill)),
        )
        .child(
            view()
                .w(px(50.0))
                .pt(px(30.0))
                .child(when(open, large_card)),
        )
        .into_element()
}

#[component]
fn OpeningCardInSlot() -> impl IntoElement {
    card_in_slot(false)
}

#[component]
fn OpeningCardBesideAViewInSlot() -> impl IntoElement {
    card_in_slot(true)
}

fn children(c: &Core<FakeEngine>, parent: NodeId) -> Vec<NodeId> {
    let key = c.key(parent).unwrap();
    c.nodes[key as usize]
        .children
        .iter()
        .map(|&k| c.nodes[k as usize].id)
        .collect()
}

/// The frames of view `id` in `batch`, each with the layout animation it
/// runs with.
fn frames_of(batch: &MountBatch, id: NodeId) -> Vec<(Bounds<Points>, Option<LayoutTransition>)> {
    let mut current = None;
    let mut out = Vec::new();
    for item in &batch.items {
        match item {
            MountItem::LayoutAnimation(a) => current = a.update,
            MountItem::Frame { id: v, frame } if *v == id => out.push((*frame, current)),
            _ => {}
        }
    }
    out
}

fn deleted(batch: &MountBatch, id: NodeId) -> bool {
    batch
        .items
        .iter()
        .any(|m| matches!(m, MountItem::Delete { id: d } if *d == id))
}

/// Mounts `C` and returns the core, the row (its host) and its cells.
fn mount<C: Component>() -> (Core<FakeEngine>, NodeId, Vec<NodeId>)
where
    C::Props: Default,
{
    let mut c = core();
    c.mount_root(&Root::of::<C>());
    let batch = c.commit().unwrap();
    let host = super::views::root_host(&batch);
    let cells = children(&c, host);
    (c, host, cells)
}

/// The old card (`card`) fades out moving onto the new bounds with its
/// content (`inner`) laid out at the size it moves to, and both stay until
/// the move settles.
fn assert_fades_with_its_content(batch: &MountBatch, card: NodeId, inner: NodeId) {
    let at = batch
        .items
        .iter()
        .position(|m| matches!(m, MountItem::Remove { id } if *id == card))
        .expect("the old card is taken out after its fade");
    let moved = batch.items[..at]
        .iter()
        .rposition(|m| matches!(m, MountItem::Frame { id, .. } if *id == inner))
        .expect("its content moves");
    // From its own 16×16 to its layout at 40×40.
    assert!(matches!(
        batch.items[moved],
        MountItem::Frame { frame, .. } if frame == rect(2.0, 2.0, 36.0, 36.0)
    ));
    let fade = batch.items[..moved]
        .iter()
        .rev()
        .find_map(|m| match m {
            MountItem::LayoutAnimation(a) => Some(*a),
            _ => None,
        })
        .unwrap();
    assert!(fade.update.is_some() && fade.delete.is_some());
    assert!(!deleted(batch, card) && !deleted(batch, inner));
}

#[test]
fn an_old_shared_bounds_view_in_a_region_fades_with_its_content() {
    let (mut c, host, cells) = mount::<OpeningCard>();
    let card = children(&c, cells[0])[0];
    let inner = children(&c, card)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_fades_with_its_content(&batch, card, inner);
    // The new card starts where the old one showed, (0, 10) in the window.
    let new = children(&c, cells[1])[0];
    assert_eq!(
        frames_of(&batch, new),
        vec![
            (rect(-50.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 30.0, 40.0, 40.0), MOVE)
        ]
    );
}

#[test]
fn an_old_shared_bounds_view_in_a_view_of_a_region_fades_with_its_content() {
    let (mut c, host, cells) = mount::<OpeningWrappedCard>();
    let wrapper = children(&c, cells[0])[0];
    let card = children(&c, wrapper)[0];
    let inner = children(&c, card)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_fades_with_its_content(&batch, card, inner);
    assert!(deleted(&batch, wrapper));
}

#[test]
fn a_shared_element_in_a_region_moves_from_where_the_old_one_showed() {
    let (mut c, host, cells) = mount::<OpeningPhoto>();
    let photo = children(&c, cells[0])[0];
    let inner = children(&c, photo)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let new = children(&c, cells[1])[0];
    assert_eq!(
        frames_of(&batch, new),
        vec![
            (rect(-50.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 30.0, 40.0, 40.0), MOVE)
        ]
    );
    // Only `sharedBounds` keeps the old view while the new one moves.
    assert!(deleted(&batch, photo) && deleted(&batch, inner));
}

#[test]
fn a_shared_element_in_a_shared_bounds_view_of_a_region_moves_on_its_own() {
    let (mut c, host, cells) = mount::<OpeningCardWithPhoto>();
    let card = children(&c, cells[0])[0];
    let photo = children(&c, card)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let new_card = children(&c, cells[1])[0];
    let new_photo = children(&c, new_card)[0];
    assert_eq!(
        frames_of(&batch, new_card),
        vec![
            (rect(-50.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 30.0, 40.0, 40.0), MOVE)
        ]
    );
    // It showed 2 in from the card, and starts there in the card as the
    // card starts.
    assert_eq!(
        frames_of(&batch, new_photo),
        vec![
            (rect(2.0, 2.0, 16.0, 16.0), None),
            (rect(4.0, 4.0, 32.0, 32.0), MOVE)
        ]
    );
    // The old card fades with the old photo in it.
    assert!(
        batch
            .items
            .iter()
            .any(|m| matches!(m, MountItem::Remove { id } if *id == card))
    );
    assert!(!deleted(&batch, card) && !deleted(&batch, photo));
}

/// A view in a card being released leaves a view no longer in the tree:
/// it was noted with the card, where it showed, and is not noted again
/// where it is in the card.
#[test]
fn a_shared_element_in_an_old_shared_bounds_view_of_a_region_is_noted_once() {
    let (mut c, host, _) = mount::<OpeningCardWithPhoto>();
    let noted = c.shared.noted_leaving;
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit().unwrap();
    // The card and its photo.
    assert_eq!(c.shared.noted_leaving - noted, 2);
}

/// The core's accessibility role of node `id`.
fn role(c: &Core<FakeEngine>, id: NodeId) -> AccessibilityRole {
    let key = c.key(id).unwrap();
    c.nodes[key as usize]
        .props
        .as_deref()
        .map_or(AccessibilityRole::None, |p| p.accessibility.role)
}

/// Whether `batch` sends view `id` its props.
fn props_sent(batch: &MountBatch, id: NodeId) -> bool {
    batch
        .items
        .iter()
        .any(|m| matches!(m, MountItem::ViewProps { id: v, .. } if *v == id))
}

/// The fill's one element is the card, in the node the component's view
/// wraps it in: the card fades with its content all the same, and the
/// holder goes with the fill, its slot's props with it (none sent to the
/// card on its way out).
#[test]
fn an_old_shared_bounds_view_filling_a_styled_slot_fades_with_its_content() {
    let (mut c, host, cells) = mount::<OpeningCardInSlot>();
    let padded = children(&c, cells[0])[0];
    let holder = children(&c, padded)[0];
    let card = children(&c, holder)[0];
    let inner = children(&c, card)[0];
    assert!(c.components.fill_holders.contains(&holder));
    assert_eq!(role(&c, card), AccessibilityRole::Button);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_fades_with_its_content(&batch, card, inner);
    assert!(deleted(&batch, holder));
    assert!(!c.components.fill_holders.contains(&holder));
    assert!(!c.components.slot_targets.contains_key(&holder));
    assert!(!props_sent(&batch, card));
}

/// The card leaves a holder that keeps a view: the slot's props go from
/// the holder to that view, its one element now, once the card is
/// released (none sent to the card, which fades with its content).
#[test]
fn a_styled_slot_gives_its_props_to_what_an_old_shared_bounds_view_leaves() {
    let (mut c, host, cells) = mount::<OpeningCardBesideAViewInSlot>();
    let padded = children(&c, cells[0])[0];
    let holder = children(&c, padded)[0];
    let [card, beside] = children(&c, holder)[..] else {
        panic!("the card and the view beside it");
    };
    let inner = children(&c, card)[0];
    // Two elements: the props stay on the holder.
    assert_eq!(role(&c, holder), AccessibilityRole::Button);
    assert_eq!(role(&c, beside), AccessibilityRole::None);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_fades_with_its_content(&batch, card, inner);
    assert_eq!(role(&c, beside), AccessibilityRole::Button);
    assert_eq!(role(&c, holder), AccessibilityRole::None);
    assert!(props_sent(&batch, beside) && !props_sent(&batch, card));
}

#[test]
fn an_old_shared_bounds_view_in_a_region_with_no_pair_goes_at_once() {
    let (mut c, host, cells) = mount::<ClosingCard>();
    let card = children(&c, cells[0])[0];
    let inner = children(&c, card)[0];
    let nodes = c.layout.node_count();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert!(deleted(&batch, card) && deleted(&batch, inner));
    // Its layout's copy goes with the commit: the two views' nodes go, the
    // empty view in the second cell comes.
    assert_eq!(c.layout.node_count(), nodes - 2 + 1);
}

/// A card of `size` keyed `card` with `sharedBounds`, padded 2, holding a
/// view that fills it, then a 10×10 view with no key.
fn card_then_view(size: f32) -> Vec<AnyElement> {
    vec![
        view()
            .w(px(size))
            .h(px(size))
            .p(px(2.0))
            .shared_bounds(Some("card".into()))
            .child(view().flex_1())
            .into_element(),
        view().w(px(10.0)).h(px(10.0)).into_element(),
    ]
}

/// [`card_then_view`] small while `open` is false and large while it is
/// true, the two in one `when(..).otherwise(..)`, 10 down the row: the
/// two branches are made of the same elements. A press flips it.
#[component]
fn FlippingCard() -> impl IntoElement {
    let open = signal(false);
    view()
        .h(px(100.0))
        .pt(px(10.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(when(open, || card_then_view(40.0)).otherwise(|| card_then_view(20.0)))
}

/// The card in a `dynamic` whose runs make it larger: each press runs it
/// again.
#[component]
fn GrowingCard() -> impl IntoElement {
    let size = signal(20.0);
    view()
        .h(px(100.0))
        .pt(px(10.0))
        .on_press(move |_: &()| size.update(|s| *s += 10.0))
        .child(dynamic(move || card_then_view(size.get())))
}

/// A view padded down by `pad` holding a `size` square keyed `photo` with
/// `sharedElement`.
fn photo_in_view(pad: f32, size: f32) -> AnyElement {
    view()
        .pt(px(pad))
        .child(
            view()
                .w(px(size))
                .h(px(size))
                .shared_element(Some("photo".into())),
        )
        .into_element()
}

/// [`photo_in_view`] in the two branches of one `when`: the view around
/// the photo, with no key, is the same element in both.
#[component]
fn FlippingPhotoInAView() -> impl IntoElement {
    let open = signal(false);
    view()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(when(open, || photo_in_view(30.0, 40.0)).otherwise(|| photo_in_view(10.0, 20.0)))
}

/// Two views with no key in the two branches of one `when`, beside a view
/// keyed `elsewhere` (so some view shows with a key as it flips).
#[component]
fn FlippingPlainViews() -> impl IntoElement {
    let open = signal(false);
    let plain = |size: f32| view().w(px(size)).h(px(size)).child(view().flex_1());
    view()
        .flex_row()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(
            view()
                .w(px(5.0))
                .h(px(5.0))
                .shared_element(Some("elsewhere".into())),
        )
        .child(when(open, move || plain(40.0)).otherwise(move || plain(20.0)))
}

/// Whether `batch` makes a view.
fn creates(batch: &MountBatch) -> bool {
    batch
        .items
        .iter()
        .any(|m| matches!(m, MountItem::Create { .. }))
}

/// The two branches of a `when` made of the same elements: the card is
/// made anew, as TSX's branches are, and the two move as one; the view
/// after it, with no key, keeps its node.
#[test]
fn a_shared_bounds_view_in_both_branches_of_a_when_moves_as_one() {
    let (mut c, host, shown) = mount::<FlippingCard>();
    let [card, beside] = shown[..] else {
        panic!("the card and the view after it");
    };
    let inner = children(&c, card)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new, kept] = children(&c, host)[..] else {
        panic!("the new card and the view after it");
    };
    assert_ne!(new, card);
    assert_eq!(kept, beside);
    assert_fades_with_its_content(&batch, card, inner);
    // It starts where the old one showed, (0, 10).
    assert_eq!(
        frames_of(&batch, new),
        vec![
            (rect(0.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 10.0, 40.0, 40.0), MOVE)
        ]
    );
}

/// The `sharedElement` is made anew in the view that keeps its node.
#[test]
fn a_shared_element_in_a_view_both_branches_of_a_when_keep_moves_as_one() {
    let (mut c, host, shown) = mount::<FlippingPhotoInAView>();
    let around = shown[0];
    let photo = children(&c, around)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_eq!(children(&c, host), vec![around]);
    let new = children(&c, around)[0];
    assert_ne!(new, photo);
    assert!(deleted(&batch, photo));
    assert_eq!(
        frames_of(&batch, new),
        vec![
            (rect(0.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 30.0, 40.0, 40.0), MOVE)
        ]
    );
}

/// Views with no key keep their nodes, and their state with them, across
/// a flip, while a view elsewhere shows with a key.
#[test]
fn views_with_no_key_in_both_branches_of_a_when_keep_their_nodes() {
    let (mut c, host, shown) = mount::<FlippingPlainViews>();
    let inner = children(&c, shown[1])[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_eq!(children(&c, host), shown);
    assert_eq!(children(&c, shown[1]), vec![inner]);
    assert!(!creates(&batch));
    assert_eq!(
        frames_of(&batch, shown[1]),
        vec![(rect(5.0, 0.0, 40.0, 40.0), None)]
    );
}

/// A `when` flipped there and back before a commit (both runs are
/// queued) shows the branch it showed: nothing moves.
#[test]
fn a_when_flipped_there_and_back_keeps_its_shared_bounds_view() {
    let (mut c, host, shown) = mount::<FlippingCard>();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    // Nothing to mount at all.
    assert!(c.commit().is_none());
    assert_eq!(children(&c, host), shown);
}

/// A run of a `dynamic` is not a flip: the card keeps its node and grows
/// in place.
#[test]
fn a_dynamic_run_again_keeps_its_shared_bounds_view() {
    let (mut c, host, shown) = mount::<GrowingCard>();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_eq!(children(&c, host), shown);
    assert!(!creates(&batch));
    assert_eq!(
        frames_of(&batch, shown[0]),
        vec![(rect(0.0, 10.0, 30.0, 30.0), None)]
    );
}

/// A `size` square keyed `photo` with `sharedElement`.
fn photo(size: f32) -> AnyElement {
    view()
        .w(px(size))
        .h(px(size))
        .shared_element(Some("photo".into()))
        .into_element()
}

/// A 10×10 view with no key holding a view that fills it (a detail's
/// text, whose state is the app's).
fn body() -> AnyElement {
    view()
        .w(px(10.0))
        .h(px(10.0))
        .child(view().flex_1())
        .into_element()
}

/// The photo then the body, opening as the body then a larger photo, in
/// the two branches of one `when`.
#[component]
fn FlippingPhotoAfterTheBody() -> impl IntoElement {
    let open = signal(false);
    view()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(when(open, || vec![body(), photo(40.0)]).otherwise(|| vec![photo(20.0), body()]))
}

/// The photo then the body, opening as the body alone.
#[component]
fn FlippingToTheBodyAlone() -> impl IntoElement {
    let open = signal(false);
    view()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(when(open, || vec![body()]).otherwise(|| vec![photo(20.0), body()]))
}

/// The photo in a view padded down 10, opening as a larger photo alone;
/// the larger photo's key is bound when `bound`.
fn photo_out_of_its_view(bound: bool) -> AnyElement {
    let open = signal(false);
    let large = move || {
        let square = view().w(px(40.0)).h(px(40.0));
        if bound {
            square.shared_element(|| Some(std::sync::Arc::<str>::from("photo")))
        } else {
            square.shared_element(Some("photo".into()))
        }
        .into_element()
    };
    view()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(
            when(open, move || vec![large()])
                .otherwise(|| vec![view().pt(px(10.0)).child(photo(20.0)).into_element()]),
        )
        .into_element()
}

/// [`photo_out_of_its_view`], its new key static.
#[component]
fn FlippingPhotoOutOfItsView() -> impl IntoElement {
    photo_out_of_its_view(false)
}

/// [`photo_out_of_its_view`], its new key bound.
#[component]
fn FlippingBoundPhotoOutOfItsView() -> impl IntoElement {
    photo_out_of_its_view(true)
}

/// The keyed photo before the body takes no place of the body's: the body
/// keeps its node (and what is in it) though the two swap places, and the
/// photo is made anew, moving from where the old one showed.
#[test]
fn a_view_with_no_key_after_a_shared_element_keeps_its_node_across_a_flip() {
    let (mut c, host, shown) = mount::<FlippingPhotoAfterTheBody>();
    let [old_photo, old_body] = shown[..] else {
        panic!("the photo and the body");
    };
    let inner = children(&c, old_body)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new_body, new_photo] = children(&c, host)[..] else {
        panic!("the body and the photo");
    };
    assert_eq!(new_body, old_body);
    assert_eq!(children(&c, new_body), vec![inner]);
    assert_ne!(new_photo, old_photo);
    assert_ne!(new_photo, old_body);
    assert!(deleted(&batch, old_photo));
    assert!(!deleted(&batch, inner));
    assert_eq!(
        frames_of(&batch, new_photo),
        vec![
            (rect(0.0, 0.0, 20.0, 20.0), None),
            (rect(0.0, 10.0, 40.0, 40.0), MOVE)
        ]
    );
}

/// A branch with fewer views: the body keeps its node, and the photo,
/// with no view to pair with, goes.
#[test]
fn a_view_with_no_key_keeps_its_node_as_a_shared_element_beside_it_goes() {
    let (mut c, host, shown) = mount::<FlippingToTheBodyAlone>();
    let [old_photo, old_body] = shown[..] else {
        panic!("the photo and the body");
    };
    let inner = children(&c, old_body)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    assert_eq!(children(&c, host), vec![old_body]);
    assert_eq!(children(&c, old_body), vec![inner]);
    assert!(deleted(&batch, old_photo));
}

/// A new shared element takes over no node, not even one with no key: the
/// view the old photo was in goes with it, and the new photo moves from
/// where the old one showed.
fn assert_a_new_shared_element_is_made_anew<C: Component>()
where
    C::Props: Default,
{
    let (mut c, host, shown) = mount::<C>();
    let [around] = shown[..] else {
        panic!("the view around the photo");
    };
    let old_photo = children(&c, around)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new_photo] = children(&c, host)[..] else {
        panic!("the photo");
    };
    assert_ne!(new_photo, around);
    assert_ne!(new_photo, old_photo);
    assert!(deleted(&batch, around));
    assert_eq!(
        frames_of(&batch, new_photo),
        vec![
            (rect(0.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 0.0, 40.0, 40.0), MOVE)
        ]
    );
}

#[test]
fn a_shared_element_a_when_flips_to_takes_over_no_view() {
    assert_a_new_shared_element_is_made_anew::<FlippingPhotoOutOfItsView>();
}

/// Its key is read from its binding before it has a node.
#[test]
fn a_shared_element_with_a_bound_key_a_when_flips_to_takes_over_no_view() {
    assert_a_new_shared_element_is_made_anew::<FlippingBoundPhotoOutOfItsView>();
}

/// A list's card opening as a detail elsewhere, in a row of two 50-wide
/// cells: a 20×20 card keyed `card` with `sharedBounds` in a `when` of its
/// own in one cell, and in the other a `when` flipping from the body alone
/// to a 40×40 card before the body; the detail's cell first when
/// `detail_first`. A press flips both.
fn card_and_detail(detail_first: bool) -> AnyElement {
    let open = signal(false);
    let card = |size: f32| {
        view()
            .w(px(size))
            .h(px(size))
            .shared_bounds(Some("card".into()))
            .into_element()
    };
    let list = view()
        .w(px(50.0))
        .child(when(move || !open.get(), move || vec![card(20.0)]));
    let detail = view()
        .w(px(50.0))
        .child(when(open, move || vec![card(40.0), body()]).otherwise(|| vec![body()]));
    let row = view()
        .flex_row()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o));
    if detail_first {
        row.child(detail).child(list)
    } else {
        row.child(list).child(detail)
    }
    .into_element()
}

/// [`card_and_detail`], the list's cell first: its card is
/// released before the detail's flip is matched.
#[component]
fn CardOpeningBeforeTheBody() -> impl IntoElement {
    card_and_detail(false)
}

/// [`card_and_detail`], the detail's cell first: its flip is
/// matched while the list's card still shows.
#[component]
fn CardOpeningBeforeTheBodyOfAnEarlierCell() -> impl IntoElement {
    card_and_detail(true)
}

/// The card opens from the list's cell into the detail's (cell `detail`)
/// before the body: the body keeps its node and what is in it, and the
/// card is made anew, moving from where the list's card showed (`from`,
/// in the detail's cell).
fn assert_the_card_opens_before_the_body<C: Component>(detail: usize, from: Bounds<Points>)
where
    C::Props: Default,
{
    let (mut c, host, cells) = mount::<C>();
    let [old_card] = children(&c, cells[1 - detail])[..] else {
        panic!("the list's card");
    };
    let [old_body] = children(&c, cells[detail])[..] else {
        panic!("the body");
    };
    let inner = children(&c, old_body)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new_card, new_body] = children(&c, cells[detail])[..] else {
        panic!("the card and the body");
    };
    assert_eq!(new_body, old_body);
    assert_eq!(children(&c, new_body), vec![inner]);
    assert_ne!(new_card, old_body);
    assert_ne!(new_card, old_card);
    assert_eq!(
        frames_of(&batch, new_card),
        vec![(from, None), (rect(0.0, 0.0, 40.0, 40.0), MOVE)]
    );
}

/// The list's card is gone when the flip is matched (no view shows with a
/// key then): the new card, pairing with it, still takes over no view.
#[test]
fn a_view_with_no_key_keeps_its_node_as_a_card_released_first_opens_before_it() {
    assert_the_card_opens_before_the_body::<CardOpeningBeforeTheBody>(
        1,
        rect(-50.0, 0.0, 20.0, 20.0),
    );
}

#[test]
fn a_view_with_no_key_keeps_its_node_as_a_card_released_after_opens_before_it() {
    assert_the_card_opens_before_the_body::<CardOpeningBeforeTheBodyOfAnEarlierCell>(
        0,
        rect(50.0, 0.0, 20.0, 20.0),
    );
}

/// Views keyed `a` by [`Element::key`]: one keyed `photo` with
/// `sharedElement`, then one with no shared element key, opening as a
/// view keyed `a` alone; `filler` more keyed views follow in both
/// branches (more than 16 views are looked up by an index).
fn views_keyed_a(filler: usize) -> AnyElement {
    let open = signal(false);
    let fill =
        move || (0..filler).map(|i| view().key(format!("fill-{i}")).h(px(1.0)).into_element());
    view()
        .h(px(100.0))
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(
            when(open, move || {
                std::iter::once(view().key("a").w(px(40.0)).h(px(40.0)).into_element())
                    .chain(fill())
                    .collect::<Vec<_>>()
            })
            .otherwise(move || {
                [
                    view()
                        .key("a")
                        .w(px(20.0))
                        .h(px(20.0))
                        .shared_element(Some("photo".into()))
                        .into_element(),
                    view().key("a").w(px(10.0)).h(px(10.0)).into_element(),
                ]
                .into_iter()
                .chain(fill())
                .collect::<Vec<_>>()
            }),
        )
        .into_element()
}

#[component]
fn PhotoKeyedABeforeAViewKeyedA() -> impl IntoElement {
    views_keyed_a(0)
}

#[component]
fn PhotoKeyedABeforeAViewKeyedAAndMore() -> impl IntoElement {
    views_keyed_a(20)
}

/// The lookup by key passes over the old view with a shared element key:
/// the new view keyed `a` takes the next one's node, the views after it
/// keep theirs, and the old photo goes (nothing pairs with it).
fn assert_a_lookup_by_key_passes_over_a_shared_element<C: Component>()
where
    C::Props: Default,
{
    let (mut c, host, shown) = mount::<C>();
    let [old_photo, old_view, ref fill @ ..] = shown[..] else {
        panic!("the photo and the view");
    };
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let now = children(&c, host);
    assert_eq!(now[0], old_view);
    assert_eq!(&now[1..], fill);
    assert!(deleted(&batch, old_photo));
}

#[test]
fn a_view_found_by_its_key_across_a_flip_is_no_shared_element() {
    assert_a_lookup_by_key_passes_over_a_shared_element::<PhotoKeyedABeforeAViewKeyedA>();
}

#[test]
fn a_view_found_by_its_key_in_an_index_across_a_flip_is_no_shared_element() {
    assert_a_lookup_by_key_passes_over_a_shared_element::<PhotoKeyedABeforeAViewKeyedAAndMore>();
}

/// A `catch_error` 10 down the row showing `shown` until a binding in it
/// fails, then `fallback`. A press fails the view, or, once the fallback
/// has shown, makes the view again (the fallback's reset), also while the
/// view shows; with `again`, the view made again fails as it is bound.
fn failing(
    shown: fn() -> Vec<AnyElement>,
    fallback: fn() -> Vec<AnyElement>,
    again: bool,
) -> AnyElement {
    let fail = signal(false);
    let retry = stored(None::<crate::element::Reset>);
    view()
        .h(px(100.0))
        .pt(px(10.0))
        .on_press(move |_: &()| match retry.get() {
            Some(reset) => {
                fail.set(again);
                reset.reset();
            }
            None => fail.set(true),
        })
        .child(catch_error(
            move || {
                let mut elements = shown();
                elements.push(dynamic(move || assert!(!fail.get(), "the view failed")));
                elements
            },
            move |_, reset| {
                retry.replace(Some(reset));
                fallback()
            },
        ))
        .into_element()
}

/// [`card_then_view`] small in the view and large in the fallback.
#[component]
fn FailingCard() -> impl IntoElement {
    failing(|| card_then_view(20.0), || card_then_view(40.0), false)
}

/// The photo then the body in the view, the body then a larger photo in
/// the fallback.
#[component]
fn FailingPhotoBeforeTheBody() -> impl IntoElement {
    failing(
        || vec![photo(20.0), body()],
        || vec![body(), photo(40.0)],
        false,
    )
}

/// As the view fails, its card and the fallback's are made of the same
/// elements: the card is made anew, as a `when`'s flip makes it, and the
/// two move as one; the view after it, with no key, keeps its node.
#[test]
fn a_shared_bounds_view_moves_as_one_as_a_catch_error_shows_its_fallback() {
    let (mut c, host, shown) = mount::<FailingCard>();
    let [card, beside] = shown[..] else {
        panic!("the card and the view after it");
    };
    let inner = children(&c, card)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new, kept] = children(&c, host)[..] else {
        panic!("the fallback's card and the view after it");
    };
    assert_ne!(new, card);
    assert_eq!(kept, beside);
    assert_fades_with_its_content(&batch, card, inner);
    assert_eq!(
        frames_of(&batch, new),
        vec![
            (rect(0.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 10.0, 40.0, 40.0), MOVE)
        ]
    );
}

/// The reset back: the fallback's card leaves, the view's is made anew
/// and moves from where the fallback's showed.
#[test]
fn a_shared_bounds_view_moves_as_one_as_a_catch_error_resets_its_view() {
    let (mut c, host, shown) = mount::<FailingCard>();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit().unwrap();
    let [card, beside] = children(&c, host)[..] else {
        panic!("the fallback's card and the view after it");
    };
    assert_eq!(beside, shown[1]);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new, kept] = children(&c, host)[..] else {
        panic!("the view's card and the view after it");
    };
    assert_ne!(new, card);
    assert_eq!(kept, beside);
    assert!(!deleted(&batch, card));
    assert_eq!(
        frames_of(&batch, new),
        vec![
            (rect(0.0, 10.0, 40.0, 40.0), None),
            (rect(0.0, 10.0, 20.0, 20.0), MOVE)
        ]
    );
}

/// The keyed photo takes no place of the body's either way: the body
/// keeps its node (and what is in it) though the two swap places, and the
/// photo is made anew, moving from where the other one showed.
#[test]
fn a_view_with_no_key_keeps_its_node_as_a_catch_error_fails_and_resets() {
    let (mut c, host, shown) = mount::<FailingPhotoBeforeTheBody>();
    let [old_photo, body] = shown[..] else {
        panic!("the photo and the body");
    };
    let inner = children(&c, body)[0];
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [kept, photo] = children(&c, host)[..] else {
        panic!("the body and the fallback's photo");
    };
    assert_eq!(kept, body);
    assert_eq!(children(&c, body), vec![inner]);
    assert_ne!(photo, old_photo);
    assert!(deleted(&batch, old_photo));
    assert_eq!(
        frames_of(&batch, photo),
        vec![
            (rect(0.0, 10.0, 20.0, 20.0), None),
            (rect(0.0, 20.0, 40.0, 40.0), MOVE)
        ]
    );
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().unwrap();
    let [new_photo, kept] = children(&c, host)[..] else {
        panic!("the view's photo and the body");
    };
    assert_eq!(kept, body);
    assert_eq!(children(&c, body), vec![inner]);
    assert_ne!(new_photo, photo);
    assert!(deleted(&batch, photo));
    assert_eq!(
        frames_of(&batch, new_photo),
        vec![
            (rect(0.0, 20.0, 40.0, 40.0), None),
            (rect(0.0, 10.0, 20.0, 20.0), MOVE)
        ]
    );
}

/// A reset while the view shows makes it again on the side it shows: no
/// switch, so the card keeps its node and nothing is made.
#[test]
fn a_catch_error_reset_while_its_view_shows_keeps_its_shared_bounds_view() {
    let (mut c, host, _) = mount::<FailingCard>();
    for _ in 0..2 {
        c.component_event(host, EventKind::Press, &EventPayload::None);
        c.commit().unwrap();
    }
    let shown = children(&c, host);
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit();
    assert_eq!(children(&c, host), shown);
    assert!(!batch.as_ref().is_some_and(creates));
}

/// [`FailingCard`] whose view fails again as it is made again.
#[component]
fn FailingCardAgain() -> impl IntoElement {
    failing(|| card_then_view(20.0), || card_then_view(40.0), true)
}

/// A reset whose view fails again as it is made: the view and then the
/// fallback are applied in one commit, each a flip. The fallback shows
/// where it showed with nothing moving, and the view without a key keeps
/// its node through both.
#[test]
fn a_catch_error_failing_again_as_it_resets_shows_its_fallback_in_place() {
    let (mut c, host, shown) = mount::<FailingCardAgain>();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    c.commit().unwrap();
    let old = children(&c, host)[0];
    // It got there: on its way it would go on (`shared_motion.rs`).
    c.settle_shared(old);
    c.commit();
    c.component_event(host, EventKind::Press, &EventPayload::None);
    let batch = c.commit().expect("the view and the fallback made again");
    let [card, beside] = children(&c, host)[..] else {
        panic!("the fallback's card and the view after it");
    };
    assert_eq!(beside, shown[1]);
    // Each round is a flip: the fallback's card is made anew where the old
    // one was, and the old one goes; nothing moves.
    assert_ne!(card, old);
    assert!(deleted(&batch, old));
    assert!(
        frames_of(&batch, card)
            .iter()
            .all(|&(frame, motion)| frame == rect(0.0, 10.0, 40.0, 40.0) && motion.is_none())
    );
}

thread_local! {
    /// [`ReleasedRows`]: 0, no view carries a key; 1, a view beside the
    /// rows does; 2, each row does.
    static KEYED: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// 100 rows (a view holding a text) in one `when`, shown and hidden by a
/// press, as [`KEYED`] says.
#[component]
fn ReleasedRows() -> impl IntoElement {
    let shown = signal(true);
    let keyed = KEYED.with(std::cell::Cell::get);
    view()
        .on_press(move |_: &()| shown.update(|s| *s = !*s))
        .child(
            view()
                .h(px(10.0))
                .shared_element((keyed == 1).then(|| "beside".into())),
        )
        .child(when(shown, move || {
            (0..100)
                .map(|i| {
                    view()
                        .h(px(20.0))
                        .p(px(2.0))
                        .shared_element((keyed == 2).then(|| format!("row-{i}").into()))
                        .child(view().flex_1().child(text("row")))
                })
                .collect::<Vec<_>>()
        }))
}

/// `cargo test --release -p nsh-core --lib bench_region_release -- --ignored --nocapture`:
/// a `when` of 100 rows hidden (the event and the commit that releases
/// them), with no key, a key beside them and a key on each row.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_region_release() {
    use std::time::{Duration, Instant};
    println!("µs releasing 100 rows of a region: median (best) of 1000 | mount items");
    for (keyed, label) in [(0, "no key"), (1, "key beside"), (2, "keyed rows")] {
        KEYED.with(|k| k.set(keyed));
        let mut c = core();
        c.mount_root(&Root::of::<ReleasedRows>());
        let batch = c.commit().unwrap();
        let host = super::views::root_host(&batch);
        let mut times = Vec::new();
        let mut items = 0;
        for round in 0..1100 {
            let start = Instant::now();
            c.component_event(host, EventKind::Press, &EventPayload::None);
            let batch = c.commit();
            // The first 100 warm up.
            if round >= 100 {
                times.push(start.elapsed());
            }
            items = batch.map_or(0, |b| b.items.len());
            // Shown again for the next round.
            c.component_event(host, EventKind::Press, &EventPayload::None);
            c.commit();
        }
        times.sort();
        let us = |d: Duration| d.as_secs_f64() * 1e6;
        println!(
            "{label:<10} | {:>8.1} ({:>8.1}) | {items:>5}",
            us(times[times.len() / 2]),
            us(times[0])
        );
    }
    KEYED.with(|k| k.set(0));
}

/// 100 rows (a view holding a text) in each branch of one `when`, the
/// branches of the same elements but for their height, flipped by a
/// press; keys as [`KEYED`] says.
#[component]
fn FlippedRows() -> impl IntoElement {
    let open = signal(false);
    let keyed = KEYED.with(std::cell::Cell::get);
    let rows = move |h: f32| {
        (0..100)
            .map(|i| {
                view()
                    .h(px(h))
                    .p(px(2.0))
                    .shared_element((keyed == 2).then(|| format!("row-{i}").into()))
                    .child(view().flex_1().child(text("row")))
            })
            .collect::<Vec<_>>()
    };
    view()
        .on_press(move |_: &()| open.update(|o| *o = !*o))
        .child(
            view()
                .h(px(10.0))
                .shared_element((keyed == 1).then(|| "beside".into())),
        )
        .child(when(open, move || rows(30.0)).otherwise(move || rows(20.0)))
}

/// `cargo test --release -p nsh-core --lib bench_when_flip -- --ignored --nocapture`:
/// a `when` of 100 rows flipped to its other branch of the same elements
/// (the event and the commit), with no key, a key beside them and a key on
/// each row.
#[test]
#[ignore = "a benchmark; run it in release with --ignored --nocapture"]
fn bench_when_flip() {
    use std::time::{Duration, Instant};
    println!("µs flipping a when of 100 rows: median (best) of 1000 | mount items");
    for (keyed, label) in [(0, "no key"), (1, "key beside"), (2, "keyed rows")] {
        KEYED.with(|k| k.set(keyed));
        let mut c = core();
        c.mount_root(&Root::of::<FlippedRows>());
        let batch = c.commit().unwrap();
        let host = super::views::root_host(&batch);
        let mut times = Vec::new();
        let mut items = 0;
        for round in 0..1100 {
            let start = Instant::now();
            c.component_event(host, EventKind::Press, &EventPayload::None);
            let batch = c.commit();
            // The first 100 warm up.
            if round >= 100 {
                times.push(start.elapsed());
            }
            items = batch.map_or(0, |b| b.items.len());
        }
        times.sort();
        let us = |d: Duration| d.as_secs_f64() * 1e6;
        println!(
            "{label:<10} | {:>8.1} ({:>8.1}) | {items:>5}",
            us(times[times.len() / 2]),
            us(times[0])
        );
    }
    KEYED.with(|k| k.set(0));
}
