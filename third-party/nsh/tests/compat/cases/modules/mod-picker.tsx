// A case of the API's test suite (docs/dev/compatibility.md):
// `nsh/picker` on the headless runtime, where no system picker answers:
// a pick is a promise, which never throws: options out of range reject it
// with a `RangeError`, and a pick the app may make waits for the user
// (pending there; a picker the user cancels resolves it with no images).
// `pickFiles` behaves the same, `maxSize` (bytes) out of range rejecting it
// too. `nsh/desktop`'s `FileDialog` is desktop-only: on iOS (the platform the
// case runs as), `openFolder` and `saveFile` reject with
// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` rather than resolving as a cancel.
// Its script checks each.
import { Text, View, signal } from "nsh";
import { Picker, type PickedFile, type PickedImage } from "nsh";
import { FileDialog } from "nsh/desktop";

function App() {
  const result = signal("not picked");
  const refused = signal("none");
  const files = signal("not picked");
  const filesRefused = signal("none");
  const sizeRefused = signal("none");
  const folderRefused = signal("none");
  const folder = signal("not picked");
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Picked: ${result()}`}</Text>
      <Text>{`Refused: ${refused()}`}</Text>
      <Text>{`Files: ${files()}`}</Text>
      <Text>{`Files refused: ${filesRefused()}`}</Text>
      <Text>{`Size refused: ${sizeRefused()}`}</Text>
      <Text>{`Folder refused: ${folderRefused()}`}</Text>
      <Text>{`Folder: ${folder()}`}</Text>
      <View
        testID="pick"
        onPress={() => {
          try {
            Picker.pickImages({ multiple: true, limit: 0 }).catch((e: Error) => refused.set(`rejected ${e.name}`));
          } catch (e) {
            refused.set(`threw ${(e as Error).name}`);
          }
          const pick = Picker.pickImages({ multiple: true, limit: 4, maxDimension: 2048, quality: 0.8, format: "compatible" });
          result.set(typeof pick.then === "function" ? "pending" : "not a promise");
          pick.then(
            (images: PickedImage[]) => result.set(`${images.length} images`),
            (e) => result.set(`failed: ${e}`),
          );
        }}
      >
        <Text>Pick</Text>
      </View>
      <View
        testID="pick-files"
        onPress={() => {
          Picker.pickFiles({ multiple: true, limit: 0 }).catch((e: Error) => filesRefused.set(`rejected ${e.name}`));
          Picker.pickFiles({ maxSize: -1 }).catch((e: Error) => sizeRefused.set(`rejected ${e.name}`));
          const pick = Picker.pickFiles({
            multiple: true,
            limit: 4,
            filters: [{ name: "Documents", extensions: ["pdf", "md"] }],
            maxSize: 10 * 1024 * 1024,
          });
          files.set(typeof pick.then === "function" ? "pending" : "not a promise");
          pick.then(
            (picked: PickedFile[]) => {
              // A file past `maxSize` comes unread: its name and size only.
              const unread = picked.filter((p) => p.status === "tooLarge" && p.file === null);
              files.set(`${picked.length} files, ${unread.map((p) => `${p.name} ${p.type} ${p.size}`).join(", ")}`);
            },
            (e) => files.set(`failed: ${e}`),
          );
        }}
      >
        <Text>Pick files</Text>
      </View>
      <View
        testID="pick-folder"
        onPress={() => {
          FileDialog.openFolder().then(
            (path: string | null) => folderRefused.set(`picked ${path}`),
            (e: Error & { code?: string }) => folderRefused.set(`rejected ${e.code}`),
          );
          FileDialog.saveFile({ fileName: "Untitled.md" }).then(
            (path: string | null) => folder.set(`picked ${path}`),
            (e: Error & { code?: string }) => folder.set(`rejected ${e.code}`),
          );
        }}
      >
        <Text>Pick folder</Text>
      </View>
    </View>
  );
}

export default App;
