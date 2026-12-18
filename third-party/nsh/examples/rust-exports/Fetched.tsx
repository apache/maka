// A screen that shows a body Rust fetches (`Ledger.fetchText`) beside the
// accessor Rust owns; `modules.test.tsx` answers the request with a route.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "nsh/base";
import { Ledger } from "rust-exports/native";

const copies = await Ledger.copies();

function Fetched() {
  const body = signal("");
  return (
    <View>
      <Text>{`Copies so far: ${copies().count}`}</Text>
      <Text>{body() ? `Fetched: ${body()}` : "Not fetched"}</Text>
      <Button
        onPress={async () => {
          try {
            body.set(await Ledger.fetchText("https://api.example.com/note"));
          } catch (e) {
            body.set(`failed ${e}`);
          }
        }}
      >
        <Text>Fetch text</Text>
      </Button>
    </View>
  );
}

mount(() => <Window id="main">{Fetched}</Window>);
