// The web check of shaders an app's own UI set shows from Rust, where no TSX spells them
// (`crates/nsh-platform-web/web/set-shader-browser.test.mjs`): the entry imports `Shell`, which shows none and makes
// `Named` by name; `Later.tsx`, loaded by a press, imports `Later`. `nsh package` splits off both parts and the
// shaders they need, and the page loads the shaders before either part.
import { mount, signal, Text, View } from "nsh";
import { Shell } from "fixture/set-shader";

let Later: () => JSX.Element;
const loaded = signal(false);
const load = () =>
  import("./Later").then((m) => {
    Later = m.LaterPage;
    loaded.set(true);
  });

function LaterShown() {
  return <Later />;
}

mount(() => (
  <View>
    <Shell />
    <Text testID="open-later" onPress={load}>
      later
    </Text>
    <If when={loaded()}>
      <LaterShown />
    </If>
  </View>
));
