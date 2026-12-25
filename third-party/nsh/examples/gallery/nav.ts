import { type JSX, signal } from "nsh";
import { createNavStack } from "nsh/base";
import type { IconName } from "./icons";

/** A demo of the index. */
export interface DemoEntry {
  name: string;
  detail: string;
  icon: IconName;
  /** The demo shows pages of its own, with their headers and the way back:
   * on a phone it takes the whole page, without the gallery's header. */
  fill?: boolean;
  /** The demo fills the pane with panes of its own on 16 pt gutters, not a
   * `DemoPage` on 32: the toolbar's breadcrumb starts on the same line. */
  panes?: boolean;
  screen: () => JSX.Element;
}

/** A screen a demo pushes: a component rendering its own `<NavPage>`. */
export type Route = { name: "home" } | { name: "demo"; demo: DemoEntry } | { name: "page"; page: () => JSX.Element };

export const nav = createNavStack<Route>([{ name: "home" }]);

/** The desktop layout's selected demo. App.tsx sets the first demo when it
 * loads, before anything reads it. */
export const selected = signal<DemoEntry>(undefined as unknown as DemoEntry);

/** The demo shown (the desktop layout's selection, the phone's pushed demo):
 * its page reads the name and what it shows for its header. */
export const shownDemo = (desktop: boolean) => (desktop ? selected() : (nav.routes().find((r) => r.name === "demo")?.demo ?? null));
