import { mount, signal, Text, View } from "nsh";
import { Carousel } from "nsh/base";

mount(() => {
  const events = signal<string[]>([]);
  const record = (event: string) => events.set([...events(), event]);
  const carousel = (name: string) => (
    <Carousel onFocus={() => record(`focus ${name}`)} onBlur={() => record(`blur ${name}`)}>
      <Text>{name}</Text>
    </Carousel>
  );
  return (
    <View style={{ flex: 1, padding: 20, gap: 8 }}>
      {carousel("first")}
      {carousel("second")}
      <Text>{events().join(", ")}</Text>
    </View>
  );
});
