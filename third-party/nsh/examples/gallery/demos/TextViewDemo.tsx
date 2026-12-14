import { cleanup, keymap, Scroll, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Input, TextView, type TextViewImage, type TextViewRange, type TextViewRef } from "nsh/base";
import { Button, Caption, Card, colors, DemoPage, inputLook, Segmented, textViewCaretClass, textViewLinkClasses } from "../ui";
import { ImageViewer } from "./ImageViewer";
import { LucideIcon } from "../icons";

const MARKDOWN = `# Native Shell

**NSH** loads apps written in *TSX* into native apps at run time and renders them with each platform's ~~web views~~ own views. Press <kbd>${keymap.label("mod+k")}</kbd> to search the docs, or read [the guide](https://github.com/longbridge/nsh).

## How it works

1. The bundler compiles TSX to QuickJS bytecode
2. The runtime runs it on a native core
   - the reactive graph and the renderer are Rust
   - layout is Taffy (flex and grid)

- [x] Signed packages, checked before they run
- [x] Hot reload on save
- [ ] A styled component library (that one is yours)

| Platform | Views | Text |
|:---------|:------|-----:|
| iOS      | UIKit | CoreText |
| Android  | Android views | StaticLayout |
| Linux    | GTK 4 | Pango |

\`\`\`tsx
import { mount, Text } from "nsh";

mount(() => <Text class="text-lg font-semibold">Hello, NSH</Text>);
\`\`\`

> Only the app's code is JS: everything else is native.

![Starship between its towers at sunrise](https://pbs.twimg.com/media/HS8AAMSWwAEg-aG?format=jpg&name=medium)

> [!TIP]
> Long-press any paragraph to select and copy it.

> [!WARNING]
> Apps are never rebuilt once delivered, so nothing that reached \`main\` is removed.

A list stays smooth at $60$ frames a second, $16.7\\,\\text{ms}$ each.

$$
t_{\\text{frame}} = \\tfrac{1000}{60}\\,\\text{ms}
$$

The roots of $ax^2 + bx + c = 0$ are $x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$, and

$$
\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}, \\qquad \\sum_{n=1}^{\\infty} \\frac{1}{n^2} = \\frac{\\pi^2}{6}
$$

$$
f(x) = \\begin{cases} x^2 & x \\geq 0 \\\\ -x & \\text{otherwise} \\end{cases} \\qquad A = \\begin{pmatrix} 1 & 2 \\\\ 3 & 4 \\end{pmatrix}
$$

<details>
<summary>Why QuickJS</summary>

It is small, starts fast and runs **bytecode** delivered with the app, so nothing is parsed on the device.

</details>

---

Numbers come from the gallery's benchmarks.[^1]

[^1]: Release builds on a mid-range phone and a 2021 laptop.
`;

