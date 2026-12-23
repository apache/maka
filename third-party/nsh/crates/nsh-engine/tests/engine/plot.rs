//! `nsh/base/plot` marks and axes (`Grid`, `PlotAxis`, `Area`, `Line`, `Bar`,
//! `Cell`, `Pie`) mount from TSX without writing a parent `Plot` signal from a
//! child component body: debug builds warn of each such write.

use nsh_core::platform::Os;
use nsh_engine::Environment;

use crate::{
    components::{shows, start_with, until},
    logs,
};

const APP: &str = r#"import { mount, Text } from "nsh";
import { Area, Bar, Cell, Grid, Line, Pie, Plot, PlotAxis } from "nsh/base/plot";
import { Window } from "nsh/desktop";
console.log("plot app starts");
const series = [
  { x: 0, a: 10, b: 4 },
  { x: 1, a: 25, b: 12 },
  { x: 2, a: 18, b: 8 },
];
const bars = [
  { cat: "A", v: 10 },
  { cat: "B", v: 20 },
];
const cells = [
  { col: "C1", row: "R1", v: 1 },
  { col: "C2", row: "R1", v: 2 },
];
mount(() => (
  <Window id="main">
    <Plot data={series} x="x" y="a" class="h-32 w-64">
      <Grid y={[0, 15, 30]} class="stroke-border" />
      <PlotAxis placement="left" labelPlacement="outside" tickValues={[0, 15, 30]} />
      <Area y1="a" class="fill-primary/20" />
      <Line y="a" class="stroke-primary" />
      <Line y="b" class="stroke-secondary" />
    </Plot>
    <Plot data={bars} x="cat" xScale={{ type: "band" }} y="v" class="h-32 w-64">
      <Bar value="v" />
    </Plot>
    <Plot data={cells} class="h-32 w-64">
      <Cell x="col" y="row" value="v" />
    </Plot>
    <Plot data={bars} class="h-32 w-64">
      <Pie value="v" />
    </Plot>
    <Text>Plots mounted</Text>
  </Window>
));
"#;

#[test]
fn plot_marks_and_axes_mount_without_signal_write_warnings() {
    logs::capture();
    let (_engine, rx) = start_with(
        APP,
        Environment {
            os: Os::MacOs,
            ..Environment::default()
        },
        None,
        None,
    );
    let batches = until(&rx, |b| shows(b, "Plots mounted"));
    assert!(
        batches.iter().any(|b| shows(b, "Plots mounted")),
        "the app mounted"
    );
    let warned = logs::lines_containing_on_thread_of("plot app starts", "a signal was written in");
    assert!(warned.is_empty(), "{warned:?}");
}
