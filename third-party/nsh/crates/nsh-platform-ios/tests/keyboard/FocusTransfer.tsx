import { Input } from "nsh/base";
import { type InputRef, mount, signal, Text, View, type ViewRef } from "nsh";

/** A first Tab stop, a view that takes keys and can be blurred or removed
 * (a tap focuses it: it takes no presses), and a native input: what the
 * root does when no responder is left, and what it must not take from an
 * input. */
function App() {
  let pad!: ViewRef;
  let editor!: InputRef;
  const focus = signal("none");
  const text = signal("");
  const blurs = signal(0);
  const visible = signal(true);
  const row = { height: 32, backgroundColor: "#eeeeee", margin: 4 };
  return (
    <View style={{ flex: 1, paddingTop: 64, backgroundColor: "#ffffff" }}>
      <Text>{`focus:${focus()}`}</Text>
      <Text>{`input:${text()}`}</Text>
      <Text>{`fieldBlurs:${blurs()}`}</Text>
      <View
        testID="first"
        focusable
        onPress={() => {}}
        onFocus={() => focus.set("first")}
        style={row}
      >
        <Text>first</Text>
      </View>
      {visible() ? (
        <View
          ref={(value) => {
            pad = value;
          }}
          testID="pad"
          focusable
          onFocus={() => focus.set("pad")}
          onBlur={() => focus.set("none")}
          style={row}
        >
          <Text>pad</Text>
        </View>
      ) : null}
      <View
        testID="blurPad"
        focusable={false}
        onPress={() => pad.blur()}
        style={row}
      >
        <Text>blur pad</Text>
      </View>
      <View
        testID="removePad"
        focusable={false}
        onPress={() => visible.set(false)}
        style={row}
      >
        <Text>remove pad</Text>
      </View>
      <Input
        testID="field"
        autoCapitalize="none"
        autoCorrect={false}
        ref={(input) => {
          editor = input;
        }}
        onCompositionChange={({ composing }) => {
          // Keep the two literal keystrokes separate from IME syllable segmentation.
          if (composing) editor.commitComposition();
        }}
        style={{ height: 44 }}
        onFocus={() => focus.set("field")}
        onBlur={() => {
          blurs.set(blurs() + 1);
          focus.set("none");
        }}
        onChange={({ value }) => text.set(value)}
      />
    </View>
  );
}

mount(App);
