// Content made once and passed to a function that makes the element around
// it: each new height makes a new `TitleBar` (or `View`, `RadioGroup`)
// around the same content (#7518).
import { mount, signal, Text, View } from "nsh";
import { Button, Popover, Radio, RadioGroup, TitleBar } from "nsh/base";

function Frame(props: { kind: "bar" | "view" }) {
  const height = signal(44);
  const buttons = signal(0);
  const views = signal(0);
  const content = (
    <View style={{ flexDirection: "row" }}>
      <Button testID={`${props.kind}-button`} onPress={() => buttons.set(buttons() + 1)}>
        <Text>Button</Text>
      </Button>
      <View testID={`${props.kind}-plain`} onPress={() => views.set(views() + 1)}>
        <Text>Plain</Text>
      </View>
    </View>
  );
  const frame = (style: { height: number }, child: JSX.Element) =>
    props.kind === "bar" ? <TitleBar style={style}>{child}</TitleBar> : <View style={style}>{child}</View>;
  return (
    <View>
      {frame({ height: height() }, content)}
      <View testID={`${props.kind}-grow`} onPress={() => height.set(height() + 8)}>
        <Text>Grow</Text>
      </View>
      <Text>{`${props.kind}: button ${buttons()}, plain ${views()}`}</Text>
    </View>
  );
}

function Group() {
  const round = signal(0);
  const picked = signal("none");
  const option = (value: string) => (
    <Radio testID={`radio-${value}`} checked={picked() === value} onChange={() => picked.set(value)}>
      <Text>{value}</Text>
    </Radio>
  );
  const options = (
    <View>
      {option("a")}
      {option("b")}
    </View>
  );
  const group = (label: string) => <RadioGroup accessibilityLabel={label}>{options}</RadioGroup>;
  return (
    <View>
      {group(`Round ${round()}`)}
      <View testID="round" onPress={() => round.set(round() + 1)}><Text>Round</Text></View>
      <Text>{`Picked ${picked()}`}</Text>
    </View>
  );
}

/** A popover that holds its own open state, in a bar its content resizes. */
function Details() {
  const height = signal(44);
  const content = (
    <Popover trigger={<View testID="details" style={{ width: 60, height: 28 }}><Text>Details</Text></View>}>
      <View testID="taller" onPress={() => height.set(height() + 8)}>
        <Text>{`Panel at ${height()}`}</Text>
      </View>
    </Popover>
  );
  const bar = (style: { height: number }) => <TitleBar style={style}>{content}</TitleBar>;
  return <View>{bar({ height: height() })}</View>;
}

mount(() => (
  <View>
    <Frame kind="bar" />
    <Frame kind="view" />
    <Group />
    <Details />
  </View>
));
