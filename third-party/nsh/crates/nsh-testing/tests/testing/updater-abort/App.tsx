import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { downloadUpdate } from "nsh/updater";

/** What `downloadUpdate` with `options` came to. */
function downloaded(options: Parameters<typeof downloadUpdate>[1]) {
  const shown = signal("waiting");
  downloadUpdate(null, options).then(
    () => shown.set("resolved"),
    (e: Error & { code?: string }) => shown.set(`${e.name} ${e.code}`),
  );
  return shown;
}

function App() {
  // An aborted signal rejects before anything else.
  const aborted = downloaded({ signal: AbortSignal.abort() });
  // A live one is listened to; no update was found, so the call rejects as without it.
  const live = downloaded({ signal: new AbortController().signal });
  return (
    <View>
      <Text>{`aborted: ${aborted()}`}</Text>
      <Text>{`live: ${live()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