const HTML = `<article>
  <header>
    <h1 id="nsh-0-1-0">NSH 0.1.0: native UI from TSX</h1>
    <p><small>Posted by the NSH team &middot; 6 min read &middot; <a href="https://github.com/longbridge/nsh" title="Repository">GitHub</a></small></p>
  </header>

  <section>
    <h2 id="highlights">Highlights</h2>
    <p>
      NSH    0.1.0 is our <b>first</b> release:   apps written in TSX load
      <i>at run time</i> into native apps, render with <u>each platform's own views</u>, and the
      <s>Node.js</s> <mark>pure Rust</mark> toolchain needs nothing else. Hot reload is
      <mark color="yellow">about 120 ms</mark>, and every bundle is checked before it
      <mark style="background-color: #fecaca">runs</mark>.
    </p>
    <p>
      Styles mean what they mean in a browser: <code>w-1/2</code> or <code>bg-sky-500/15</code>, spacing in
      steps of 2<sup>2</sup> pt, and text sets H<sub>2</sub>O as you would expect. Press <kbd>Ctrl</kbd> + <kbd>B</kbd>
      to fold the gallery's sidebar, or run <code>nsh run examples/gallery</code> to try it. Our first rule says it
      best: <q>QuickJS is the slowest link: JS does as little as possible</q>. The <abbr title="Just-in-time">JIT</abbr>-free
      runtime behind it is open source.
    </p>
    <figure>
      <a href="https://pbs.twimg.com/media/HTpJzwHWMAAIOgb?format=jpg&name=medium"><img src="https://pbs.twimg.com/media/HTpJzwHWMAAIOgb?format=jpg&name=small" alt="A booster under the arc of a launch" width="320" height="160"></a>
      <figcaption>The gallery on a phone, a desktop and the web, one app. <em>Tap to open it full size.</em></figcaption>
    </figure>
    <figure>
      <img src="https://pbs.twimg.com/media/HQ6i3NMW0AAA-TS?format=jpg&name=medium" alt="A Falcon Heavy on the pad under the moon" width="320" height="200">
      <figcaption>Where the renderer was written. <em>Press it to zoom in.</em></figcaption>
    </figure>
  </section>

  <section>
    <h2 id="getting-started">Getting started</h2>
    <h3>Step by step</h3>
    <ol start="3">
      <li>Create an app (steps 1 and 2 were installing Rust and building the CLI)</li>
      <li>Run <b>nsh run</b> and choose a target:
        <ul>
          <li><i>Desktop</i>: AppKit, Win32 or GTK 4, the default</li>
          <li><i>Mobile</i>: a simulator or a device
            <ol>
              <li>iOS with UIKit views</li>
              <li>or Android with Android views</li>
            </ol>
          </li>
        </ul>
      </li>
      <li>Edit, save, and watch it reload</li>
    </ol>

    <h3>Checklist</h3>
    <ul>
      <li><input type="checkbox" checked> Write the app in TSX</li>
      <li><input type="checkbox" checked> Test it headless with nsh test</li>
      <li><input type="checkbox"> Sign and publish the package</li>
    </ul>

    <h4>Terms</h4>
    <dl>
      <dt>Host</dt>
      <dd>The native app that embeds NSH and loads modules.</dd>
      <dt>Package</dt>
      <dd>A signed <code>.nshpkg</code>: an app's bundle, checked before it runs.</dd>
    </dl>
  </section>

  <section>
    <h2 id="components">Components</h2>
    <blockquote>
      <p>Nothing NSH ships has a look of its own: the app's classes and styles draw everything.</p>
      <p>&mdash; <cite>NSH's design rules</cite></p>
    </blockquote>
    <p>An app is a module that mounts a component:</p>
    <pre><code class="language-tsx">import { mount, signal, Text, View } from "nsh";

function Counter() {
  const count = signal(0);
  return (
    &lt;View class="p-4" onPress={() =&gt; count.set(count() + 1)}&gt;
      &lt;Text&gt;{\`Pressed \${count()} times\`}&lt;/Text&gt;
    &lt;/View&gt;
  );
}

mount(() => <Window id="main">{Counter}</Window>);</code></pre>
  </section>

  <section>
    <h2 id="performance">Performance</h2>
    <table>
      <thead>
        <tr><th align="left">Operation</th><th align="right">Platform</th><th align="right">Time</th><th style="text-align: center">Items</th></tr>
      </thead>
      <tbody>
        <tr><td>Counter, first frame</td><td align="right">headless</td><td align="right">0.6 ms</td><td align="center">49</td></tr>
        <tr><td>Counter, one tap</td><td align="right">headless</td><td align="right">0.15 ms</td><td align="center">8</td></tr>
        <tr><td>List row while scrolling</td><td align="right">Android</td><td align="right">0.35 ms</td><td align="center">4</td></tr>
      </tbody>
      <tfoot>
        <tr><td colspan="3">Baselines from docs/dev/performance.md</td><td align="center">&#10003;</td></tr>
      </tfoot>
    </table>
  </section>

  <details>
    <summary>Known issues</summary>
    <p>Zooming scroll views run on iOS and Android only for now. The desktops follow in a later release.</p>
  </details>
  <details open>
    <summary>Thanks</summary>
    <p>
      NSH is created by <a href="https://github.com/sunli829"><img src="https://avatars.githubusercontent.com/u/20092316?s=48" alt="sunli829" style="width: 20px; height: 20px"></a> <a href="https://github.com/sunli829">@sunli829</a>
      and <a href="https://github.com/huacnlee"><img src="https://avatars.githubusercontent.com/u/5518?s=48" alt="huacnlee" width="20" height="20"></a> <a href="https://github.com/huacnlee">@huacnlee</a>,
      with&nbsp;&hearts;.
    </p>
  </details>
</article>`;

const EXTENDED = `Thanks @huacnlee and @sunli829 for the review! Fixed in #775 and #799.

\`\`\`chart
Mon 12
Tue 18
Wed 9
Thu 22
Fri 15
\`\`\`

<Callout kind="tip">

Extensions turn the app's own syntax into **custom nodes**.

</Callout>

:::note[Heads up]
Containers wrap Markdown, like *this*.
:::
`;

