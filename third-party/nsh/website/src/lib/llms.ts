import { formatLlmsIndex } from './docs-taxonomy';
import { plainMarkdown } from './markdown-endpoint';
import { pages } from './sections';
import { SITE_DESCRIPTION, SITE_TITLE, SITE_URL } from './site';

const HEADER = `# ${SITE_TITLE}\n\n> ${SITE_DESCRIPTION}\n\nApps are written in Rust (compiled to native code) or TSX (run by QuickJS, and by the browser's JavaScript engine on the web), or both, on one native Rust runtime; the toolchain is the single \`nsh\` binary (\`nsh init my-app --template rust|ts\`, \`nsh run my-app\`, \`nsh package my-app --target <target>\`). Every page below is also served as Markdown at its URL plus \`.md\`.\n`;

/** `llms.txt`: the table of contents grouped by section and sidebar taxonomy, linking each page's Markdown. */
export async function buildLlmsIndex(): Promise<string> {
  const [en, zhCN] = await Promise.all([pages('en'), pages('zh-CN')]);
  return formatLlmsIndex(HEADER, SITE_URL, { en, 'zh-CN': zhCN });
}

/** `llms-full.txt`: every English page, in reading order, with compact `<details>` summaries. */
export async function buildLlmsFull(): Promise<string> {
  const all = await pages('en');
  const body = all.map(
    (page) => `${plainMarkdown(page, { compactDetails: true })}\n\nSource: ${SITE_URL}${page.href}`,
  );
  return `${HEADER}\n---\n\n${body.join('\n\n---\n\n')}\n`;
}
