import { Input } from "nsh/base";
import { type InputRef, mount, signal, Text, View } from "nsh";

/** A single-line input, a multiline input and another single-line input,
 * in Tab order, with the focused one and the text area's value on screen. */
function App() {
  let editor!: InputRef;
  const focus = signal("none");
  const area = signal("");
  const marked = signal(false);
  const field = (name: string) => (
    <Input
      testID={name}
      placeholder={name}
      onFocus={() => focus.set(name)}
      onBlur={() => focus.set("none")}
      style={{ height: 40, margin: 4 }}
    />
  );
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`focus:${focus()}`}</Text>
      <Text>{`area:${JSON.stringify(area())}`}</Text>
      <Text>{`marked:${marked()}`}</Text>
      {field("before")}
      <Input
        testID="area"
        autoCapitalize="none"
        autoCorrect={false}
        ref={(input) => {
          editor = input;
        }}
        onCompositionChange={({ composing }) => {
          // Tab belongs to the IME until the typed text is committed.
          marked.set(composing);
          if (composing) editor.commitComposition();
        }}
        multiline
        placeholder="area"
        value={area()}
        onChange={({ value }) => area.set(value)}
        onFocus={() => focus.set("area")}
        onBlur={() => focus.set("none")}
        style={{ height: 80, margin: 4 }}
      />
      {field("after")}
    </View>
  );
}

mount(App);
