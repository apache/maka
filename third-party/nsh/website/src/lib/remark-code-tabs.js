// Code tabs: consecutive fenced code blocks whose meta holds the word `tabs`
// become one tabbed block, a tab per block named after its language:
//
//   ```tsx tabs
//   <View><Text>Hi</Text></View>
//   ```
//
//   ```rust tabs
//   view().child(text("Hi"))
//   ```
//
// A fence can name its tab instead (`tab="Homebrew"`), for groups that are
// not languages, such as the ways to install NSH:
//
//   ```sh tabs tab="Homebrew"
//   brew install longbridge/tap/nsh
//   ```
//
// The first tab is selected (the pages put the TSX tab before Rust); the others' panels are `hidden`. A small script
// (`initCodeTabs` in `code-tabs-client.ts`, run by DocsLayout) switches them, by click and by the
// arrow keys, and every group on the page follows the reader's choice. The
// `.md` endpoints print the blocks plainly (`stripTabsMeta`).

const LABELS = {
  rust: 'Rust',
  tsx: 'TSX',
  ts: 'TypeScript',
  typescript: 'TypeScript',
  js: 'JavaScript',
  javascript: 'JavaScript',
  jsx: 'JSX',
  sh: 'Shell',
  bash: 'Shell',
  json: 'JSON',
  toml: 'TOML',
  xml: 'XML',
  html: 'HTML',
  css: 'CSS',
  yaml: 'YAML',
};

const LIST_LABEL = { en: 'Language', 'zh-CN': '语言' };
const NAMED_LIST_LABEL = { en: 'Options', 'zh-CN': '选项' };
const NAME = /(?:^|\s)tab=(?:"([^"]*)"|(\S+))/;

/** The `tab="…"` name in a fence's meta, if it has one. */
export function tabName(meta) {
  const match = NAME.exec(meta ?? '');
  return match ? (match[1] ?? match[2]) : null;
}

/** The meta words other than `tabs` and `tab="…"`. */
function otherMeta(meta) {
  return (meta ?? '')
    .replace(NAME, ' ')
    .split(/\s+/)
    .filter((word) => word && word !== 'tabs');
}

/** The tab's label for a fence's language: `rust` → "Rust", `tsx` → "TSX", others capitalized. */
export function tabLabel(lang) {
  const key = (lang ?? '').toLowerCase();
  if (!key) return 'Text';
  return LABELS[key] ?? key.charAt(0).toUpperCase() + key.slice(1);
}

const isTabbed = (node) => node?.type === 'code' && /(?:^|\s)tabs(?:\s|$)/.test(node.meta ?? '');

/** A fence's info string without the `tabs` word, for readers of the raw Markdown; a named tab becomes a label above its block. */
export function stripTabsMeta(markdown) {
  return markdown.replace(/^([ \t]*)((?:`{3,}|~{3,})[^\s`~]+)((?:[ \t]+\S+)*)[ \t]*$/gm, (whole, indent, fence, meta) => {
    if (!/(?:^|\s)tabs(?:\s|$)/.test(meta)) return whole;
    const rest = otherMeta(meta);
    const line = rest.length ? `${indent}${fence} ${rest.join(' ')}` : `${indent}${fence}`;
    const name = tabName(meta);
    return name ? `${indent}**${name}**:\n\n${line}` : line;
  });
}

export function remarkCodeTabs() {
  return (tree, file) => {
    const path = file?.path ?? file?.history?.[0] ?? '';
    const locale = /(?:^|[\\/])zh-CN[\\/]/.test(path) ? 'zh-CN' : 'en';
    let groups = 0;

    const walk = (node) => {
      const children = node.children;
      if (!children) return;
      for (let i = 0; i < children.length; i++) {
        if (!isTabbed(children[i])) {
          walk(children[i]);
          continue;
        }
        let end = i;
        while (isTabbed(children[end + 1])) end++;
        const blocks = children.slice(i, end + 1);
        const named = blocks.some((block) => tabName(block.meta) !== null);
        const listLabel = (named ? NAMED_LIST_LABEL : LIST_LABEL)[locale];
        children.splice(i, blocks.length, group(blocks, ++groups, listLabel));
      }
    };
    walk(tree);
  };
}

function group(blocks, number, listLabel) {
  const id = `code-tabs-${number}`;
  const tabs = [];
  const panels = [];
  blocks.forEach((block, index) => {
    const name = tabName(block.meta);
    const words = otherMeta(block.meta);
    block.meta = words.length ? words.join(' ') : null;
    // Named tabs are not languages: their keys never match a language tab, and the
    // client does not remember them as the reader's language.
    const key = name !== null ? `tab:${name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}` : (block.lang ?? 'text').toLowerCase();
    const selected = index === 0;
    const tabId = `${id}-tab-${index}`;
    const panelId = `${id}-panel-${index}`;
    tabs.push({
      type: 'codeTab',
      data: {
        hName: 'button',
        hProperties: {
          type: 'button',
          role: 'tab',
          id: tabId,
          className: ['code-tabs__tab'],
          dataSlot: 'tabs-trigger',
          ariaControls: panelId,
          ariaSelected: selected ? 'true' : 'false',
          tabIndex: selected ? 0 : -1,
          dataTab: key,
        },
      },
      children: [{ type: 'text', value: name ?? tabLabel(block.lang) }],
    });
    panels.push({
      type: 'codeTabPanel',
      data: {
        hName: 'div',
        hProperties: {
          role: 'tabpanel',
          id: panelId,
          className: ['code-tabs__panel'],
          ariaLabelledBy: tabId,
          dataTab: key,
          tabIndex: 0,
          hidden: !selected,
        },
      },
      children: [block],
    });
  });
  return {
    type: 'codeTabs',
    data: { hName: 'div', hProperties: { className: ['code-tabs'], dataCodeTabs: '' } },
    children: [
      {
        type: 'codeTabHead',
        data: { hName: 'div', hProperties: { className: ['code-tabs__head'] } },
        children: [
          {
            type: 'codeTabList',
            data: { hName: 'div', hProperties: { role: 'tablist', className: ['code-tabs__list'], dataSlot: 'tabs-list', dataSize: 'xs', ariaLabel: listLabel } },
            children: tabs,
          },
        ],
      },
      ...panels,
    ],
  };
}
