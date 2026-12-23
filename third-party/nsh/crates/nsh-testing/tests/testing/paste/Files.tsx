import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Input } from "nsh/base";

// A field that reports the name, MIME type, size and text of the pasted file
// so tests can check `app.paste(..., { files })` with paths and `file:` URLs.
function Files() {
  const pasted = signal("none");
  return (
    <View style={{ flex: 1, padding: 16, gap: 8 }}>
      <Input
        testID="field"
        pasteBehavior="report"
        onPaste={(e) => {
          const file = e.files[0];
          if (!file) {
            pasted.set("empty");
            return;
          }
          void file.text().then((body) => {
            pasted.set(`${file.name}|${file.type}|${file.size}|${body}`);
          });
        }}
      />
      <Text>{`Files: ${pasted()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{Files}</Window>);
