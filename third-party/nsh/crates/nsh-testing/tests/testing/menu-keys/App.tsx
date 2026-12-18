import { mount, signal, Text, View } from "nsh";
import { Button, Menu, MenuItem, MenuSeparator, Submenu } from "nsh/base";
import { Window } from "nsh/desktop";

function App() {
  const last = signal("none");
  const item = (label: string) => (
    <MenuItem onSelect={() => last.set(label)} class="h-8 flex-row items-center px-2 focus:bg-accent">
      <Text>{label}</Text>
    </MenuItem>
  );
  return (
    <View style={{ flex: 1 }}>
      <Text>{`Last action: ${last()}`}</Text>
      <Menu
        offset={4}
        popupClass="min-w-48 p-1"
        trigger={
          <View class="px-3 py-2" accessibilityLabel="View trigger">
            <Text>More</Text>
          </View>
        }
      >
        {item("Rename")}
        {item("Duplicate")}
        {item("Delete")}
      </Menu>
      <Menu
        offset={4}
        popupClass="min-w-48 p-1"
        trigger={<Button class="size-9" accessibilityLabel="More actions"><Text>…</Text></Button>}
      >
        {item("Rename")}
        {item("Duplicate")}
        <Submenu trigger={<View class="h-8 px-2"><Text>Share</Text></View>} back={<View><Text>Back</Text></View>}>
          {item("Copy link")}
        </Submenu>
        <MenuSeparator class="my-1 h-px" />
        {item("Delete")}
      </Menu>
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
