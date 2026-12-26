import { Image, mount, signal, Text, View } from "nsh";
// A picture 300 wide and 400 high, stored on its side with EXIF orientation 6, as a phone held up stores it.
import photo from "./fixtures/photo-orientation-6.jpg";

const measured = signal("");
const loaded = signal("");
Image.getSize(photo).then((size) => measured.set(`${size.width}x${size.height}`));

mount(() => (
  <View style={{ flex: 1, paddingTop: 64 }}>
    <Text>{`getSize ${measured()}, onLoad ${loaded()}`}</Text>
    <Image
      src={photo}
      onLoad={({ size }) => loaded.set(`${size.width}x${size.height}`)}
      style={{ width: 150, height: 200 }}
    />
  </View>
));
