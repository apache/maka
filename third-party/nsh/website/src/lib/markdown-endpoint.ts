import { readFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { stripTabsMeta } from './remark-code-tabs.js';
import type { Page } from './sections';
import { BASE, REPO_URL, SITE_URL } from './site';

const ROOT = process.cwd();
const REPO_ROOT = resolve(ROOT, '..');

export function bodyWithoutFrontmatter(content: string): string {
  return content.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n?/, '').trim();
}

function decodeHtmlEntities(text: string): string {
  return text
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;|&apos;/g, "'")
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&');
}

function inlineHtmlToMarkdown(html: string): string {
  return decodeHtmlEntities(
    html
      .replace(/<a\s+[^>]*href="([^"]+)"[^>]*>([\s\S]*?)<\/a>/gi, '[$2]($1)')
      .replace(/<code[^>]*>([\s\S]*?)<\/code>/gi, '`$1`')
      .replace(/<(?:strong|b)[^>]*>([\s\S]*?)<\/(?:strong|b)>/gi, '**$1**')
      .replace(/<(?:em|i)[^>]*>([\s\S]*?)<\/(?:em|i)>/gi, '*$1*')
      .replace(/<[^>]+>/g, ''),
  )
    .replace(/[ \t]*\r?\n[ \t]*/g, ' ')
    .replace(/[ \t]{2,}/g, ' ')
    .trim();
}

