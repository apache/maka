// A case of the API's test suite (docs/dev/compatibility.md): a
// decoration that draws the app's component in the text (`setDecorations`'
// `kind: "view"`). The component gets `RichDecorationViewProps` (`editor`,
// `getPos()`), is not in the document, follows an edit before it, is kept
// where a call with its `spec.key` puts it, and arrives with a transaction the app
// commits later (`dispatchTransaction`). One without a `view` throws.
import { Text, View, signal } from "nsh";
import {
  RichDecorationViewProps,
  RichEditor,
  RichEditorPlugin,
  RichEditorSession,
  type RichTransactionJSON,
  StarterKit,
  chain,
  createRichEditor,
  insertText,
  setTextSelection,
} from "nsh/base";

let calls = 0;
const mounts = signal(0);
const facts = signal("none");
let shown: RichDecorationViewProps | undefined;

function References(props: RichDecorationViewProps) {
  mounts.set(++calls);
  shown = props;
  facts.set(`${props instanceof RichDecorationViewProps} ${props.editor instanceof RichEditorSession}`);
  return <Text>3 references</Text>;
}

const Later = () => <Text>Shown later</Text>;

export default function BaseRichEditorDecorationView() {
  const editor = createRichEditor({
    extensions: [StarterKit],
    plugins: [new RichEditorPlugin("refs")],
    content: "Plan",
  });
  const show = (pos: number) =>
    editor.setDecorations("refs", [{ from: pos, kind: "view", side: 1, view: References, spec: { key: "refs" } }]);
  show(5);
  const pos = signal("none");
  let refused = "no";
  try {
    editor.setDecorations("refs", [{ from: 1, kind: "view" }]);
  } catch (e) {
    refused = e instanceof TypeError ? "refused" : "other";
  }
  const held = createRichEditor({
    extensions: [StarterKit],
    plugins: [new RichEditorPlugin("later")],
    content: "Held",
  });
  let waiting: RichTransactionJSON | undefined;
  held.dispatchTransaction = (tr) => {
    waiting = tr;
  };
  held.setDecorations("later", [{ from: 5, kind: "view", view: Later }]);
  return (
    <View style={{ gap: 4 }}>
      <Text>{`DecorationViewFacts: ${facts()} missing ${refused}`}</Text>
      <Text>{`DecorationViewMounts: ${mounts()} pos ${pos()}`}</Text>
      <View onPress={() => editor.run(chain([setTextSelection(1), insertText("Go ")]))}>
        <Text>TypeBeforeReferences</Text>
      </View>
      <View onPress={() => pos.set(`${shown?.getPos()} in ${editor.getText()}`)}>
        <Text>ReadReferencesPos</Text>
      </View>
      <View onPress={() => show(3)}>
        <Text>MoveReferences</Text>
      </View>
      <View onPress={() => editor.setDecorations("refs", [])}>
        <Text>ClearReferences</Text>
      </View>
      <View onPress={() => waiting && held.applyTransaction(waiting)}>
        <Text>CommitHeld</Text>
      </View>
      <RichEditor editor={editor} style={{ height: 80 }} />
      <RichEditor editor={held} style={{ height: 80 }} />
    </View>
  );
}
