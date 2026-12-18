import { mount, signal, Text, View } from "nsh";
import { TextView } from "nsh/base";

// Two texts 8 points apart in a selectable view, and three paragraphs of a
// selectable TextView, each reporting what a copy of its selection gives.
function App() {
  const view = signal("");
  const doc = signal("");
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
      <Text selectable={false}>{`view ${view()}`}</Text>
      <Text selectable={false}>{`doc ${doc()}`}</Text>
    </View>
  );
}

mount(App);
