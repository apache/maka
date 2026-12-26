// An effect's source, colored as every code block of the site. The page holds
// its first lines; the rest, up to 3,000 lines, is a file of its own that the
// page takes when the reader comes to it (`initSource`).
import { highlightTokens } from './demo.js';

/** More than the source's box shows before it is scrolled. */
const FIRST_LINES = 40;
/** The rest comes in blocks of this many, of which the browser lays out and draws only those in sight. */
const BLOCK_LINES = 50;

/** The theme's colors by class: the ones `.astro-code` maps in `global.css`. */
const CLASSES: Record<string, string> = {
  '#8250df': 'k',
  '#116329': 's',
  '#6e7781': 'c',
  '#953800': 'n',
  '#0550ae': 'f',
  '#7d4e00': 'p',
  '#0a7285': 't',
  '#cf222e': 'd',
};

const escape = (text: string) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;');

/** A line's tokens as HTML, neighbors of one color in one element. */
export function lineHtml(tokens: { content: string; color?: string }[]): string {
  const runs: { name?: string; text: string }[] = [];
  for (const { content, color } of tokens) {
    const last = runs.at(-1);
    const name = CLASSES[color?.toLowerCase() ?? ''];
    // Spaces have no color to show.
    if (last && (last.name === name || content.trim() === '')) last.text += content;
    else runs.push({ name, text: content });
  }
  return runs.map(({ name, text }) => (name ? `<span class="${name}">${escape(text)}</span>` : escape(text))).join('');
}

/** An effect's source as the page's part and the rest, empty for a short one. */
export async function sourceParts(source: string): Promise<{ first: string; rest: string }> {
  const lines = (await highlightTokens(source)).map(lineHtml);
  let rest = '';
  for (let at = FIRST_LINES; at < lines.length; at += BLOCK_LINES) {
    const block = lines.slice(at, at + BLOCK_LINES);
    // A line's end stays inside its block, so the copied text is the source.
    const end = at + BLOCK_LINES < lines.length ? '\n' : '';
    rest += `<span class="b" style="--lines:${block.length}">${block.join('\n')}${end}</span>`;
  }
  return { first: lines.slice(0, FIRST_LINES).join('\n'), rest: rest && `\n${rest}` };
}
