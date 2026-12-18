// A case of the API's test suite (docs/dev/compatibility.md): the parts of
// `EmojiPicker` of `nsh/base` in the app's look, each with its class and
// inline style: the search bar, its field and the app's slot after the
// field (`searchSuffix`), the list, the rows of cells, the cells and the
// groups' headers; and the field's own query from `defaultQuery`. Its
// script checks each.
import { Text, View } from "nsh";
import { EmojiPicker } from "nsh/base";

function App() {
  return (
    <View style={{ flex: 1, paddingTop: 20, gap: 4 }}>
      <EmojiPicker
        groups={["smileysEmotion"]}
        groupLabels={{ smileysEmotion: "Smileys" }}
        columns={6}
        searchAccessibilityLabel="SearchParts"
        accessibilityLabel="Parts"
        style={{ height: 240 }}
        searchBarClass="flex-row h-[50px]"
        searchBarStyle={{ backgroundColor: "#110000" }}
        searchClass="w-[200px]"
        searchStyle={{ backgroundColor: "#220000" }}
        searchSuffix={<Text>PartSuffix</Text>}
        listStyle={{ backgroundColor: "#330000" }}
        rowClass="h-[36px]"
        rowStyle={{ backgroundColor: "#440000" }}
        itemStyle={{ backgroundColor: "#550000" }}
        groupClass="h-[22px]"
        groupStyle={{ backgroundColor: "#660000" }}
      />
      <EmojiPicker
        defaultQuery="xiaoku"
        annotations={[{ emoji: "😂", label: "LaughCry", keywords: ["xiaoku"] }]}
        searchAccessibilityLabel="SearchOwn"
        style={{ height: 80 }}
      />
    </View>
  );
}

export default App;
