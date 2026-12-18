import { mount, signal, Text, View } from "nsh";
import { Accordion, AccordionHeader, AccordionItem, AccordionPanel, AccordionTrigger } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const open = signal<string[]>([]);
  const hidden = signal(true);
  const pressed = signal("none");

  return (
    <View style={{ flex: 1, padding: 10 }}>
      <View testID="hidden-wrap" accessibilityElementsHidden={true}>
        <View
          testID="hidden-btn"
          role="button"
          onPress={() => pressed.set("hidden")}
          style={{ width: 120, height: 24 }}
        >
          <Text>Hidden button</Text>
        </View>
      </View>

      <View testID="no-hide-wrap" importantForAccessibility="no-hide-descendants">
        <View
          testID="no-hide-btn"
          role="button"
          onPress={() => pressed.set("no-hide")}
          style={{ width: 120, height: 24 }}
        >
          <Text>No hide button</Text>
        </View>
      </View>

      <View testID="important-no-wrap" importantForAccessibility="no">
        <View testID="kept-btn" role="button" style={{ width: 120, height: 24 }}>
          <Text>Kept button</Text>
        </View>
      </View>

      <View testID="accessible-false-wrap" accessible={false}>
        <View testID="kept-accessible-btn" role="button" style={{ width: 140, height: 24 }}>
          <Text>Kept accessible button</Text>
        </View>
      </View>

      <View testID="dup-hidden-wrap" accessibilityElementsHidden={true}>
        <View
          testID="dup-hidden-btn"
          role="button"
          onPress={() => pressed.set("dup-hidden")}
          style={{ width: 120, height: 24 }}
        >
          <Text>Duplicate</Text>
        </View>
      </View>
      <View
        testID="dup-visible-btn"
        role="button"
        onPress={() => pressed.set("dup-visible")}
        style={{ width: 120, height: 24 }}
      >
        <Text>Duplicate</Text>
      </View>

      <View testID="reactive-wrap" accessibilityElementsHidden={hidden()}>
        <View testID="reactive-btn" role="button" style={{ width: 120, height: 24 }}>
          <Text>Reactive button</Text>
        </View>
      </View>
      <View
        testID="toggle-reactive"
        role="button"
        onPress={() => hidden.set(!hidden())}
        style={{ width: 120, height: 24 }}
      >
        <Text>Toggle reactive</Text>
      </View>

      <Accordion value={open()} onChange={({ value }) => open.set(value ?? [])}>
        <AccordionItem value="faq">
          <AccordionHeader level={2}>
            <AccordionTrigger testID="accordion-trigger" style={{ width: 120, height: 24 }}>
              <Text>Details</Text>
            </AccordionTrigger>
          </AccordionHeader>
          <AccordionPanel testID="accordion-panel" accessibilityLabel="Details" keepMounted>
            <View testID="panel-btn" role="button" style={{ width: 120, height: 24 }}>
              <Text>Inside panel</Text>
            </View>
          </AccordionPanel>
        </AccordionItem>
      </Accordion>

      <Text>{`Pressed: ${pressed()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
