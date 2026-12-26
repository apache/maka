import { mount, signal, Text, Video, View } from "nsh";
// Red all over.
import clip from "./fixtures/one-second.mp4";

const playing = signal<string[]>([]);

/** A video in a card: one that draws outside its bounds (a shadow, an outline) hands its opacity to each thing drawn
 * in it, any other fades as one picture. */
function Card(props: { id: string; opacity: number; look?: object }) {
  return (
    <View style={{ opacity: props.opacity, padding: 10, backgroundColor: "#ffcc00", ...props.look }}>
      <Video
        testID={props.id}
        src={clip}
        muted
        repeat
        progressUpdateInterval={50}
        onProgress={({ currentTime }) => {
          if (currentTime > 0 && !playing().includes(props.id)) playing.set([...playing(), props.id]);
        }}
        style={{ width: 80, height: 80, objectFit: "fill" }}
      />
    </View>
  );
}

const shadow = { boxShadow: "0px 4px 12px rgba(0,0,0,0.4)" };

mount(() => (
  <View testID="root" style={{ flex: 1, paddingTop: 64, paddingHorizontal: 20, gap: 24, backgroundColor: "#ffffff" }}>
    <Text>{`playing ${playing().length}`}</Text>
    <Card id="full" opacity={1} look={shadow} />
    <Card id="shadow" opacity={0.5} look={shadow} />
    <Card id="outline" opacity={0.5} look={{ outlineWidth: 3, outlineColor: "#0000ff", outlineStyle: "solid" }} />
    <Card id="plain" opacity={0.5} />
  </View>
));
