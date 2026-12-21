import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { downloadUpdate, restartToPackage } from "nsh/updater";

function outcome(operation: Promise<void>) {
  const shown = signal("waiting");
  operation.then(
    () => shown.set("resolved"),
    (e: Error & { code?: string }) => shown.set(`${e.name} ${e.code}`),
  );
  return shown;
}

function App() {
  // An aborted signal rejects before anything else.
  const aborted = outcome(downloadUpdate(null, { signal: AbortSignal.abort() }));
  // A live one is listened to; no update was found, so the call rejects as without it.
  const live = outcome(downloadUpdate(null, { signal: new AbortController().signal }));
  const restart = outcome(restartToPackage());
  return (
    <View>
      <Text>{`aborted: ${aborted()}`}</Text>
      <Text>{`live: ${live()}`}</Text>
      <Text>{`restart: ${restart()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
