// A case of the API's test suite (docs/dev/compatibility.md): `linkedSignal`,
// `computed(async fn)` and `<Loading>`. A linked signal follows the options it
// is derived from until it is set, and follows them again once they change.
// An async computed loads again when the signal it reads changes; its loads
// end when the script taps Resolve. `<Loading>` shows its fallback until the
// first load ends and keeps its content on a refetch. Its script checks each.
import { Loading, Text, View, computed, linkedSignal, signal, untracked } from "nsh";
import type { ResourceInfo } from "nsh";

const id = signal(1);
const loads = signal(0);
let resolve: (() => void) | undefined;

// Made under `<Loading>`: its first load holds the boundary.
function User() {
  const user = computed(async () => {
    const n = id();
    // Only `id` is a source: the count is written untracked.
    untracked(() => loads.set(loads() + 1));
    return new Promise<string>((done) => {
      resolve = () => done(`user ${n}`);
    });
  });
  return (
    <Text>
      User: {user.state()} {user() ?? "none"}
    </Text>
  );
}

// An async computed with its load's info, its type given or not, and with an
// initial value.
function Infos() {
  const plain = computed(async (info) => `refetching ${info.refetching}`);
  const typed = computed<string>(async () => "typed");
  const informed = computed<string>(async (info: ResourceInfo) => `aborted ${info.signal.aborted}`);
  const initial = computed<string>(async () => "loaded", { initialValue: "initial" });
  return (
    <Text>
      Infos: {plain()}, {typed()}, {informed()}, {initial()}
    </Text>
  );
}

function App() {
  const options = signal(["a", "b"]);
  const selected = linkedSignal(() => options()[0]);
  return (
    <View style={{ flex: 1, paddingTop: 64 }}>
      <Text>Selected: {selected()}</Text>
      <Text>Loads: {loads()}</Text>
      <Infos />
      <Loading fallback={<Text>Waiting</Text>}>
        <User />
      </Loading>
      <View testID="pick" onPress={() => selected.set("b")}>
        <Text>Pick</Text>
      </View>
      <View testID="options" onPress={() => options.set(["c", "d"])}>
        <Text>Options</Text>
      </View>
      <View testID="resolve" onPress={() => resolve?.()}>
        <Text>Resolve</Text>
      </View>
      <View testID="next" onPress={() => id.set(id() + 1)}>
        <Text>Next</Text>
      </View>
    </View>
  );
}

export default App;
