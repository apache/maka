// A case of the API's test suite (docs/dev/compatibility.md): `text-<step>`
// takes its line height from the theme's `text-<step>--line-height`, as
// Tailwind 4's `--text-*--line-height`: written with a length unit (`22px`,
// `2rem`) it is that length, written without (`1.5`) a multiple of the size.
// `text-sm/6` and `leading-*` keep their own. Without such a token, as under
// nsh.json's theme here, the line height is the step's; `setTheme` changes
// it while the app runs, and `null` gives the step's back. Its script
// checks each.
import { Text, View, cleanup, setTheme } from "nsh";

const lengths = {
  cssVars: {
    theme: {
      "text-sm--line-height": "22px",
      "text-lg--line-height": "2rem",
    },
  },
};

const multiples = {
  cssVars: {
    theme: {
      "text-sm": "12px",
      "text-sm--line-height": "1.5",
      "text-lg--line-height": "calc(var(--text-sm--line-height) * 2)",
    },
  },
};

function BaseTokenLineHeights() {
  cleanup(() => setTheme(null));
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text testID="line-step" class="text-sm">
        A step's line height
      </Text>
      <Text testID="line-large" class="text-lg">
        A larger step
      </Text>
      <Text testID="line-modifier" class="text-sm/6">
        A modifier's line height
      </Text>
      <Text testID="line-leading" class="leading-tight text-sm">
        A leading's line height
      </Text>
      <View testID="set-lengths" onPress={() => setTheme(lengths)}>
        <Text>Line heights as lengths</Text>
      </View>
      <View testID="set-multiples" onPress={() => setTheme(multiples)}>
        <Text>Line heights as multiples</Text>
      </View>
      <View testID="unset-line-heights" onPress={() => setTheme(null)}>
        <Text>The steps' line heights</Text>
      </View>
    </View>
  );
}

export default BaseTokenLineHeights;
