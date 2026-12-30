import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { Amount, Boxed, Field, Group } from "test/fields";

// Text fields written in Rust (`controlled_input.rs`): the app gives each
// its text as a prop and hears the edits as an event. `Boxed` holds a
// `Field` of its own and hands the text on.

const digits = (text: string) => text.replace(/\D/g, "");

/** Take digits. */
function Digits() {
  const plain = signal("");
  const boxed = signal("");
  const grouped = signal("");
  return (
    <View>
      <Field label="Plain digits" value={plain()} onChange={({ value }) => plain.set(digits(value))} />
      <Boxed label="Boxed digits" value={boxed()} onChange={({ value }) => boxed.set(digits(value))} />
      <Group>
        <Field label="Grouped digits" value={grouped()} onChange={({ value }) => grouped.set(digits(value))} />
      </Group>
    </View>
  );
}

/** Take no edit: one writes what the placeholder reads, as it was and
 * another. */
function Notes() {
  const note = signal("");
  const hint = signal("Note");
  const edits = signal(0);
  const edited = () => {
    hint.set("Note");
    edits.set(edits() + 1);
  };
  return (
    <View>
      <Field label="Plain note" value={note()} placeholder={`${hint()} ${edits()}`} onChange={edited} />
      <Boxed label="Boxed note" value={note()} placeholder={`${hint()} ${edits()}`} onChange={edited} />
      <Text>{`note edits: ${edits()}`}</Text>
    </View>
  );
}

/** Take no edit; "Check" writes the texts as they were, a moment later. */
function Late() {
  const plain = signal("");
  const boxed = signal("");
  const check = () => {
    plain.set("");
    boxed.set("");
  };
  return (
    <View>
      <Field label="Plain late" value={plain()} onChange={() => {}} />
      <Boxed label="Boxed late" value={boxed()} onChange={() => {}} />
      <Button onPress={() => setTimeout(check, 20)}>Check</Button>
    </View>
  );
}

/** Takes the digits of an edit as a number. */
function Seats() {
  const seats = signal(0);
  return <Amount label="Seats" value={seats()} onChange={({ value }) => seats.set(Number(digits(value)))} />;
}

mount(() => (
  <View>
    <Digits />
    <Notes />
    <Late />
    <Seats />
  </View>
));
