// A case of the API's test suite (docs/dev/compatibility.md): the ref of
// `DiffView` of `nsh/base` reveals a line of a side (`revealLine`): a line
// in collapsed unchanged lines expands its separator from the nearer end
// and is placed where `vertical` says, without an animation here; in a
// patch the line counts in the file named by `path`, and `"nearest"` (the
// default) brings it to the edge it is past. `onScroll` reports where the
// rows went. A card the app's `renderAnnotation` fills 100 ms after the
// reveal (its content arrives later through the app's own function) still
// leaves the line where the card's whole height puts it: the card is between
// the row at the top of the revealed view and the line, so keeping that row
// in place would not move the view, only aiming at the line again does.
import { Text, View, signal } from "nsh";
import { DiffView, type DiffRevealOptions, type DiffViewRef } from "nsh/base";

const LINES = Array.from({ length: 60 }, (_, i) => `line ${i + 1}`);
const OLD = `${LINES.join("\n")}\n`;
const NEW = `${["line 1 changed", ...LINES.slice(1)].join("\n")}\n`;

const context = (prefix: string, from: number, count: number) =>
  Array.from({ length: count }, (_, i) => ` ${prefix}${from + i}\n`).join("");
const PATCH = `diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ -1,10 +1,10 @@
${context("a", 1, 9)}-a10
+a10 changed
diff --git a/b.txt b/b.txt
--- a/b.txt
+++ b/b.txt
@@ -21,3 +21,3 @@
${context("b", 21, 2)}-b23
+b23 changed
`;

export default function BaseDiffReveal() {
  let diff!: DiffViewRef;
  let patch!: DiffViewRef;
  let late!: DiffViewRef;
  const filled = signal(false);
  const lateScrolled = signal("none");
  const scrolled = signal("none");
  const patchScrolled = signal("none");
  const centered: DiffRevealOptions = { vertical: "center", animated: false };
  return (
    <View style={{ paddingTop: 20 }}>
      <View style={{ width: 390, height: 100 }}>
        <DiffView
          ref={r => (diff = r)}
          oldValue={OLD}
          newValue={NEW}
          onScroll={({ offset, contentSize }) => scrolled.set(`${offset.y} ${contentSize.height}`)}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Scrolled: ${scrolled()}`}</Text>
      <View testID="reveal" style={{ height: 20 }} onPress={() => diff.revealLine("new", 40, centered)} />
      <View style={{ width: 390, height: 100 }}>
        <DiffView
          ref={r => (patch = r)}
          patch={PATCH}
          onScroll={({ offset }) => patchScrolled.set(`${offset.y}`)}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Patch scrolled: ${patchScrolled()}`}</Text>
      <View
        testID="reveal-patch"
        style={{ height: 20 }}
        onPress={() => patch.revealLine("new", 21, { path: "b.txt", animated: false })}
      />
      <View style={{ width: 390, height: 100 }}>
        <DiffView
          ref={r => (late = r)}
          oldValue={OLD}
          newValue={NEW}
          expandAll
          annotations={[{ id: "late", side: "new", line: 39 }]}
          renderAnnotation={() => (
            <View style={{ height: filled() ? 200 : 0 }}>
              <Text>{filled() ? "Late card" : ""}</Text>
            </View>
          )}
          onScroll={({ offset, contentSize }) => lateScrolled.set(`${offset.y} ${contentSize.height}`)}
          style={{ flex: 1 }}
        />
      </View>
      <Text>{() => `Late scrolled: ${lateScrolled()}`}</Text>
      <View
        testID="reveal-late"
        style={{ height: 20 }}
        onPress={() => {
          late.revealLine("new", 40, centered);
          setTimeout(() => filled.set(true), 100);
        }}
      />
    </View>
  );
}
