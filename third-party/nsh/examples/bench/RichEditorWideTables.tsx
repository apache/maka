// Scrolling a long RichEditor document of many tables whose CJK cells wrap:
// per section a heading, six paragraphs, a four-column table of `ROWS` rows
// and a list (about 1,200 top-level blocks at 130 sections, so the view mounts
// only those near the viewport). `FULL_WIDTH` sets the tables' `fullWidth`.
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { createRichEditor, RichEditor, StarterKit, TableKit } from "nsh/base";

const FULL_WIDTH = true;
const SECTIONS = 130;
const ROWS = 12;
const WORDS = "数据 接口 规则 用例 配置 页面 状态 流程 结果 记录 校验 字段 请求 返回 列表 详情 处理 异常 重试 缓存 同步 日志 权限".split(" ");
const words = (seed: number, n: number) =>
  Array.from({ length: n }, (_, i) => WORDS[(seed * 7 + i * 3) % WORDS.length]).join("");

function wideTables(): string {
  const out: string[] = ["# Wide tables", ""];
  for (let s = 1; s <= SECTIONS; s++) {
    out.push(`## Section ${s}`, "");
    for (let p = 0; p < 6; p++) out.push(`${words(s * 5 + p, 20)}。`, "");
    out.push("| Id | Description | Expected | Priority |", "| --- | --- | --- | --- |");
    for (let r = 0; r < ROWS; r++) {
      out.push(`| X-${s}-${r} | ${words(s * 11 + r, 14)} \`m-${r}\` | ${words(s * 13 + r, 12)} | P${r % 4} |`);
    }
    out.push("", `- ${words(s * 17, 9)}`, `- ${words(s * 19, 9)}`, "");
  }
  return out.join("\n") + "\n";
}

const content = wideTables();

function App() {
  const editor = createRichEditor({
    extensions: [StarterKit, TableKit.configure({ table: { resizable: false, fullWidth: FULL_WIDTH } })],
    content,
    format: "markdown",
  });
  return (
    <View style={{ flex: 1 }}>
      <RichEditor testID="editor" editor={editor} style={{ flex: 1 }} />
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);
