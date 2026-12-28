import { mount, signal, Text, View } from "nsh";
import { TextView } from "nsh/base";

// Two texts 8 points apart in a selectable view, three paragraphs of a
// selectable TextView, and a TextView with a display formula block between
// two paragraphs, each reporting what a copy of its selection gives.
function App() {
  const view = signal("");
  const doc = signal("");
  const math = signal("");
  return (
    <View class="flex-1 gap-6 p-6">
      <View selectable onSelectionChange={(e) => view.set(JSON.stringify(e.text))} class="gap-2">
        <Text testID="first">First text.</Text>
        <Text testID="second">Second text.</Text>
      </View>
      <TextView
        testID="doc"
        markdown={"Paragraph one.\n\nParagraph two.\n\n- Item one\n- Item two"}
        selectable
        onSelectionChange={(e) => doc.set(JSON.stringify(e.text))}
      />
      <TextView
        testID="math"
        markdown={"Before formula.\n\n$$\nx^2 + 1\n$$\n\nAfter formula."}
        selectable
        onSelectionChange={(e) => math.set(JSON.stringify(e.text))}
      />
      <Text selectable={false}>{`view ${view()}`}</Text>
      <Text selectable={false}>{`doc ${doc()}`}</Text>
      <Text selectable={false}>{`math ${math()}`}</Text>
    </View>
  );
}

mount(App);
