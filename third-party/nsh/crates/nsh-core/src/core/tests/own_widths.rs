use super::*;
use crate::{element::Root, prelude::*};

#[derive(Clone, PartialEq, Props)]
struct BarsProps {
    #[prop(default)]
    n: u32,
}

#[component]
fn Bars(props: BarsProps) -> impl IntoElement {
    view().children((0..props.n).map(|i| view().w(px(1.0 + i as f32)).h(px(4.0))))
}

/// The mount of `n` bars, the first commit included.
/// `cargo test --release -p nsh-core --lib bench_bars_of_their_own_widths
/// -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_bars_of_their_own_widths() {
    for n in [250u32, 1_000, 2_000, 4_000] {
        let best = (0..5)
            .map(|_| {
                let mut c = core();
                let start = std::time::Instant::now();
                c.mount_root(&Root::new::<Bars>(move || BarsProps { n }));
                c.commit().unwrap();
                start.elapsed()
            })
            .min()
            .unwrap();
        eprintln!("{n} bars: {best:?} a mount");
    }
}
