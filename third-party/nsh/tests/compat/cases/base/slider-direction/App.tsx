import { mount, signal, Text, View } from "nsh";
import { Slider } from "nsh/base";

mount(() => {
  const rtl = signal(false);
  const value = signal(50);
  const endpoints = signal<[number, number]>([25, 75]);
  const parts = {
    class: "w-[200px]",
    trackClass: "h-[20px] justify-center",
    indicatorClass: "h-[4px]",
    thumbClass: "w-[10px] h-[10px]",
  };
  const marker = (id: string) => <View testID={id} style={{ width: 4, height: 4 }} />;
  return (
    <View style={{ flex: 1, padding: 20, gap: 8 }}>
      <View onPress={() => rtl.set(!rtl())} focusable={false} style={{ height: 24 }}><Text>Flip</Text></View>
      <Text>{`Value ${value()}`}</Text>
      <View style={{ direction: rtl() ? "rtl" : "ltr", width: 200, gap: 12 }}>
        <Slider {...parts} testID="single" accessibilityLabel="Volume" value={value()} step={5}
          onChange={({ value: next }) => value.set(next as number)}
          renderThumb={() => marker("single-thumb")} />
        <Slider {...parts} accessibilityLabel="Maximum" startAccessibilityLabel="Minimum" value={endpoints()} step={5}
          onChange={({ value: next }) => endpoints.set(next as [number, number])}
          renderThumb={({ start }) => marker(start ? "start-thumb" : "end-thumb")} />
      </View>
    </View>
  );
});
