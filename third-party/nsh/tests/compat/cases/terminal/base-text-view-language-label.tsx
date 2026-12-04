// A case of the API's test suite (docs/dev/compatibility.md): `TextView`
// of `nsh/base` in a terminal, where a code block names its language in a
// label above its code; a view whose app names the language itself, in a
// header of its own, turns the label off (`codeBlockLanguageLabel`).
// Its script checks each.
import { Text, View } from "nsh";
import { TextView } from "nsh/base";

export default function App() {
  return (
    <View style={{ flex: 1, gap: 1 }}>
      <TextView markdown={"```toml\nname = 1\n```"} />
      <View>
        <Text>Python · 1 line</Text>
        <TextView codeBlockLanguageLabel={false} markdown={"```python\nprint(1)\n```"} />
      </View>
    </View>
  );
}
