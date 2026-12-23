import { mount, Scroll, Text, View } from "nsh";
import { Table, TableCell, TableRow } from "nsh/base";

function column(id: string, classes: string) {
  return (
    <Scroll horizontal testID={id} style={{ width: 240, height: 60 }}>
      <Table style={{ width: 240 }}>
        <TableRow>
          <TableCell style={{ width: 240 }}>
            <Text testID={`${id}-text`} class={classes} style={{ fontSize: 10 / 0.55, lineHeight: 20 }}>
              long_identifier_in_a_narrow_column
            </Text>
          </TableCell>
        </TableRow>
      </Table>
    </Scroll>
  );
}

mount(() => (
  <View>
    {column("wrapped", "whitespace-normal")}
    {column("nowrap", "whitespace-nowrap")}
    <Scroll testID="fixed-height" style={{ width: 240, height: 20 }}>
      <View class="flex-col">
        <Text
          testID="fixed-height-text"
          style={{ height: 20, fontSize: 10 / 0.55, lineHeight: 20 }}
        >
          long_identifier_in_a_narrow_column
        </Text>
      </View>
    </Scroll>
  </View>
));