const extensions = [
  { name: "mention", pattern: "@(\\w+)" },
  { name: "issue", pattern: "#(\\d+)" },
  { name: "chart", language: "chart" },
  { name: "callout", tag: "callout" },
  { name: "note", container: "note" },
];

const REPLY = `Here is how to put **an NSH app** in your iOS app:

1. Build the SDK with \`cargo xtask ios-embed\`
2. Add *NativeShell.xcframework* to the project
3. Show the app in an \`NshAppView\`

| Step | Where |
|------|------:|
| SDK | your Mac |
| View | your app |

\`\`\`sh
nsh package my-app --target ios-simulator --run
\`\`\`

That's it. Ping me if anything looks off.`;

function Markdown() {
  const pressed = signal("nothing yet");
  const viewing = signal<TextViewImage | null>(null);
  return (
    <Card icon="text" title="Markdown" subtitle="CommonMark and GitHub's: tables, tasks, math, HTML">
      <TextView
        markdown={MARKDOWN}
        selectable
        classes={textViewLinkClasses}
        codeBlockActions={[{ id: "copy", label: "Copy code" }]}
        onLinkPress={({ url }) => pressed.set(url)}
        onImagePress={({ image }) => viewing.set(image)}
      />
      <Caption label="Link pressed" note={pressed()} />
      <ImageViewer image={viewing()} onClose={() => viewing.set(null)} />
    </Card>
  );
}

function Html() {
  const viewing = signal<TextViewImage | null>(null);
  return (
    <Card icon="text" title="HTML" subtitle="An article page: sections, figures, lists, tables, code">
      <TextView html={HTML} selectable classes={textViewLinkClasses} onImagePress={({ image }) => viewing.set(image)} />
      <ImageViewer image={viewing()} onClose={() => viewing.set(null)} />
    </Card>
  );
}

/** A tiny bar chart of a ```chart block's lines ("Mon 12"). */
function Chart(props: { source: string }) {
  const bars = () =>
    props.source
      .split("\n")
      .map((line) => line.trim().split(/\s+/))
      .filter((p) => p.length === 2)
      .map(([label, value]) => ({ label, value: Number(value) || 0 }));
  const max = () => Math.max(1, ...bars().map((b) => b.value));
  return (
    <View class="h-28 flex-row items-end gap-2 rounded-xl border border-border bg-inset p-3">
      <Each of={bars()}>
        {(bar) => (
          <View class="flex-1 items-center gap-1">
            <View class="w-full rounded-md bg-brand" style={{ height: (bar().value / max()) * 64 }} />
            <Text class="text-[11px] text-zinc-500">{bar().label}</Text>
          </View>
        )}
      </Each>
    </View>
  );
}

function Extensions() {
  return (
    <View style={{ gap: 16 }}>
      <InlineChips />
      <Mentions />
    </View>
  );
}

function Mentions() {
  return (
    <Card icon="components" title="Extensions" subtitle="Mentions, issue chips with an icon, a chart block, a <Callout> tag, a :::note container">
      <TextView
        markdown={EXTENDED}
        extensions={extensions}
        renderCustom={(node) => {
          switch (node.name) {
            case "mention":
              return (
                <View class="align-middle rounded-full bg-sky-500/15 px-2">
                  <Text class="text-[14px] font-medium text-sky-700 dark:text-sky-300">@{node.attributes?.["1"]}</Text>
                </View>
              );
            case "issue":
              return (
                <View class="flex-row items-center gap-1 rounded-md border border-zinc-500/25 px-1.5" style={{ verticalAlign: "middle", height: 20 }}>
                  <LucideIcon name="code" size={14} tint={colors.text} />
                  <Text class="text-[13px] font-semibold">#{node.attributes?.["1"]}</Text>
                </View>
              );
            case "chart":
              return <Chart source={node.text ?? ""} />;
            case "callout":
              return (
                <View class="flex-row gap-3 rounded-xl bg-emerald-500/10 p-3">
                  <Text class="text-emerald-600 dark:text-emerald-400">✦</Text>
                  <TextView document={{ blocks: node.children ?? [] }} class="flex-1" />
                </View>
              );
            default:
              return (
                <View class="gap-1 rounded-xl border border-sky-500/40 p-3">
                  <Text class="text-xs font-semibold uppercase tracking-wide text-sky-600 dark:text-sky-400">{node.attributes?.label ?? node.name}</Text>
                  <TextView document={{ blocks: node.children ?? [] }} />
                </View>
              );
          }
        }}
      />
    </Card>
  );
}

