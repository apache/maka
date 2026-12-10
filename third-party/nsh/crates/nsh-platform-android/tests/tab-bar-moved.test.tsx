// Run with --target android: a TabBar shown while its holder is moved aside keeps its tabs once the holder is back.
import { open, test } from "nsh/test";

test("TabBar lays out its tabs from its place, not from where an ancestor's translation draws it", async () => {
  const app = await open("./TabBarMoved.tsx");
  await app.waitFor("hidden=true moved=false selected=0 hits=0");

  // Move the bar's holder a screen width aside, then show the bar: it lays
  // out while it is drawn outside the window.
  await app.press("id:move");
  await app.waitFor("hidden=true moved=true selected=0 hits=0");
  await app.press("id:toggle");
  await app.waitFor("hidden=false moved=true selected=0 hits=0");
  await app.wait(500);

  // Back in place, nothing lays the bar out again: its tabs must already
  // have their width, so a press at the bottom-right selects Stats.
  await app.press("id:move");
  await app.waitFor("hidden=false moved=false selected=0 hits=0");
  await app.wait(500);
  await app.press("id:bottom-right");
  await app.waitFor("hidden=false moved=false selected=1 hits=0");
});
