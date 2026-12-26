// A component that makes its children only while it shows them (`Menu`,
// `Popover`, `Sheet`), its one child an expression that reads a signal.
import { mount, signal, Text, View } from "nsh";
import { Menu, MenuItem, Popover, Sheet } from "nsh/base";

const count = signal(0);
const bump = () => count.set(count() + 1);

function MenuCase() {
  const items = () => [{ label: `Item ${count()}`, select: bump }];
  return (
    <Menu
      popupClass="transition-opacity duration-150"
      popupEndingClass="opacity-0"
      trigger={<View testID="menu" style={{ width: 40, height: 40 }} />}
    >
      {items().map(item => <MenuItem onSelect={item.select}><Text>{item.label}</Text></MenuItem>)}
    </Menu>
  );
}

// `If` as a value, which the compiler does not see as the tag.
const Condition = If;

let made = 0;
function Made() {
  made++;
  return <Text>{`Made ${made}, count ${count()}`}</Text>;
}

mount(() => (
  <View style={{ flex: 1 }}>
    <MenuCase />
    <View testID="bump" style={{ width: 40, height: 40 }} onPress={bump} />
    <Popover open={true} closeOnPressOutside={false} trigger={<View style={{ width: 40, height: 40 }} />}>
      {count() % 2 === 0 ? <Text>Popover even</Text> : <Text>Popover odd</Text>}
    </Popover>
    <Popover open={true} closeOnPressOutside={false} trigger={<View style={{ width: 40, height: 40 }} />}>
      <Made />
    </Popover>
    <Condition when={count() >= 0}>{[count()].map(n => <Text>{`Condition ${n}`}</Text>)}</Condition>
    <Condition when={count() < 0} else={[count()].map(n => <Text>{`Else ${n}`}</Text>)}><Text>Never</Text></Condition>
    <Sheet open={count() >= 2}>{[count()].map(n => <Text>{`Sheet ${n}`}</Text>)}</Sheet>
  </View>
));
