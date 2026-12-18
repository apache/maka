import { mount, signal, Text, View } from "nsh";

mount(() => {
  const shadow = signal(true);
  return (
    <View style={{ flex: 1, padding: 20 }}>
      <View testID="shadow" style={{
        color: "#123456",
        width: 100,
        height: 40,
        boxShadow: shadow() ? "4px 6px 0px 1px currentColor, inset -2px 3px 5px #00000080" : "none",
      }} onPress={() => shadow.set(false)}>
        <Text>Clear shadow</Text>
      </View>
    </View>
  );
});
