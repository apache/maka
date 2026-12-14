// A case of the API's test suite (docs/dev/compatibility.md): the field
// controls of `nsh/base` take `accessibilityDescribedBy`, the line whose
// text describes them (an error or help line), and screen readers read it
// on the element that takes their focus: a switch's own, each radio of a
// group, each thumb of a slider, a select's and a date picker's trigger, a
// field's input. Its script checks each.
import { Text, View, signal, type ViewRef } from "nsh";
import {
  ColorField,
  ColorPicker,
  Combobox,
  DatePicker,
  NumberInput,
  OtpInput,
  Radio,
  RadioGroup,
  Select,
  Slider,
  Switch,
  TimeField,
} from "nsh/base";

export default function App() {
  const help = signal<ViewRef>();
  const line = () => help() ?? null;
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <Switch accessibilityLabel="Alerts" accessibilityDescribedBy={line()}>
        <Text>Notify me</Text>
      </Switch>
      <RadioGroup accessibilityLabel="Plan" accessibilityDescribedBy={line()}>
        <Radio testID="free" checked><Text>Free</Text></Radio>
        <Radio testID="plus"><Text>Plus</Text></Radio>
      </RadioGroup>
      <Slider
        defaultValue={[20, 60]}
        accessibilityLabel="High"
        startAccessibilityLabel="Low"
        accessibilityDescribedBy={line()}
      />
      <Select
        items={[{ value: "apple", title: "Apple" }]}
        accessibilityLabel="Food"
        accessibilityDescribedBy={line()}
        trigger={<View style={{ height: 30 }}><Text>Pick food</Text></View>}
      />
      <NumberInput accessibilityLabel="Amount" accessibilityDescribedBy={line()} />
      <OtpInput accessibilityLabel="Code" accessibilityDescribedBy={line()} />
      <Combobox
        items={[{ value: "rust", title: "Rust" }]}
        accessibilityLabel="Tags"
        accessibilityDescribedBy={line()}
        triggerButton={<View style={{ height: 30 }}><Text>Pick tags</Text></View>}
      />
      <DatePicker
        accessibilityLabel="Deadline"
        accessibilityDescribedBy={line()}
        trigger={<View style={{ height: 30 }}><Text>Pick a day</Text></View>}
      />
      <TimeField accessibilityLabel="Start" accessibilityDescribedBy={line()} />
      <ColorPicker>
        <ColorField accessibilityLabel="Color" accessibilityDescribedBy={line()} class="w-[200px] h-[30px]" />
      </ColorPicker>
      <Text ref={help}>Required for checkout.</Text>
    </View>
  );
}