function replaceTopLevelDetails(body: string, compactDetails: boolean): string {
  const lines = body.split('\n');
  const out: string[] = [];
  let inFence = false;
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    if (/^[ \t]*```/.test(line)) {
      inFence = !inFence;
      out.push(line);
      i += 1;
      continue;
    }

    if (!inFence && /^[ \t]*<details\b/i.test(line)) {
      const start = i;
      let end = -1;
      for (let j = i; j < lines.length; j += 1) {
        if (/<\/details>/i.test(lines[j])) {
          end = j;
          break;
        }
      }
      if (end !== -1) {
        const block = lines.slice(start, end + 1).join('\n');
        const openTag = block.match(/<details\b([^>]*)>/i)?.[1] ?? '';
        const summaryOverride = compactDetails
          ? openTag.match(/\bdata-llms-summary="([^"]+)"/i)?.[1]
          : undefined;
        if (summaryOverride) {
          out.push(decodeHtmlEntities(summaryOverride).trim());
        } else {
          const inner = block
            .replace(/^\s*<details\b[^>]*>/i, '')
            .replace(/<\/details>\s*$/i, '')
            .trim();
          const summaryMatch = inner.match(/^<summary\b[^>]*>([\s\S]*?)<\/summary>/i);
          if (summaryMatch) {
            const title = inlineHtmlToMarkdown(summaryMatch[1]);
            const rest = inner.slice(summaryMatch[0].length).trim();
            out.push(rest ? `**${title}**\n\n${rest}` : `**${title}**`);
          } else if (inner) {
            out.push(inner);
          }
        }
        i = end + 1;
        continue;
      }
    }

    out.push(line);
    i += 1;
  }

  return out.join('\n');
}

function replaceStatusSpans(chunk: string): string {
  return chunk.replace(
    /<span\b[^>]*class="[^"]*\bstatus\b[^"]*"[^>]*aria-label="([^"]+)"[^>]*><\/span>([ \t]*)/gi,
    (whole, rawLabel: string, trailingSpace: string, offset: number, full: string) => {
      const label = decodeHtmlEntities(rawLabel).trim();
      const after = full.slice(offset + whole.length);
      // Avoid duplicating the legend label ("Yes Yes" / "支持 支持").
      if (after.startsWith(label)) return '';
      return `${label}${trailingSpace}`;
    },
  );
}

function transformNonFenceChunk(chunk: string, playBaseUrl: string): string {
  return replaceStatusSpans(chunk)
    // Unwrap `<div class="data-table"> ... </div>` layout wrappers around Markdown tables.
    .replace(/^[ \t]*<div\s+class="data-table">\s*$/gim, '')
    .replace(/^[ \t]*<\/div>\s*$/gim, '')
    // Turn inline section demo markers (`<!-- demo: el-plot-dual -->`) into playable links.
    .replace(
      /^[ \t]*<!--\s*demo:\s*([\w-]+)\s*-->[ \t]*$/gm,
      (_, demo: string) => `[Interactive demo](${playBaseUrl}#${demo})`,
    )
    // Drop any other HTML comments outside code fences.
    .replace(/<!--[\s\S]*?-->/g, '');
}

/**
 * Prepares a page's Markdown body for LLM consumers while keeping a single
 * Markdown source for HTML:
 * - Collapses `<div class="diagram-scroll">` light/dark diagram pairs into one
 *   absolute Markdown image (`![alt](url)`).
 * - Strips `<div class="data-table">` wrappers, replaces `<span class="status">`
 *   dots with their `aria-label` text, and turns `<!-- demo: ... -->` markers
 *   into playable links.
 * - Handles `<details>` by consumer:
 *   - `compactDetails: true` (`/llms-full.txt`): replaces `<details data-llms-summary="...">`
 *     with its 1-line summary and unwraps other `<details>`.
 *   - `compactDetails: false` (single-page `*.md`): unwraps every `<details>`
 *     so an agent fetching one page directly still receives complete content.
 */
export function formatMarkdownForLlm(
  body: string,
  options: { compactDetails?: boolean; siteUrl?: string; base?: string } = {},
): string {
  const siteUrl = options.siteUrl ?? SITE_URL;
  const base = options.base ?? BASE;
  const playBaseUrl = `${siteUrl}${base}play/index.html`;

  let out = body.replace(
    /(?:<div class="diagram-scroll">\r?\n)?<img class="diagram diagram-light" src="\/([^"]+)" alt="([^"]*)">\r?\n<img class="diagram diagram-dark"[^>]*>(?:\r?\n<\/div>)?/g,
    (_, src: string, alt: string) => `![${alt}](${siteUrl}${base}${src})`,
  );

  out = replaceTopLevelDetails(out, options.compactDetails ?? false);
  const parts = out.split(/(^[ \t]*```[\s\S]*?^[ \t]*```[ \t]*$)/gm);
  out = parts
    .map((part, index) => (index % 2 === 1 ? part : transformNonFenceChunk(part, playBaseUrl)))
    .join('');

  return out.replace(/\n{3,}/g, '\n\n').trim();
}

export function rewriteMarkdownLinks(body: string, file: string): string {
  const base = BASE.replace(/\/$/, '');
  return body.replace(/\]\(([^)\s]+?)\)/g, (whole, link: string) => {
    if (/^[a-z][a-z\d+.-]*:/i.test(link) || link.startsWith('#') || link.startsWith('//')) return whole;
    const at = link.search(/[?#]/);
    const target = at === -1 ? link : link.slice(0, at);
    const hash = at === -1 ? '' : link.slice(at);
    if (link.startsWith('/')) {
      const route = base && (target === base || target.startsWith(`${base}/`)) ? target.slice(base.length) || '/' : target;
      const content = /^\/(?:[^/]+\/)?(?:docs|elements|modules)(?:\/|$)/.test(route);
      const path = content ? `${route.replace(/\.md$/, '').replace(/\/(?:index)?$/, '')}.md` : route;
      return `](${SITE_URL}${base}${path}${hash})`;
    }
    if (!target.endsWith('.md')) return whole;
    const absolute = resolve(dirname(file), target);
    const rel = relative(ROOT, absolute);
    if (rel.startsWith('..')) {
      const inRepo = relative(REPO_ROOT, absolute);
      return inRepo.startsWith('..') ? whole : `](${REPO_URL}/blob/main/${inRepo.split(sep).join('/')}${hash})`;
    }
    const withoutExt = rel.replace(/\.md$/, '').replace(/^translations[/\\]/, '');
    const route = `/${withoutExt.split(sep).join('/')}`.replace(/\/index$/, '');
    return `](${SITE_URL}${base}${route}.md${hash})`;
  });
}

/**
 * A page's Markdown for readers of the raw file (`<page>.md`, llms-full.txt):
 * one `# Title`, clean Markdown without HTML wrappers, and links between pages
 * turned into absolute `.md` URLs so a client can follow them without the site's
 * renderer.
 */
export function plainMarkdown(page: Page, options: { compactDetails?: boolean } = {}): string {
  const file = join(ROOT, page.filePath);
  let body = bodyWithoutFrontmatter(readFileSync(file, 'utf8'));
  body = body.replace(/^#\s+.+\r?\n+/, '');
  // Tabbed code blocks are plain consecutive blocks here.
  body = stripTabsMeta(body);
  body = formatMarkdownForLlm(body, { compactDetails: options.compactDetails });
  body = rewriteMarkdownLinks(body, file);
  return `# ${page.title}\n\n${body}`;
}

export function markdownResponse(page: Page): Response {
  const front = [`url: ${SITE_URL}${page.href}`, `description: ${JSON.stringify(page.description)}`];
  if (page.demo) front.push(`demo: ${SITE_URL}${BASE}play/index.html#${page.demo}`);
  const text = `---\n${front.join('\n')}\n---\n\n${plainMarkdown(page, { compactDetails: false })}\n`;
  return new Response(text, { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });
}
