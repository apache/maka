// A component that makes its children only while it shows them (`Sheet`,
// `Popover`), its one child an expression that reads what closing it clears.
import { cleanup, ErrorBoundary, mount, signal, Text, View } from "nsh";
import { Popover, Sheet } from "nsh/base";

type User = { name: string };
const fade = {
  closeOnPressOutside: false,
  popupClass: "transition-opacity duration-150",
  popupEndingClass: "opacity-0",
};
const Button = (props: { id: string; onPress: () => void }) => (
  <View testID={props.id} style={{ width: 40, height: 40 }} onPress={props.onPress} />
);

function SheetCase() {
  const user = signal<User | null>({ name: "Ann" });
  const card = (u: User) => (
    <View>
      <Text>{`Sheet ${u.name}`}</Text>
      <Button id="sheet-clear" onPress={() => user.set(null)} />
    </View>
  );
  return <Sheet open={user() !== null}>{card(user()!)}</Sheet>;
}

// Open as long as there is a user; its card is made for that user.
function PopoverCase() {
  const user = signal<User | null>({ name: "Bob" });
  const released = signal("");
  const card = (u: User) => {
    cleanup(() => released.set(released() + u.name));
    return <Text>{`Popover ${u.name}`}</Text>;
  };
  return (
    <>
      <Button id="popover-clear" onPress={() => user.set(null)} />
      <Button id="popover-set" onPress={() => user.set({ name: "Cid" })} />
      <Text>{`Released ${released()}.`}</Text>
      <Popover {...fade} open={user() !== null} trigger={<View style={{ width: 40, height: 40 }} />}>
        {card(user()!)}
      </Popover>
    </>
  );
}

// Closed by its own trigger: the app clears the user as it hears of it.
function OwnCase() {
  const user = signal<User | null>(null);
  return (
    <Popover
      {...fade}
      trigger={<View testID="own" style={{ width: 40, height: 40 }} />}
      onOpenChange={({ open }) => user.set(open ? { name: "Dee" } : null)}
    >
      {[user()!.name].map(name => <Text>{`Own ${name}`}</Text>)}
    </Popover>
  );
}

// The app listens to `onClose` alone, which comes before the child goes.
function GoneCase() {
  const user = signal<User | null>({ name: "Eve" });
  return (
    <Popover
      {...fade}
      defaultOpen={true}
      trigger={<View testID="gone" style={{ width: 40, height: 40 }} />}
      onClose={() => user.set(null)}
    >
      {[user()!.name].map(name => <Text>{`Gone ${name}`}</Text>)}
    </Popover>
  );
}

// Its handler is there for the first `openChange` only.
function DeafCase() {
  const count = signal(1);
  const listens = signal(true);
  const heard = () => { count.set(count() + 1); listens.set(false); };
  return (
    <>
      <Button id="deaf-bump" onPress={() => count.set(count() + 1)} />
      <Popover
        {...fade}
        defaultOpen={true}
        trigger={<View testID="deaf" style={{ width: 40, height: 40 }} />}
        onOpenChange={listens() ? heard : undefined}
      >
        {[count()].map(n => <Text>{`Deaf ${n}`}</Text>)}
      </Popover>
    </>
  );
}

// What its child made is released as it throws, which catches an error too.
function ThrowCase() {
  const count = signal(1);
  const child = (n: number) => {
    cleanup(() => { try { throw new Error("cleanup"); } catch {} });
    if (n > 1) throw new Error("original");
    return <Text>{`Throws ${n}`}</Text>;
  };
  return (
    <ErrorBoundary fallback={(error: Error) => <Text>{`Failed ${error.message}`}</Text>}>
      <Button id="throw" onPress={() => count.set(2)} />
      <Popover {...fade} open={true} trigger={<View style={{ width: 40, height: 40 }} />}>
        {child(count())}
      </Popover>
    </ErrorBoundary>
  );
}

let made = 0;
function Made() {
  made++;
  return <Text>{`Made ${made}`}</Text>;
}

// Nothing its child reads changes: closed and opened again on its way out,
// it keeps the child it has.
function KeptCase() {
  const open = signal(true);
  return (
    <>
      <Button id="kept" onPress={() => open.set(!open())} />
      <Popover {...fade} open={open()} trigger={<View style={{ width: 40, height: 40 }} />}>
        <Made />
      </Popover>
    </>
  );
}

const shown = signal("popovers");
mount(() => (
  <ErrorBoundary fallback={(error: Error) => <Text>{`Caught ${error.message}`}</Text>}>
    <View style={{ flex: 1 }}>
      <Button id="show-sheet" onPress={() => shown.set("sheet")} />
      {shown() === "sheet" ? <SheetCase /> : (
        <View><PopoverCase /><OwnCase /><KeptCase /><GoneCase /><DeafCase /><ThrowCase /></View>
      )}
    </View>
  </ErrorBoundary>
));
