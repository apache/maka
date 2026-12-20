// A case of the API's test suite (docs/dev/compatibility.md): the app's
// own highlighting of `DiffView` of `nsh/base`: `decorations` color ranges
// of either side's text (a `style`, a `class`, a `token`), and with
// `highlighting={false}` the built-in highlighter leaves the Rust keyword
// `let` plain.
import { View } from "nsh";
import { DiffView, type DiffDecoration } from "nsh/base";

const range = (line: number, start: number, end: number) => ({
  start: { line, column: start },
  end: { line, column: end },
});

const decorations: DiffDecoration[] = [
  { side: "old", range: range(0, 4, 9), style: { color: "#ff0000" } },
  { side: "new", range: range(0, 4, 9), class: "text-[#00ff00]" },
  { side: "new", range: range(1, 4, 8), token: "number" },
  { side: "new", range: range(1, 0, 0), lineStyle: { backgroundColor: "#0000ff" } },
];

export default function BaseDiffDecorations() {
  return (
    <View style={{ paddingTop: 20 }}>
      <DiffView
        testID="diff-decorations"
        oldValue={"let stale = 1;\n"}
        newValue={"let fresh = 1;\nlet more = 2;\n"}
        language="rust"
        layout="unified"
        highlighting={false}
        decorations={decorations}
        style={{ width: 390, height: 120 }}
      />
    </View>
  );
}
