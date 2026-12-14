import { Canvas, mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";

const BOX = { width: 40, height: 40, alignItems: "center", justifyContent: "center", backgroundColor: "#ddd" } as const;
function Box(props: { wrapped: () => boolean; kind: string }) {
  const content =
    props.kind.endsWith("canvas") ? (
      <Canvas testID={"leaf-" + props.kind} style={{ width: 16, height: 16 }} draw={(cx, { width, height }) => { cx.fillStyle = "#000"; cx.fillRect(0, 0, width, height); }} />
    ) : (
      <View testID={"leaf-" + props.kind} style={{ width: 16, height: 16, backgroundColor: "#000" }} />
    );
  const inner = (
    <If when={props.wrapped()} else={content}>
      <View testID={"wrap-" + props.kind} style={{ flexGrow: 1, alignSelf: "stretch", alignItems: "center", justifyContent: "center" }}>{content}</View>
    </If>
  );
  return props.kind.startsWith("button") ? (
    <Button accessibilityLabel={props.kind} style={BOX}>{inner}</Button>
  ) : (
    <View style={BOX}>{inner}</View>
  );
}

function App() {
  const wrapped = signal(false);
  return (
    <View style={{ padding: 24, gap: 16, backgroundColor: "#fff", flex: 1 }}>
      <View role="button" accessibilityLabel="flip" onPress={() => wrapped.set(!wrapped())} style={{ padding: 8, backgroundColor: "#cce" }}>
        <Text>flip</Text>
      </View>
      <View style={{ flexDirection: "row", gap: 16 }}>
        <Box wrapped={wrapped} kind="button-canvas" />
        <Box wrapped={wrapped} kind="button-view" />
        <Box wrapped={wrapped} kind="view-canvas" />
        <Box wrapped={wrapped} kind="view-view" />
        <Box wrapped={() => true} kind="button-view2" />
      </View>
    </View>
  );
}
mount(App);
