// `ErrorBoundary`, `Loading`, a context's `Provider` and what is made of
// one (`NavPage`), each with one child: an expression that reads a signal,
// or a component or an `<Each>`, which are made once.
import { context, ErrorBoundary, Loading, mount, resource, signal, Text, View } from "nsh";
import { createNavStack, NavPage, NavStack } from "nsh/base";

const count = signal(0);
const Name = context("none");
const stack = createNavStack(["home"]);
const size = { width: 40, height: 40 };

function Named(props: { value: string }) {
  return <Text>{`${props.value} in ${Name()}`}</Text>;
}

const made: Record<string, number> = {};
function Made(props: { name: string }) {
  made[props.name] = (made[props.name] ?? 0) + 1;
  // Read by the body, as a child that is not made again must not follow it.
  const first = count();
  return <Text>{`${props.name} made ${made[props.name]} at ${first}, count ${count()}`}</Text>;
}

const rows = signal(["a"]);

// Fails when it is read again with an odd count above 2.
function risky(value: number) {
  if (value === 3) throw new Error(`risky ${value}`);
  return <Text>{`Risky ${value}`}</Text>;
}

const loads: ((value: string) => void)[] = [];
const id = signal(0);
function Slow(props: { id: number }) {
  const data = resource(() => new Promise<string>(resolve => loads.push(resolve)));
  return <Text>{`Slow ${props.id} ${data() ?? "pending"}`}</Text>;
}

mount(() => (
  <View style={{ flex: 1 }}>
    <View testID="bump" style={size} onPress={() => count.set(count() + 1)} />
    <View testID="add" style={size} onPress={() => rows.set([...rows(), "b"])} />
    <View testID="next" style={size} onPress={() => id.set(id() + 1)} />
    <View testID="load" style={size} onPress={() => loads.splice(0).forEach(done => done("loaded"))} />

    <ErrorBoundary fallback={<Text>Failed</Text>}>{[count()].map(n => <Text>{`Boundary ${n}`}</Text>)}</ErrorBoundary>
    <Loading fallback={<Text>Waiting</Text>}>{[count()].map(n => <Text>{`Loading ${n}`}</Text>)}</Loading>
    <Name.Provider value="x">{[count()].map(n => <Named value={`Provider ${n}`} />)}</Name.Provider>

    <ErrorBoundary fallback={<Text>Failed</Text>}><Made name="Boundary" /></ErrorBoundary>
    <Loading fallback={<Text>Waiting</Text>}><Made name="Loading" /></Loading>
    <Name.Provider value="x"><Made name="Provider" /></Name.Provider>
    <ErrorBoundary fallback={<Text>Failed</Text>}><Each of={rows()}>{row => <Made name={`Boundary row ${row()}`} />}</Each></ErrorBoundary>
    <Loading fallback={<Text>Waiting</Text>}><Each of={rows()}>{row => <Made name={`Loading row ${row()}`} />}</Each></Loading>
    <Name.Provider value="x"><Each of={rows()}>{row => <Made name={`Provider row ${row()}`} />}</Each></Name.Provider>

    <ErrorBoundary fallback={<Text>Outer failed</Text>}>
      <ErrorBoundary
        fallback={(error, reset) => <Text testID="reset" onPress={() => { count.set(4); reset(); }}>{`Caught ${(error as Error).message}`}</Text>}
      >
        {risky(count())}
      </ErrorBoundary>
    </ErrorBoundary>

    <Loading fallback={<Text>Slow fallback</Text>}>{[id()].map(n => <Slow id={n} />)}</Loading>

    <NavStack state={stack} style={{ height: 100 }}>
      {() => <NavPage>{[count()].map(n => <Text>{`Page ${n}`}</Text>)}</NavPage>}
    </NavStack>
  </View>
));
