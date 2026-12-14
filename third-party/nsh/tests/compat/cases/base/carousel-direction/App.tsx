import { mount, signal, Text, View, type ViewRef } from "nsh";
import { Carousel, CarouselContent, CarouselItem, CarouselNext, CarouselPrevious } from "nsh/base";

mount(() => {
  const rtl = signal(false);
  const index = signal(0);
  const controlled = signal(true);
  let carousel: ViewRef | undefined;
  return (
    <View style={{ flex: 1, padding: 20, gap: 8 }}>
      <View testID="flip" onPress={() => rtl.set(!rtl())} style={{ height: 24 }}><Text>Flip</Text></View>
      <View testID="uncontrolled" onPress={() => controlled.set(false)} style={{ height: 24 }}><Text>Uncontrolled</Text></View>
      <View testID="focus" onPress={() => carousel?.focus()} style={{ height: 24 }}><Text>Focus</Text></View>
      <Text>{`Index ${index()}`}</Text>
      <View style={{ direction: rtl() ? "rtl" : "ltr" }}>
        <Carousel ref={(view) => carousel = view} index={controlled() ? index() : undefined}
          onChange={({ index: next }) => index.set(next)}>
          <CarouselContent testID="track" style={{ width: 160, height: 48 }}>
            {[0, 1, 2, 3].map((slide) => (
              <CarouselItem testID={`slide-${slide}`} style={{ width: 160, height: 48 }}>
                <Text>{`Slide ${slide}`}</Text>
              </CarouselItem>
            ))}
          </CarouselContent>
          <CarouselPrevious testID="previous" accessibilityLabel="Previous" style={{ height: 24 }} />
          <CarouselNext testID="next" accessibilityLabel="Next" style={{ height: 24 }} />
        </Carousel>
      </View>
    </View>
  );
});
