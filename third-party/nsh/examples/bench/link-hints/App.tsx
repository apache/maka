// A Markdown document of 2,000 links (`LINKS`), each with the hint that
// shows where it goes, under a counter: each press of Count is a commit
// that changes none of the links. `press.test.tsx` opens it on a desktop,
// where the links listen to the pointer for their hints.
import { mount, signal, Text, View } from "nsh";
import { Button, TextView } from "nsh/base";
import { Window } from "nsh/desktop";

const LINKS = 2_000;
const paragraph = (i: number) =>
  `Paragraph ${i} links [the guide](https://example.com/guide/${i}) and ` +
  `[the reference](https://example.com/reference/${i}).\n\n`;
const markdown = Array.from({ length: LINKS / 2 }, (_, i) => paragraph(i)).join("");

function App() {
  const count = signal(0);
  return (
    <View style={{ flex: 1 }}>
      <Button testID="count" onPress={() => count.set(count() + 1)}>
        <Text>{`Count ${count()}`}</Text>
      </Button>
      <TextView markdown={markdown} />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
