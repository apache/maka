import { mount, signal, Text, View } from "nsh";
import { BackHandler } from "nsh/mobile";

// A tab strip: a middle click closes a tab, the mouse's side buttons move
// through what was shown, and a plain press selects.
function App() {
  const heard = signal("none");
  const outer = signal("none");
  const aux = signal("none");
  const outerAux = signal("none");
  const order = signal("");
  const rightAux = signal("none");
  const rightMenu = signal(0);
  const showRemovable = signal(true);
  const pressed = signal(0);
  const backs = signal(0);
  let offBack: (() => void) | null = BackHandler.on("press", () => {
    backs.update((n) => n + 1);
    return true;
  });
  return (
    <View
      style={{ flex: 1 }}
      onMouseUp={(e) => {
        outer.set(e.button ?? "none");
        order.update((s) => `${s} outer-up`.trim());
      }}
      onAuxClick={(e) => {
        outerAux.set(`${e.button}:${"nativeButton" in e}`);
        order.update((s) => `${s} outer-aux`.trim());
      }}
    >
      <View
        testID="tab"
        onPress={() => pressed.update((n) => n + 1)}
        onMouseUp={(e) => {
          heard.set(`${e.button} ${e.position.x} ${e.position.y}`);
          order.set("tab-up");
        }}
        onAuxClick={(e) => {
          aux.set(`${e.button} ${e.position.x} ${e.position.y}`);
          order.update((s) => `${s} tab-aux`.trim());
        }}
        style={{ width: 120, height: 40 }}
      >
        <Text>Tab</Text>
      </View>
      <View
        testID="toggle-back"
        onPress={() => {
          offBack?.();
          offBack = null;
        }}
        style={{ width: 60, height: 20 }}
      />
      <View
        testID="plain-right"
        onAuxClick={(e) => rightAux.set(e.modifiers.shift ? `shift:${e.button}` : e.button)}
        style={{ width: 60, height: 20 }}
      />
      <View
        testID="menu-right"
        onContextMenu={() => rightMenu.update((n) => n + 1)}
        onAuxClick={(e) => rightAux.set(`consumed:${e.button}`)}
        style={{ width: 60, height: 20 }}
      />
      {showRemovable() ? (
        <View
          testID="remove-on-up"
          onMouseUp={() => {
            order.set("rm-up");
            showRemovable.set(false);
          }}
          onAuxClick={() => order.update((s) => `${s} rm-aux`.trim())}
          style={{ width: 60, height: 20 }}
        />
      ) : null}
      <Text>{`Heard: ${heard()}`}</Text>
      <Text>{`Outer: ${outer()}`}</Text>
      <Text>{`Aux: ${aux()}`}</Text>
      <Text>{`OuterAux: ${outerAux()}`}</Text>
      <Text>{`Order: ${order()}`}</Text>
      <Text>{`RightAux: ${rightAux()}`}</Text>
      <Text>{`RightMenu: ${rightMenu()}`}</Text>
      <Text>{`Pressed: ${pressed()}`}</Text>
      <Text>{`Backs: ${backs()}`}</Text>
    </View>
  );
}

mount(App);
