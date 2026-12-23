//! `nsh/base`'s roving groups (`Toolbar`, `Tabs`, `RadioGroup`,
//! `ToggleGroup`) mount from TSX without writing a signal in a component
//! body or an effect: debug builds warn of each such write (#6360).

use nsh_core::platform::Os;
use nsh_engine::Environment;

use crate::{
    components::{shows, start_with, until},
    logs,
};

const APP: &str = r#"import { mount, signal, Text } from "nsh";
import { Button, Radio, RadioGroup, Tab, Tabs, Toggle, ToggleGroup, Toolbar } from "nsh/base";
import { Window } from "nsh/desktop";
console.log("roving app starts");
const tab = signal("a");
const radio = signal("x");
const bold = signal(false);
mount(() => (
  <Window id="main">
    <Toolbar>
      <Button onPress={() => {}}><Text>Back</Text></Button>
      <Button onPress={() => {}}><Text>Forward</Text></Button>
    </Toolbar>
    <ToggleGroup>
      <Toggle pressed={bold()} onPressedChange={(on) => bold.set(on)}><Text>B</Text></Toggle>
      <Toggle><Text>I</Text></Toggle>
    </ToggleGroup>
    <Tabs>
      <Tab selected={tab() === "a"} onPress={() => tab.set("a")}><Text>A</Text></Tab>
      <Tab selected={tab() === "b"} onPress={() => tab.set("b")}><Text>B tab</Text></Tab>
    </Tabs>
    <RadioGroup accessibilityLabel="Pick">
      <Radio checked={radio() === "x"} onChange={() => radio.set("x")}><Text>X</Text></Radio>
      <Radio checked={radio() === "y"} onChange={() => radio.set("y")}><Text>Y</Text></Radio>
    </RadioGroup>
    <Text>Roving mounted</Text>
  </Window>
));
"#;

#[test]
fn roving_groups_mount_without_signal_write_warnings() {
    logs::capture();
    let (_engine, rx) = start_with(
        APP,
        Environment {
            os: Os::MacOs,
            ..Environment::default()
        },
        None,
        None,
    );
    let batches = until(&rx, |b| shows(b, "Roving mounted"));
    assert!(
        batches.iter().any(|b| shows(b, "Roving mounted")),
        "the app mounted"
    );
    // Only this engine's lines: the engines of other tests in this process
    // can write signals in effects and warn of it.
    let warned =
        logs::lines_containing_on_thread_of("roving app starts", "a signal was written in");
    assert!(warned.is_empty(), "{warned:?}");
}

/// Groups whose items an `Each` of the app's own component makes, then
/// reorders: each item registers from its body and the group puts the
/// items back in tree order (#6733).
const EACH_APP: &str = r#"import { mount, signal, Text, View } from "nsh";
import { Button, Radio, RadioGroup, Tab, Tabs, Toggle, ToggleGroup, Toolbar } from "nsh/base";
console.log("roving each app starts");
const options = signal([{ value: "a", label: "A" }, { value: "b", label: "B" }]);
function Page() {
  const value = signal("a");
  setTimeout(() => {
    options.set([...options()].reverse());
    setTimeout(() => value.set("reordered"), 0);
  }, 0);
  return (
    <View>
      <Tabs orientation="horizontal" accessibilityLabel="Options">
        <Each of={options()} key={(option) => option.value}>
          {(option) => (
            <Tab selected={option().value === value()} onPress={() => value.set(option().value)}>
              <Text>{`tab ${option().label}`}</Text>
            </Tab>
          )}
        </Each>
      </Tabs>
      <ToggleGroup accessibilityLabel="Toggles">
        <Each of={options()} key={(option) => option.value}>
          {(option) => (
            <Toggle pressed={option().value === value()}><Text>{`toggle ${option().label}`}</Text></Toggle>
          )}
        </Each>
      </ToggleGroup>
      <RadioGroup accessibilityLabel="Radios">
        <Each of={options()} key={(option) => option.value}>
          {(option) => (
            <Radio checked={option().value === value()}><Text>{`radio ${option().label}`}</Text></Radio>
          )}
        </Each>
      </RadioGroup>
      <Toolbar>
        <Each of={options()} key={(option) => option.value}>
          {(option) => (
            <Button onPress={() => value.set(option().value)}><Text>{`button ${option().label}`}</Text></Button>
          )}
        </Each>
      </Toolbar>
      <Text>{`value ${value()}`}</Text>
    </View>
  );
}
mount(() => <Page />);
"#;

#[test]
fn roving_items_made_by_an_each_write_no_signal_in_a_component_body() {
    logs::capture();
    let (_engine, rx) = start_with(
        EACH_APP,
        Environment {
            os: Os::MacOs,
            ..Environment::default()
        },
        None,
        None,
    );
    let batches = until(&rx, |b| shows(b, "value reordered"));
    assert!(
        batches.iter().any(|b| shows(b, "value reordered")),
        "the app mounted and reordered its items"
    );
    let warned =
        logs::lines_containing_on_thread_of("roving each app starts", "a signal was written in");
    assert!(warned.is_empty(), "{warned:?}");
}