/** Task and PR ids in a chat message (`T-0042`, `nsh#810`): chips in the
 * middle of the text (`align-middle`) that keep its lines evenly spaced. */
const CHIPS = `Picked up T-0089 after the review of nsh#810: each chip sits in the middle of the text, and a line holding one is as tall as the others. T-0096 follows up on iOS and macOS, with gpui-kit#3766 next in the queue. 中文段落里的 T-0101 也一样，和文字居中对齐，行距保持一致。`;

const CHIP_EXTENSIONS = [
  { name: "task", pattern: "\\bT-\\d{4}\\b" },
  { name: "pr", pattern: "\\b[a-z-]+#\\d+\\b" },
];

function InlineChips() {
  return (
    <Card icon="components" title="Inline chips" subtitle="Chips in the text; lines stay evenly spaced">
      <TextView
        markdown={CHIPS}
        extensions={CHIP_EXTENSIONS}
        styles={{ root: { fontSize: 17, lineHeight: 26 } }}
        renderCustom={(node) => (
          <View class="align-middle h-5 flex-row items-center gap-1.5 rounded-full border border-border bg-inset px-2">
            <View class={node.name === "task" ? "size-1.5 rounded-full bg-sky-500" : "size-1.5 rounded-full bg-emerald-500"} />
            <Text class="font-mono text-[13px] leading-4">{node.text}</Text>
          </View>
        )}
      />
    </Card>
  );
}

function Caret() {
  return <View class={textViewCaretClass} />;
}

function Streaming() {
  const text = signal("");
  const streaming = signal(false);
  let timer: number | undefined;
  const stop = () => {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    streaming.set(false);
  };
  cleanup(stop);
  const play = () => {
    stop();
    const tokens = REPLY.match(/\s*\S{1,4}|\s+/g) ?? [];
    let i = 0;
    text.set("");
    streaming.set(true);
    timer = setInterval(() => {
      if (i >= tokens.length) return stop();
      text.set(text() + tokens[i++]);
    }, 40);
  };
  return (
    <Card icon="chat" title="Streaming" subtitle="A reply as an AI model writes it, with a caret">
      <TextView
        markdown={text()}
        options={{ streaming: streaming() }}
        streamingCaret={streaming() ? <Caret /> : undefined}
        selectable
        codeBlockActions={[{ id: "copy", label: "Copy code" }]}
      />
      <Button label={streaming() ? "Streaming…" : "Stream it"} icon="play" variant="secondary" disabled={streaming()} onPress={play} />
    </Card>
  );
}

const QUESTION = "Which **platforms** does NSH run on?";

const ANSWER = `Every one with a native backend:

- iOS and Android: UIKit and Android views
- macOS, Windows and Linux: AppKit, Win32 and GTK 4`;

/** Two documents and a plain text that select as one, around a label that stays out. */
function SelectionAcross() {
  const selected = signal("");
  const chosen = signal("");
  const act = (action: string) => () => chosen.set(`${action} \u201c${selected()}\u201d`);
  return (
    <Card icon="text" title="Selectable view" subtitle="One selection across texts and TextViews">
      <View
        selectable
        class="gap-3"
        onSelectionChange={({ text }) => selected.set(text)}
        selectionMenu={[
          { label: "Highlight", onSelect: act("Highlight") },
          { type: "separator" },
          { label: "Define", onSelect: act("Define") },
        ]}
      >
        <TextView markdown={QUESTION} />
        <TextView markdown={ANSWER} />
        <View class="flex-row items-baseline gap-2">
          <Text style={{ userSelect: "none", fontSize: 13, color: colors.faint }}>Not selectable</Text>
          <Text style={{ fontSize: 15, color: colors.text }}>A plain Text joins the selection too.</Text>
        </View>
      </View>
      <Caption label="Drag from the question into the answer, or long press and move the handles" />
      <Caption label="Selected (onSelectionChange)" note={selected() || "nothing"} />
      <Caption label="Chosen from the selection menu (selectionMenu)" note={chosen() || "nothing yet"} />
    </Card>
  );
}

const FORMATS = [
  { value: "plain", label: "Text" },
  { value: "markdown", label: "Markdown" },
  { value: "html", label: "HTML" },
] as const;

type Format = (typeof FORMATS)[number]["value"];

