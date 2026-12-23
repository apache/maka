// A case of the API's test suite (docs/dev/compatibility.md): `nsh/updater`
// in a run that is no packaged app (the compat runner): nothing to update
// from, so the checks resolve `null`, a channel's included, the code ran from no package, and
// downloading or restarting into a package, or installing an update as the
// app quits, rejects; the built-in prompt has nothing to ask and resolves; the shell has no packaged
// version but says which NSH runs it; no extension is installed, none is offered
// and none downloads. Its script checks them.
import { Text, View, signal } from "nsh";
import {
  checkForExtension,
  checkForPackage,
  checkForUpdate,
  downloadExtension,
  downloadPackage,
  downloadUpdate,
  installAndRestart,
  installedExtensions,
  installOnQuit,
  promptForUpdate,
  restartToPackage,
  runningPackage,
  shellInfo,
} from "nsh/updater";

function App() {
  const update = signal("pending");
  const runtimeUpdate = signal("pending");
  const check = signal("pending");
  const download = signal("pending");
  const restart = signal("pending");
  const onQuit = signal("pending");
  const downloadApp = signal("pending");
  const installApp = signal("pending");
  const prompt = signal("pending");
  const extension = signal("pending");
  const extensionDownload = signal("pending");
  // The compat runtime has no updater feature. With no installable
  // update, both install modes still report that they are unavailable.
  function failure(error: Error & { code?: string }) {
    return `${error.name} ${error.code}`;
  }
  const running = runningPackage();
  const shell = shellInfo();
  checkForUpdate({ channel: "beta" }).then(
    (found) => update.set(found === null ? "null" : found.version),
    () => update.set("rejected"),
  );
  checkForUpdate({ url: "https://updates.example/latest.json" }).then(
    (found) => runtimeUpdate.set(found === null ? "null" : found.version),
    () => runtimeUpdate.set("rejected"),
  );
  checkForPackage().then(
    (found) => check.set(found === null ? "null" : `build ${found.build}`),
    () => check.set("rejected"),
  );
  downloadPackage(() => {}).then(
    () => download.set("resolved"),
    () => download.set("rejected"),
  );
  restartToPackage().then(
    () => restart.set("resolved"),
    (error) => restart.set(failure(error)),
  );
  installOnQuit().then(
    () => onQuit.set("resolved"),
    (error) => onQuit.set(failure(error)),
  );
  downloadUpdate(() => {}).then(
    () => downloadApp.set("resolved"),
    () => downloadApp.set("rejected"),
  );
  installAndRestart().then(
    () => installApp.set("resolved"),
    (error) => installApp.set(failure(error)),
  );
  checkForExtension("com.example.tools", { url: "https://updates.example/tools/latest.json" }).then(
    (found) => extension.set(found === null ? "null" : `build ${found.build}`),
    () => extension.set("rejected"),
  );
  const unchecked = { id: "com.example.tools", version: "1.0.0", build: 2 };
  downloadExtension(unchecked as Parameters<typeof downloadExtension>[0], () => {}).then(
    () => extensionDownload.set("resolved"),
    () => extensionDownload.set("rejected"),
  );
  promptForUpdate({ quiet: true }).then(
    () => prompt.set("resolved"),
    () => prompt.set("rejected"),
  );
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>{`Running package: ${running === null ? "none" : running.build}`}</Text>
      <Text>{`Shell: ${shell.version ?? "none"} build ${shell.build ?? "none"}, packages ${shell.packages}`}</Text>
      <Text>{`NSH version: ${/^\d+\.\d+\.\d+/.test(shell.nshVersion) ? "semver" : shell.nshVersion}`}</Text>
      <Text>{`Update: ${update()}`}</Text>
      <Text>{`Runtime update: ${runtimeUpdate()}`}</Text>
      <Text>{`Check: ${check()}`}</Text>
      <Text>{`Download: ${download()}`}</Text>
      <Text>{`Restart: ${restart()}`}</Text>
      <Text>{`Install on quit: ${onQuit()}`}</Text>
      <Text>{`Prompt: ${prompt()}`}</Text>
      <Text>{`Download update: ${downloadApp()}`}</Text>
      <Text>{`Install and restart: ${installApp()}`}</Text>
      <Text>{`Extensions: ${installedExtensions().length}`}</Text>
      <Text>{`Extension: ${extension()}`}</Text>
      <Text>{`Download extension: ${extensionDownload()}`}</Text>
    </View>
  );
}

export default App;
