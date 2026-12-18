import { mount, signal, Text, View } from "nsh";
import { Button, Dialog, Input, Popover, Sheet } from "nsh/base";

// Fields that Escape leaves: one outside any dialog, one in a dialog, one
// in a sheet, and one in a popover inside a dialog.
const log = signal<string[]>([]);
const note = (what: string) => log.set([...log(), what]);
const dialog = signal(false);
const sheet = signal(false);
const popover = signal(false);

function Field(props: { id: string }) {
  return (
    <Input
      testID={props.id}
      onKeyPress={(e) => {
        if (e.key === "Escape") note(`${props.id} Escape`);
      }}
      onBlur={() => note(`${props.id} blur`)}
    />
  );
}

mount(() => (
  <View>
    <Field id="outside" />
    <Button testID="open-dialog" onPress={() => dialog.set(true)}>
      <Text>Open dialog</Text>
    </Button>
    <Button testID="open-sheet" onPress={() => sheet.set(true)}>
      <Text>Open sheet</Text>
    </Button>
    <Text>{`log: ${log().join(", ")}`}</Text>
    <Dialog
      open={dialog()}
      onCancel={() => {
        note("dialog cancel");
        dialog.set(false);
      }}
    >
      <Text>In dialog</Text>
      <Field id="dialog-field" />
      <Button testID="open-popover" onPress={() => popover.set(true)}>
        <Text>Open popover</Text>
      </Button>
      <Popover
        open={popover()}
        onOpenChange={(e) => {
          if (!e.open) note("popover closed");
          popover.set(e.open);
        }}
        trigger={
          <View style={{ width: 100, height: 30 }}>
            <Text>More</Text>
          </View>
        }
      >
        <Text>In popover</Text>
        <Field id="popover-field" />
      </Popover>
    </Dialog>
    <Sheet
      open={sheet()}
      onOpenChange={(e) => {
        if (!e.open) note("sheet closed");
        sheet.set(e.open);
      }}
    >
      <Text>In sheet</Text>
      <Field id="sheet-field" />
    </Sheet>
  </View>
));
