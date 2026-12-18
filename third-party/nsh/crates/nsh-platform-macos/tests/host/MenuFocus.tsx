import { mount, Text, View } from "nsh";
import { Menu, MenuItem } from "nsh/base";

mount(() => (
  <View style={{ flex: 1, padding: 24 }}>
    <Menu trigger={<View role="button" focusable style={{ width: 120, height: 30 }}><Text>Open menu</Text></View>}>
      <MenuItem accessibilityLabel="First" style={{ width: 120, height: 30 }}><Text>First</Text></MenuItem>
      <MenuItem accessibilityLabel="Last" style={{ width: 120, height: 30 }}><Text>Last</Text></MenuItem>
    </Menu>
  </View>
));
