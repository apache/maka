import { Image, LayoutAnimation, mount, signal, Text, View } from "nsh";

// 200 × 40 pixels: the left half black, the right half red.
const HALVES =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAMgAAAAoCAIAAAA0fiJLAAAAhElEQVR42u3SMQ0AAAzDsPInvVHoXTkKBCeqO9cLLLDAAgsssAQWWGCBBRZYAgsssMACCyyBBRZYYIEFlsACCyywwAJLYIEFFlhggSWwwAILLLDAElhggQUWWGAJLLDAAgsssAQWWGCBBRZYAgsssMACCyyBBRZYYIEFlsACCyywwBr+AX3GkUIPqSDrAAAAAElFTkSuQmCC";
const DRAWING =
  "data:image/svg+xml;utf8," +
  encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" width="200" height="40"><rect width="100" height="40"/><rect x="100" width="100" height="40" fill="#f00"/></svg>',
  );

function App() {
  const larger = signal(false);
  const loads = signal(0);
  const loaded = () => loads.set(loads() + 1);
  const size = () => (larger() ? { width: 200, height: 40 } : { width: 10, height: 2 });
  return (
    <View testID="root-size" style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 80, gap: 16, alignItems: "center" }}>
      <Image testID="contain" src={HALVES} onLoad={loaded} fadeDuration={0} style={{ ...size(), objectFit: "contain" }} />
      <Image testID="cover" src={HALVES} onLoad={loaded} fadeDuration={0} style={{ ...size(), objectFit: "cover" }} />
      <Image testID="drawing" src={DRAWING} onLoad={loaded} fadeDuration={0} style={size()} />
      <View testID="larger" onPress={() => larger.set(!larger())}>
        <Text>{`Loads: ${loads()}`}</Text>
      </View>
      <View
        testID="animated"
        onPress={() => {
          LayoutAnimation.configureNext(LayoutAnimation.create(200, "linear"));
          larger.set(!larger());
        }}
      >
        <Text>Animated</Text>
      </View>
    </View>
  );
}

mount(App);
