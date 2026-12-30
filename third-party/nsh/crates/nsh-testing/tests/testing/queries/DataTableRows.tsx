// A table whose rows change as new arrays: some rows new objects, some the
// same objects again, in a new order or with a row dropped.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { DataTable } from "nsh/base";

const first = { name: "Apple", price: 1 };
const second = { name: "Pear", price: 2 };
const rows = signal<(typeof first | [string, number])[]>([first, second]);

mount(() => <Window id="main">{() => (
  <View style={{ flex: 1 }}>
    <View onPress={() => rows.set([first, { ...second, price: 3 }])}><Text>Reprice</Text></View>
    <View onPress={() => rows.set([rows()[1], rows()[0]])}><Text>Swap</Text></View>
    <View onPress={() => rows.set([["Fig", 7]])}><Text>Arrays</Text></View>
    <View onPress={() => rows.set([...rows(), first])}><Text>Append</Text></View>
    <DataTable
      columns={[{ key: "name", title: "Name", width: 100 }, { key: "price", title: "Price", width: 80 }]}
      data={rows()}
      style={{ flexGrow: 1 }}
    />
  </View>
)}</Window>);