/** A selectable TextView's ref reads its selection as text, Markdown or HTML. */
function SelectionRead() {
  let view: TextViewRef | undefined;
  const format = signal<Format>("markdown");
  const out = signal("");
  const read = async () => out.set((await view?.selectedText({ format: format() })) ?? "");
  return (
    <Card icon="text" title="Read the selection" subtitle="selectedText({ format }) of a TextView ref">
      <TextView ref={(r) => (view = r)} selectable markdown={ANSWER} onSelectionChange={() => void read()} />
      <Segmented
        options={FORMATS}
        value={format()}
        onChange={(f) => {
          format.set(f);
          void read();
        }}
      />
      <View class="rounded-md bg-muted p-3">
        <Text style={{ fontFamily: "monospace", fontSize: 12, userSelect: "text" }}>{out() || "Select part of the answer"}</Text>
      </View>
    </Card>
  );
}

/** A conversation's long reply: wrapped lines, styles, links, code and emoji, a word that comes back. */
const FIND_DOC = `**Trip notes** 🗺️ — the café list for Lisbon, kept by Ana.

The first café is in Alfama, up the hill past the tram stop 🚋: order a *galão* and a pastel de nata, and ask for the window seat, because the café looks over the river and the light is best before noon.

- Café A Brasileira, in Chiado: the [statue of Pessoa](https://example.com/pessoa) sits outside ☕
- A small café by the \`Miradouro\` with a long bench, quiet in the morning 🌅
- The bakery café near the market, open late on Fridays

Back home, a note for next time: the last café closes at 19:00, so plan the walk back along the river 🌊 and leave the café crawl for the morning.`;

/** The matches of `query` in the reply's plain text (UTF-16, as JS strings index), any case. */
function rangesOf(text: string, query: string): TextViewRange[] {
  if (!query) return [];
  const hay = text.toLowerCase();
  const needle = query.toLowerCase();
  const out: TextViewRange[] = [];
  for (let at = hay.indexOf(needle); at >= 0; at = hay.indexOf(needle, at + needle.length)) {
    out.push({ start: at, end: at + needle.length });
  }
  return out;
}

const FIND_TEXT = TextView.plainText(TextView.parse(FIND_DOC));

function Find() {
  let view: TextViewRef | undefined;
  const query = signal("café");
  const current = signal(0);
  const matches = () => rangesOf(FIND_TEXT, query());
  const go = (step: number) => {
    const n = matches().length;
    if (!n) return;
    current.set((current() + step + n) % n);
    view?.revealRange(matches()[current()]);
  };
  return (
    <Card icon="search" title="Find in a reply" subtitle="searchMatches and currentSearchMatch; revealRange scrolls to it">
      <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
        <Input
          testID="find"
          value={query()}
          placeholder="Find"
          onChange={(e) => {
            query.set(e.value);
            current.set(0);
          }}
          onSubmit={() => go(1)}
          {...inputLook({ style: { flex: 1, minWidth: 100 } })}
        />
        <Text testID="count" style={{ fontSize: 13, color: colors.muted, fontVariant: ["tabular-nums"] }}>
          {matches().length ? `${current() + 1} of ${matches().length}` : "No matches"}
        </Text>
        <Button label="Previous" variant="secondary" onPress={() => go(-1)} />
        <Button label="Next" variant="secondary" onPress={() => go(1)} />
      </View>
      <Scroll style={{ height: 260 }}>
        <TextView
          ref={(r) => (view = r)}
          testID="reply"
          selectable
          markdown={FIND_DOC}
          searchMatches={matches()}
          currentSearchMatch={matches().length ? current() : null}
          classes={textViewLinkClasses}
        />
      </Scroll>
    </Card>
  );
}

function Selection() {
  return (
    <View style={{ gap: 16 }}>
      <SelectionAcross />
      <SelectionRead />
    </View>
  );
}

const TABS = [
  { value: "Markdown", label: "Markdown", body: Markdown },
  { value: "HTML", label: "HTML", body: Html },
  { value: "Extensions", label: "Extensions", body: Extensions },
  { value: "Streaming", label: "Streaming", body: Streaming },
  { value: "Selection", label: "Selection", body: Selection },
  { value: "Find", label: "Find", body: Find },
] as const;

type Tab = (typeof TABS)[number]["value"];

/** One document at a time, a tab each: a document wants the page's width. */
export function TextViewDemo() {
  const tab = signal<Tab>("Markdown");
  const Shown = () => (
    <View style={{ gap: 16 }}>
      <Segmented options={TABS} value={tab()} onChange={(t) => tab.set(t)} fill />
      <Each of={TABS.filter((t) => t.value === tab())}>{(t) => t().body()}</Each>
    </View>
  );
  return <DemoPage columns={1} cards={[Shown]} />;
}
