import { Animated, createAnimatedValue, mount, safeAreaInsets, Scroll, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

/** How far the page moves aside. */
const SHIFT = 280;

/** A push drawer's page, white in both appearances: a stack with a scroll
 * view down to the screen's bottom, moved aside and back by the button. */
function App() {
  const nav = createNavStack(["Home"]);
  const insets = safeAreaInsets();
  const x = createAnimatedValue(0);
  const aside = signal(false);
  const move = () => {
    aside.set(!aside());
    Animated.timing(x, { toValue: aside() ? SHIFT : 0, duration: 200 }).start();
  };
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: insets().top }}>
      <View testID="move" role="button" onPress={move} style={{ height: 44, justifyContent: "center" }}>
        <Text style={{ color: "#000000" }}>{aside() ? "aside" : "in place"}</Text>
      </View>
      <View style={{ flex: 1, translate: [x, 0] }}>
        <NavStack state={nav} style={{ flex: 1 }}>
          {() => (
            <NavPage headerVisible={false}>
              <Scroll testID="page" style={{ flex: 1, backgroundColor: "#ffffff" }}>
                <View style={{ height: 3000 }} />
              </Scroll>
            </NavPage>
          )}
        </NavStack>
      </View>
    </View>
  );
}

mount(App);
