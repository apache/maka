// A Markdown image whose `image` part has a border (#6542): its box is 0
// wide until the image's size is known, so the border lays the image out at
// 2 × 2 points first, and the image was decoded at that size and never
// again once it showed 200 points wide. `App.test.tsx` runs it:
// `nsh test crates/nsh-platform-ios/tests/markdown_image_border --target ios`.
import { mount, View } from "nsh";
import { TextView } from "nsh/base";

// 200 × 40 pixels: the left half black, the right half red.
const HALVES = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAMgAAAAoCAIAAAA0fiJLAAAAhElEQVR42u3SMQ0AAAzDsPInvVHoXTkKBCeqO9cLLLDAAgsssAQWWGCBBRZYAgsssMACCyyBBRZYYIEFlsACCyywwAJLYIEFFlhggSWwwAILLLDAElhggQUWWGAJLLDAAgsssAQWWGCBBRZYAgsssMACCyyBBRZYYIEFlsACCyywwBr+AX3GkUIPqSDrAAAAAElFTkSuQmCC";

function App() {
  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff", paddingTop: 80 }}>
      <TextView markdown={`![halves](${HALVES})`} classes={{ image: "border border-black" }} />
    </View>
  );
}

mount(App);
