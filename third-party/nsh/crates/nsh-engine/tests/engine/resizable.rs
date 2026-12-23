//! `nsh/base`'s resizable groups (`ResizablePanelGroup` / `ResizablePanel`
//! and `DockArea`'s splits built on them) mount, update props, and add or
//! remove panels without writing a signal in a component body or an effect:
//! debug builds warn of each such write.

use nsh_core::{EventKind, EventPayload, MountItem, platform::Os};
use nsh_engine::Environment;

use crate::{
    components::{shows, start_with, until},
    logs,
};

const APP: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Button, DockArea, ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { Window } from "nsh/desktop";

console.log("resizable app starts");

const axis = signal<"horizontal" | "vertical">("horizontal");
const leftSize = signal(220);
const showExtra = signal(false);
const dockLayout = signal({
  center: {
    type: "split" as const,
    axis: "vertical" as const,
    sizes: [300, 300],
    children: [
      {
        type: "split" as const,
        axis: "horizontal" as const,
        sizes: [400, 400],
        children: [
          { type: "tabs" as const, panels: ["top-left"], activeIndex: 0 },
          { type: "tabs" as const, panels: ["top-right"], activeIndex: 0 },
        ],
      },
      { type: "tabs" as const, panels: ["bottom"], activeIndex: 0 },
    ],
  },
});

mount(() => (
  <Window id="main">
    <View style={{ flex: 1 }}>
      <Button onPress={() => {
        axis.set("vertical");
        leftSize.set(260);
        showExtra.set(true);
      }}>
        <Text>Update</Text>
      </Button>
      <Button onPress={() => {
        showExtra.set(false);
      }}>
        <Text>Remove</Text>
      </Button>
      <ResizablePanelGroup axis={axis()} style={{ height: 200 }}>
        <ResizablePanel size={leftSize()} minSize={100}>
          <Text>Left</Text>
        </ResizablePanel>
        <ResizablePanel minSize={100}>
          <Text>Right</Text>
        </ResizablePanel>
        <If when={showExtra()}>
          <ResizablePanel minSize={80}>
            <Text>Extra</Text>
          </ResizablePanel>
        </If>
      </ResizablePanelGroup>
      <DockArea
        layout={dockLayout()}
        compact={false}
        style={{ flex: 1 }}
        renderPanel={(panel) => <Text>{panel.id}</Text>}
        renderTab={(tab) => <Text>{tab.panel}</Text>}
      />
      <Text>{showExtra() ? "Resizable updated" : "Resizable ready"}</Text>
    </View>
  </Window>
));
"#;

fn find_button_by_label(batches: &[nsh_core::MountBatch], label: &str) -> Option<u32> {
    let text_id = batches
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|item| match item {
            MountItem::Text { id, text, .. } if text.text == label => Some(*id),
            _ => None,
        })?;
    batches
        .iter()
        .flat_map(|b| &b.items)
        .find_map(|item| match item {
            MountItem::Insert { parent, child, .. } if *child == text_id => Some(*parent),
            _ => None,
        })
}

#[test]
fn resizable_and_dock_mount_and_update_without_signal_write_warnings() {
    logs::capture();
    let (engine, rx) = start_with(
        APP,
        Environment {
            os: Os::MacOs,
            ..Environment::default()
        },
        None,
        None,
    );
    let batches = until(&rx, |b| shows(b, "Resizable ready"));
    assert!(
        batches.iter().any(|b| shows(b, "Resizable ready")),
        "the app mounted"
    );

    let update_btn = find_button_by_label(&batches, "Update").expect("Update button");
    engine
        .control()
        .dispatch_event(update_btn, EventKind::Press, EventPayload::None);
    let updated = until(&rx, |b| shows(b, "Resizable updated"));
    assert!(
        updated.iter().any(|b| shows(b, "Resizable updated")),
        "props updated and extra panel mounted"
    );

    let remove_btn = find_button_by_label(&batches, "Remove").expect("Remove button");
    engine
        .control()
        .dispatch_event(remove_btn, EventKind::Press, EventPayload::None);
    let removed = until(&rx, |b| shows(b, "Resizable ready"));
    assert!(
        removed.iter().any(|b| shows(b, "Resizable ready")),
        "extra panel unmounted"
    );

    // Only this engine's lines: the capture is shared by the whole binary.
    let warned =
        logs::lines_containing_on_thread_of("resizable app starts", "a signal was written in");
    assert!(warned.is_empty(), "{warned:?}");
}
