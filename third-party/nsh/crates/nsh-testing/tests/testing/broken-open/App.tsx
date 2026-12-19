import { mount, Text, View } from "nsh";
import { missing } from "./does-not-exist";

mount(() => (
  <View>
    <Text>{missing}</Text>
  </View>
));
