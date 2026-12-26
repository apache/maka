//! `nsh/base`'s `Carousel`, `Toast` and `DiffView` mount and follow their
//! props from TSX without writing a signal in a component body or an
//! effect: debug builds warn of each such write.

use nsh_core::platform::Os;
use nsh_engine::Environment;

use crate::{
    components::{shows, start_with, until},
    logs,
};

const CAROUSEL: &str = r#"import { mount, signal, Text } from "nsh";
import { Carousel, CarouselContent, CarouselItem, CarouselNext, CarouselPagination, CarouselPaginationItem } from "nsh/base";
import { Window } from "nsh/desktop";
console.log("carousel app starts");
const slides = signal(["a", "b"]);
setTimeout(() => slides.set(["c", "a", "b"]), 0);
mount(() => (
  <Window id="main">
    <Carousel accessibilityLabel="Photos">
      <CarouselContent>
        <Each of={slides()} key={(slide) => slide}>
          {(slide) => <CarouselItem><Text>{`slide ${slide()}`}</Text></CarouselItem>}
        </Each>
      </CarouselContent>
      <CarouselNext><Text>Next</Text></CarouselNext>
      <CarouselPagination>
        <Each of={slides()} key={(slide) => slide}>
          {(slide, i) => <CarouselPaginationItem index={i()}><Text>{`dot ${slide()}`}</Text></CarouselPaginationItem>}
        </Each>
      </CarouselPagination>
    </Carousel>
  </Window>
));
"#;

const TOAST_AND_DIFF: &str = r#"import { mount, signal, Text } from "nsh";
import { DiffView, Toast } from "nsh/base";
import { Window } from "nsh/desktop";
console.log("toast and diff app starts");
const text = signal("const a = 2;");
setTimeout(() => text.set("const a = 3;"), 0);
mount(() => (
  <Window id="main">
    <Toast accessibilityLabel="Saved"><Text>Saved</Text></Toast>
    <DiffView oldValue="const a = 1;" newValue={text()} language="a.ts" />
    <Text>{`now ${text()}`}</Text>
  </Window>
));
"#;

/// Runs `app`, which logs `starts` first, until it shows `shown`: it warned
/// of no signal write.
fn assert_no_write_warnings(app: &str, starts: &str, shown: &str) {
    logs::capture();
    let (_engine, rx) = start_with(
        app,
        Environment {
            os: Os::MacOs,
            ..Environment::default()
        },
        None,
        None,
    );
    let batches = until(&rx, |b| shows(b, shown));
    assert!(batches.iter().any(|b| shows(b, shown)), "{shown} shows");
    // Only this engine's lines: the engines of other tests in this process
    // can write signals in effects and warn of it.
    let warned = logs::lines_containing_on_thread_of(starts, "a signal was written in");
    assert!(warned.is_empty(), "{warned:?}");
}

#[test]
fn a_carousel_mounts_and_takes_a_slide_without_signal_write_warnings() {
    assert_no_write_warnings(CAROUSEL, "carousel app starts", "dot c");
}

#[test]
fn a_toast_and_a_diff_mount_and_change_without_signal_write_warnings() {
    assert_no_write_warnings(
        TOAST_AND_DIFF,
        "toast and diff app starts",
        "now const a = 3;",
    );
}
