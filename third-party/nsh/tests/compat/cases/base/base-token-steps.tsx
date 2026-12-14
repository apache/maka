// A case of the API's test suite (docs/dev/compatibility.md): the named
// steps of `rounded-*` and `text-*` read the theme's numbers of the same
// names, as Tailwind 4's `--radius-*` and `--text-*`: `rounded-md` the
// theme's `radius-md` (`rounded` and `rounded-t` its `radius-sm`), `text-sm`
// its `text-sm` as the font size. Without such a token, as under nsh.json's
// theme here, they are Tailwind's steps; `setTheme` changes them while the
// app runs, and `null` gives Tailwind's back. Its script checks each.
import { Text, View, cleanup, setTheme } from "nsh";

const steps = {
  cssVars: {
    theme: {
      radius: "0.625rem",
      "radius-sm": "calc(var(--radius) - 4px)",
      "radius-md": "calc(var(--radius) - 2px)",
      "text-sm": "13px",
    },
  },
};

function BaseTokenSteps() {
  cleanup(() => setTheme(null));
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <View testID="step-md" class="h-4 rounded-md" />
      <View testID="step-bare" class="h-4 rounded" />
      <View testID="step-top" class="h-4 rounded-t-md" />
      <View testID="step-lg" class="h-4 rounded-lg" />
      <Text testID="step-text" class="text-sm">
        A step's size
      </Text>
      <Text testID="step-text-line" class="text-sm/6">
        A step's size and a line height
      </Text>
      <View testID="set-steps" onPress={() => setTheme(steps)}>
        <Text>Set the steps</Text>
      </View>
      <View testID="unset-steps" onPress={() => setTheme(null)}>
        <Text>Tailwind's steps</Text>
      </View>
    </View>
  );
}

export default BaseTokenSteps;
