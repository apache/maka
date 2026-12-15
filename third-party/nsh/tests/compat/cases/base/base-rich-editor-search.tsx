// A case of the API's test suite (docs/dev/compatibility.md): find and
// replace in the rich text editor of `nsh/base` without a view, after
// `prosemirror-search`: the `search` plugin, `setSearchState`, the commands
// (`findNext`, `findPrev`, their `NoWrap` forms, `replaceNext`,
// `replaceNextNoWrap`, `replaceCurrent`, `replaceAll`) and the session's
// `getSearchState` / `getMatchHighlights`. Each line shows one result; its
// script checks each.
import { Text, View, signal } from "nsh";
import {
  createRichEditor,
  findNext,
  findNextNoWrap,
  findPrev,
  findPrevNoWrap,
  replaceAll,
  replaceCurrent,
  replaceNext,
  replaceNextNoWrap,
  search,
  setSearchState,
  setTextSelection,
  starterKit,
  undo,
} from "nsh/base";

function App() {
  const lines = signal<string[]>([]);

  const run = () => {
    const out: string[] = [];
    const step = (name: string, f: () => string) => {
      try {
        out.push(`${name}: ${f()}`);
      } catch (e) {
        out.push(`${name}: threw ${(e as Error).message}`);
      }
    };

    const make = (content: string) =>
      createRichEditor({ content, format: "markdown", plugins: [starterKit(), search({ matchClass: "bg-amber-400/30", activeMatchClass: "bg-amber-400/70" })] });
    const editor = make("one two one\n\ntwo");
    const selected = () => {
      const s = editor.selection;
      return `${s.anchor}-${s.head}`;
    };
    const text = (e: typeof editor) => e.getText().trim().replace(/\n+/g, "|");
    const ranges = (e: typeof editor) => e.getMatchHighlights().map((r) => `${r.from}-${r.to}`).join(",");

    step("Query", () => {
      const set = editor.run(setSearchState({ search: "TWO", replace: "2" }));
      const state = editor.getSearchState();
      return `${set} ${state?.query.search} ${state?.query.caseSensitive} ${state?.range ?? "all"} ${ranges(editor)}`;
    });
    step("FindNext", () => {
      editor.run(setTextSelection(1));
      const first = editor.run(findNext());
      const at = selected();
      editor.run(findNext());
      const second = selected();
      editor.run(findNext());
      return `${first} ${at} ${second} ${selected()}`;
    });
    step("FindPrev", () => {
      editor.run(findPrev());
      const wrapped = selected();
      editor.run(findPrev());
      return `${wrapped} ${selected()}`;
    });
    step("NoWrap", () => {
      editor.run(findNextNoWrap());
      const last = selected();
      const past = editor.run(findNextNoWrap());
      editor.run(setTextSelection(1));
      const before = editor.run(findPrevNoWrap());
      return `${last} ${past} ${before}`;
    });
    step("ReplaceNext", () => {
      editor.run(setTextSelection(1));
      const selectedFirst = editor.run(replaceNext());
      const replaced = editor.run(replaceNext());
      return `${selectedFirst} ${replaced} ${text(editor)} ${selected()}`;
    });
    step("ReplaceCurrent", () => {
      const replaced = editor.run(replaceCurrent());
      const again = editor.run(replaceCurrent());
      return `${replaced} ${again} ${text(editor)} [${ranges(editor)}]`;
    });
    step("ReplaceNoWrap", () => {
      editor.run(setSearchState({ search: "o", replace: "0", caseSensitive: true }));
      editor.run(setTextSelection(1));
      editor.run(findNextNoWrap());
      const one = editor.run(replaceNextNoWrap());
      return `${one} ${text(editor)} ${selected()}`;
    });
    step("ReplaceAll", () => {
      const all = make("one two one\n\none");
      all.run(setSearchState({ search: "one", replace: "1" }));
      const replaced = all.run(replaceAll());
      const after = `${text(all)} ${all.getMatchHighlights().length}`;
      all.run(undo());
      return `${replaced} ${after} ${text(all)}`;
    });
    step("Regexp", () => {
      const re = make("ab cd efg");
      re.run(setSearchState({ search: "(\\w)(\\w+)", regexp: true, wholeWord: true, replace: "$2$1" }, { from: 1, to: 6 }));
      const found = ranges(re);
      re.run(replaceAll());
      return `${found} ${text(re)}`;
    });
    step("Invalid", () => {
      const set = editor.run(setSearchState({ search: "(", regexp: true }));
      return `${set} ${editor.getMatchHighlights().length} ${editor.run(findNext())} ${editor.run(replaceAll())}`;
    });
    step("Literal", () => {
      const quoted = createRichEditor({ content: "a\\tb", plugins: [search({ initialQuery: { search: "\\t", literal: true, replace: "\\n" } })] });
      return `${quoted.getMatchHighlights().length} ${quoted.getSearchState()?.query.literal}`;
    });
    step("Without", () => {
      const plain = createRichEditor({ content: "x" });
      return `${plain.getSearchState() == null} ${plain.getMatchHighlights().length}`;
    });
    lines.set(out);
  };

  return (
    <View style={{ flex: 1, paddingTop: 60, paddingLeft: 20, gap: 4 }}>
      <View onPress={run}><Text>RunSearch</Text></View>
      {() => lines().map((line) => <Text>{line}</Text>)}
    </View>
  );
}

export default App;
