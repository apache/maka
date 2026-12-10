// A case of the API's test suite (docs/dev/compatibility.md): `setTheme`
// makes another theme the app's while it runs, in place of nsh.json's
// `"theme"` (which sets `up` and `radius-card` here) and over shadcn's
// `neutral`, as nsh.json's is (a `font-weight-*` is a number there, as in
// Tailwind 4). `token()` reads it at once and classes naming
// its tokens follow, in each appearance, a page's `headerClass` among them;
// a derived theme's `calc()`, `var()` and `clamp()` resolve;
// a theme with a value NSH cannot read throws a `TypeError` and the theme
// in force stays; `null` gives nsh.json's back. Its script checks each.
import { Text, View, cleanup, setColorScheme, setTheme, signal, token } from "nsh";
import { NavPage, NavStack, createNavStack } from "nsh/base";

const pages = createNavStack<string>(["page"]);

const brand = { cssVars: { light: { up: "#2563eb" }, dark: { up: "#93c5fd" } } };
const derived = {
  cssVars: {
    theme: {
      "font-weight-medium": "500",
      "radius-base": "0.5rem",
      radius: "calc(var(--radius-base) + 4px)",
      "radius-card": "var(--radius)",
      "radius-floor": "clamp(0px, var(--radius) - 16px, 4px)",
    },
    light: { up: "#2563eb" },
    dark: { up: "#93c5fd" },
  },
};
const malformed = [
  ["bad-structure", '{"cssVars":null}'],
  ["bad-function", '{"cssVars":{"light":{"up":"rgb(255 0 0"}}}'],
  ["bad-length", '{"cssVars":{"light":{"up":"#zz"},"dark":{"up":"12px"}}}'],
  ["bad-suffix", '{"cssVars":{"light":{"up":"rgb(255 0 0)garbage"}}}'],
  ["bad-calc", '{"cssVars":{"theme":{"radius-card":"calc(100% - 4px)"}}}'],
] as const;

function BaseSetTheme() {
  const result = signal("none");
  // The next cases see nsh.json's theme in the system's appearance.
  cleanup(() => {
    setTheme(null);
    setColorScheme("system");
  });
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`theme up ${token("up")}`}</Text>
      <Text>{`theme primary ${token("primary")}`}</Text>
      <Text>{`theme radius-card ${token("radius-card")}`}</Text>
      <Text>{`theme font-weight-medium ${token("font-weight-medium")}`}</Text>
      <Text>{`theme result ${result()}`}</Text>
      <View testID="themed" class="h-4 bg-up rounded-(--radius)" />
      <View testID="themed-calc" class="h-4 rounded-[calc(var(--radius)*0.5)]" />
      <NavStack state={pages} style={{ height: 40 }}>
        {() => (
          <NavPage {...{ testID: "page" }} title="Themed page" headerClass="bg-up">
            <Text>A page whose header names a token</Text>
          </NavPage>
        )}
      </NavStack>
      <View
        testID="set"
        onPress={() => {
          setTheme(brand);
          result.set(`set ${token("up")}`);
        }}
      >
        <Text>Set a theme</Text>
      </View>
      <View testID="dark" onPress={() => setColorScheme("dark")}>
        <Text>Go dark</Text>
      </View>
      <View testID="system" onPress={() => setColorScheme("system")}>
        <Text>Follow the system</Text>
      </View>
      <View
        testID="bad"
        onPress={() => {
          try {
            setTheme({ cssVars: { light: { up: "#16a34a" }, dark: { up: "#zz" } } });
            result.set("taken");
          } catch (e) {
            result.set(`refused ${(e as Error).name}`);
          }
        }}
      >
        <Text>Set a theme with a bad value</Text>
      </View>
      {malformed.map(([id, json]) => (
        <View
          testID={id}
          onPress={() => {
            try {
              setTheme(JSON.parse(json));
              result.set(`${id} taken`);
            } catch (e) {
              result.set(`${id} refused ${(e as Error).name}`);
            }
          }}
        >
          <Text>{id}</Text>
        </View>
      ))}
      <View
        testID="set-derived"
        onPress={() => {
          setTheme(derived);
          result.set(`derived ${token("radius-card")} ${token("radius-floor")}`);
        }}
      >
        <Text>Set a derived theme</Text>
      </View>
      <View
        testID="built"
        onPress={() => {
          setTheme(null);
          result.set("built");
        }}
      >
        <Text>The theme it was built with</Text>
      </View>
    </View>
  );
}

export default BaseSetTheme;
