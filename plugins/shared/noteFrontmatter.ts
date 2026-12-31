/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

/**
 * Lossless YAML frontmatter parser and top-level scalar/tags updater shared across
 * Maka Notes plugins without cross-plugin internal coupling.
 */

export type NoteStatus = 'todo' | 'in-progress' | 'done';

export interface NoteFrontmatterMeta {
  title?: string;
  status: NoteStatus;
  tags: string[];
  priority?: string;
}

export interface SplitFrontmatterResult {
  frontmatter: string;
  body: string;
}

const EMPTY_FRONTMATTER_RE = /^---\r?\n(?:---|\.\.\.)(?:\r?\n|$)/;

/**
 * Separate leading YAML frontmatter (closed by top-level `---` or `...`) so ProseMirror
 * never mangles metadata and body horizontal rules are never mistaken for frontmatter boundaries.
 */
export function splitFrontmatter(markdown: string): SplitFrontmatterResult {
  const normalized = markdown.replace(/^\uFEFF/, '');
  const openMatch = /^---(\r?\n)/.exec(normalized);
  if (!openMatch) return { frontmatter: '', body: normalized };

  let pos = openMatch[0].length;
  while (pos <= normalized.length) {
    const nl = normalized.indexOf('\n', pos);
    const lineEnd = nl === -1 ? normalized.length : nl;
    const rawLine = normalized.slice(pos, lineEnd);
    const cleanLine = rawLine.endsWith('\r') ? rawLine.slice(0, -1) : rawLine;
    const nextPos = nl === -1 ? normalized.length : nl + 1;
    if (cleanLine === '---' || cleanLine === '...') {
      return {
        frontmatter: normalized.slice(0, nextPos),
        body: normalized.slice(nextPos),
      };
    }
    if (nl === -1) break;
    pos = nextPos;
  }
  return { frontmatter: '', body: normalized };
}

export function joinFrontmatter(frontmatter: string, body: string): string {
  if (!frontmatter) return body;
  const fm = frontmatter.endsWith('\n') ? frontmatter : `${frontmatter}\n`;
  return `${fm}${body}`;
}

function isQuoteTokenBoundary(text: string, idx: number): boolean {
  if (idx === 0) return true;
  const prev = text[idx - 1]!;
  return (
    prev === ' ' ||
    prev === '\t' ||
    prev === ',' ||
    prev === '[' ||
    prev === ']' ||
    prev === '{' ||
    prev === '}' ||
    prev === ':'
  );
}

function splitYamlInlineComment(valuePart: string): { value: string; comment: string } {
  let inSingle = false;
  let inDouble = false;
  for (let i = 0; i < valuePart.length; i += 1) {
    const ch = valuePart[i]!;
    if (inSingle) {
      if (ch === "'") {
        if (valuePart[i + 1] === "'") i += 1;
        else inSingle = false;
      }
      continue;
    }
    if (inDouble) {
      if (ch === '\\') {
        i += 1;
        continue;
      }
      if (ch === '"') inDouble = false;
      continue;
    }
    if (ch === "'" && isQuoteTokenBoundary(valuePart, i)) {
      inSingle = true;
      continue;
    }
    if (ch === '"' && isQuoteTokenBoundary(valuePart, i)) {
      inDouble = true;
      continue;
    }
    if (ch === '#' && (i === 0 || valuePart[i - 1] === ' ' || valuePart[i - 1] === '\t')) {
      let start = i;
      while (start > 0 && (valuePart[start - 1] === ' ' || valuePart[start - 1] === '\t')) {
        start -= 1;
      }
      return {
        value: valuePart.slice(0, start),
        comment: valuePart.slice(start),
      };
    }
  }
  return { value: valuePart.trimEnd(), comment: '' };
}

function scanFlowTags(lines: readonly FrontmatterLine[], start: number, first: string) {
  const tags: string[] = [];
  const comments = new Map<number, string>();
  let quote = '';
  let item = '';
  for (let i = start; i < lines.length; i += 1) {
    const raw = i === start ? first.slice(1) : lines[i]!.text;
    if (i !== start) {
      if (quote ? !/^[ \t]+\S/.test(raw) : !/^(?:[ \t#\]]|$)/.test(raw)) return null;
      if (item) item += ' ';
    }
    const line = i === start ? raw : raw.trimStart();
    comments.set(i, '');
    for (let j = 0; j < line.length; j += 1) {
      const ch = line[j]!;
      if (quote) {
        if (quote === '"' && ch === '\\') {
          j += 1;
          const escaped = line[j];
          if (!escaped || !'nrt"\\/ \t'.includes(escaped)) return null;
          item += ch + escaped;
          continue;
        }
        if (ch === quote) {
          if (ch === "'" && line[j + 1] === "'") {
            j += 1;
            item += "''";
            continue;
          }
          quote = '';
        }
      } else if (ch === '[' || ch === '{' || ch === '}') {
        return null;
      } else if (ch === ',' || ch === ']') {
        const tag = unquoteYamlScalar(item).trim();
        if (tag) tags.push(tag);
        item = '';
        if (ch === ']') {
          const tail = line.slice(j + 1);
          if (!/^[ \t]*(?:#.*)?$/.test(tail)) return null;
          comments.set(i, i === start ? tail.trimEnd() : tail.trim());
          return { tags, comments, endIdx: i };
        }
        continue;
      } else if (ch === '#' && (j === 0 ? i !== start : /[ \t]/.test(line[j - 1]!))) {
        comments.set(i, j === 0 ? raw : line.slice(j));
        break;
      } else if (!item) {
        if (ch === ' ' || ch === '\t') continue;
        if (ch === "'" || ch === '"') quote = ch;
      }
      item += ch;
    }
    item = item.trimEnd();
  }
  return null;
}

function formatInlineComment(comment: string): string {
  if (!comment) return '';
  return /^[ \t]/.test(comment) ? comment : ` ${comment}`;
}

function unquoteYamlScalar(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.length >= 2 && trimmed.startsWith('"') && trimmed.endsWith('"')) {
    let out = '';
    for (let i = 1; i < trimmed.length - 1; i += 1) {
      const ch = trimmed[i]!;
      if (ch === '\\' && i + 1 < trimmed.length - 1) {
        const next = trimmed[i + 1]!;
        i += 1;
        if (next === 'n') out += '\n';
        else if (next === 'r') out += '\r';
        else if (next === 't') out += '\t';
        else out += next;
      } else {
        out += ch;
      }
    }
    return out;
  }
  if (trimmed.length >= 2 && trimmed.startsWith("'") && trimmed.endsWith("'")) {
    return trimmed.slice(1, -1).replace(/''/g, "'");
  }
  return trimmed;
}

// YAML 1.2 block scalar header: chomping (+|-) and explicit indent (1-9) may appear in either order.
const YAML_BLOCK_SCALAR_RE = /^[|>](?:[+-][1-9]?|[1-9][+-]?)?$/;
const YAML_NULL_LITERAL_RE = /^(?:null|~)$/i;
const YAML_RESERVED_LITERAL_RE = /^(?:true|false|yes|no|on|off|null|~)$/i;
const YAML_UNSAFE_SCALAR_RE = /[\r\n\t:#\[\]{},&*!|>'"%@`\\]/;

function formatYamlScalar(value: string): string {
  const needsQuotes =
    value.length === 0 ||
    /^\s|\s$/.test(value) ||
    YAML_UNSAFE_SCALAR_RE.test(value) ||
    /^[-?](?:\s|$)/.test(value) ||
    YAML_RESERVED_LITERAL_RE.test(value);
  if (!needsQuotes) return value;
  const escaped = value
    .replace(/\\/g, '\\\\')
    .replace(/"/g, '\\"')
    .replace(/\r/g, '\\r')
    .replace(/\n/g, '\\n')
    .replace(/\t/g, '\\t');
  return `"${escaped}"`;
}

interface FrontmatterLine {
  text: string;
  eol: string;
}

function splitPreservingEol(text: string): FrontmatterLine[] {
  if (!text) return [];
  const out: FrontmatterLine[] = [];
  let lineStart = 0;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i);
    if (ch === 13) {
      if (i + 1 < text.length && text.charCodeAt(i + 1) === 10) {
        out.push({ text: text.slice(lineStart, i), eol: '\r\n' });
        i += 1;
      } else {
        out.push({ text: text.slice(lineStart, i), eol: '\r' });
      }
      lineStart = i + 1;
    } else if (ch === 10) {
      out.push({ text: text.slice(lineStart, i), eol: '\n' });
      lineStart = i + 1;
    }
  }
  if (lineStart < text.length) {
    out.push({ text: text.slice(lineStart), eol: '' });
  } else {
    // Preserve trailing EOL (e.g. isolated CR before closing newline) when last line is stripped.
    out.push({ text: '', eol: '' });
  }
  return out;
}

interface ParsedFrontmatterBlock {
  readonly bom: string;
  readonly eol: string;
  readonly frontmatter: string;
  readonly body: string;
  readonly isEmpty: boolean;
  readonly openEol: string;
  readonly beforeCloseEol: string;
  readonly closeDelim: string;
  readonly afterCloseEol: string;
  readonly lines: FrontmatterLine[];
}

function parseFrontmatterBlock(markdown: string): ParsedFrontmatterBlock {
  const bom = markdown.startsWith('\uFEFF') ? '\uFEFF' : '';
  const withoutBom = bom ? markdown.slice(1) : markdown;
  const eol = withoutBom.includes('\r\n') ? '\r\n' : '\n';
  const { frontmatter, body } = splitFrontmatter(withoutBom);
  if (!frontmatter) {
    return {
      bom,
      eol,
      frontmatter: '',
      body,
      isEmpty: false,
      openEol: eol,
      beforeCloseEol: eol,
      closeDelim: '---',
      afterCloseEol: eol,
      lines: [],
    };
  }
  if (EMPTY_FRONTMATTER_RE.test(frontmatter)) {
    const m = /^---(\r?\n)(---|\.\.\.)(\r?\n?)$/.exec(frontmatter);
    const openEol = m?.[1] ?? eol;
    const closeDelim = m?.[2] ?? '---';
    const afterCloseEol = m?.[3] || (body ? openEol : '');
    return {
      bom,
      eol,
      frontmatter,
      body,
      isEmpty: true,
      openEol,
      beforeCloseEol: openEol,
      closeDelim,
      afterCloseEol,
      lines: [],
    };
  }
  const openMatch = /^---(\r?\n)/.exec(frontmatter);
  const closeMatch = /(\r?\n)(---|\.\.\.)(\r?\n?)$/.exec(frontmatter);
  if (!openMatch || !closeMatch) {
    return {
      bom,
      eol,
      frontmatter: '',
      body: withoutBom,
      isEmpty: false,
      openEol: eol,
      beforeCloseEol: eol,
      closeDelim: '---',
      afterCloseEol: eol,
      lines: [],
    };
  }
  const inner = frontmatter.slice(openMatch[0].length, closeMatch.index);
  return {
    bom,
    eol,
    frontmatter,
    body,
    isEmpty: false,
    openEol: openMatch[1]!,
    beforeCloseEol: closeMatch[1]!,
    closeDelim: closeMatch[2]!,
    afterCloseEol: closeMatch[3]!,
    lines: splitPreservingEol(inner),
  };
}

/**
 * Scan a quoted YAML scalar starting at `text[0]` (`"` or `'`).
 * Returns the index of the closing quote, or `-1` if the quote continues onto subsequent lines.
 */
function findClosingQuoteIndex(text: string, quote: '"' | "'", startPos = 1): number {
  for (let i = startPos; i < text.length; i += 1) {
    const ch = text[i]!;
    if (quote === '"') {
      if (ch === '\\') {
        i += 1;
        continue;
      }
      if (ch === '"') return i;
    } else {
      if (ch === "'") {
        if (text[i + 1] === "'") {
          i += 1;
          continue;
        }
        return i;
      }
    }
  }
  return -1;
}

interface TopLevelScalarSpan {
  readonly startIdx: number;
  readonly endIdx: number;
  readonly keyName: string;
  readonly comment: string;
  readonly parsedValue: string | null;
}

function findBlockScalarEnd(lines: readonly FrontmatterLine[], startIdx: number): number {
  let endIdx = startIdx;
  let j = startIdx + 1;
  while (j < lines.length) {
    const lineText = lines[j]!.text;
    if (/^[ \t]+\S/.test(lineText)) {
      endIdx = j;
      j += 1;
      continue;
    }
    if (lineText.trim() === '') {
      let look = j + 1;
      while (look < lines.length && lines[look]!.text.trim() === '') look += 1;
      if (look < lines.length && /^[ \t]+\S/.test(lines[look]!.text)) {
        endIdx = look;
        j = look + 1;
        continue;
      }
      break;
    }
    break;
  }
  return endIdx;
}

function findIndentedPlainEnd(lines: readonly FrontmatterLine[], startIdx: number): number {
  let endIdx = startIdx;
  let j = startIdx + 1;
  while (j < lines.length) {
    const lineText = lines[j]!.text;
    if (/^[ \t]+[^#\s]/.test(lineText)) {
      endIdx = j;
      j += 1;
      continue;
    }
    if (lineText.trim() === '') {
      let look = j + 1;
      while (look < lines.length && lines[look]!.text.trim() === '') look += 1;
      if (look < lines.length && /^[ \t]+[^#\s]/.test(lines[look]!.text)) {
        endIdx = look;
        j = look + 1;
        continue;
      }
      break;
    }
    break;
  }
  return endIdx;
}

function parseScalarSpan(
  lines: readonly FrontmatterLine[],
  startIdx: number,
  keyName: string,
  rest: string,
): TopLevelScalarSpan {
  const firstChar = rest[0];
  if (firstChar === '"' || firstChar === "'") {
    const closeOnFirst = findClosingQuoteIndex(rest, firstChar, 1);
    if (closeOnFirst >= 0) {
      const quoted = rest.slice(0, closeOnFirst + 1);
      const afterQuote = rest.slice(closeOnFirst + 1);
      const { comment } = splitYamlInlineComment(afterQuote);
      const parsed = unquoteYamlScalar(quoted).trim();
      return { startIdx, endIdx: startIdx, keyName, comment, parsedValue: parsed || null };
    }
    // Multiline quoted scalar: only consume subsequent lines when a real closing quote exists.
    // If unclosed (malformed YAML), fall back to single-line span so later fields are never deleted.
    let combined = rest;
    let closedAt = -1;
    let comment = '';
    for (let j = startIdx + 1; j < lines.length; j += 1) {
      const nextText = lines[j]!.text;
      // YAML block-mapping multiline scalar continuations must be indented (or blank).
      // Stop immediately on any unindented non-empty line so unclosed quotes never swallow later fields.
      if (nextText.trim() !== '' && !/^[ \t]/.test(nextText)) {
        break;
      }
      const closePos = findClosingQuoteIndex(nextText, firstChar, 0);
      if (closePos >= 0) {
        const piece = nextText.slice(0, closePos + 1).trimStart();
        combined = `${combined} ${piece}`;
        comment = splitYamlInlineComment(nextText.slice(closePos + 1)).comment;
        closedAt = j;
        break;
      }
      combined = `${combined} ${nextText.trim()}`;
    }
    if (closedAt < 0) {
      const stripped = rest.slice(1).trim();
      return { startIdx, endIdx: startIdx, keyName, comment: '', parsedValue: stripped || null };
    }
    const parsed = unquoteYamlScalar(combined).trim();
    return { startIdx, endIdx: closedAt, keyName, comment, parsedValue: parsed || null };
  }

  const { value, comment } = splitYamlInlineComment(rest);

  // Block scalar (|, >, |2-, >2+, |-2, etc.)
  if (YAML_BLOCK_SCALAR_RE.test(value)) {
    const endIdx = findBlockScalarEnd(lines, startIdx);
    if (endIdx === startIdx) {
      return { startIdx, endIdx, keyName, comment, parsedValue: null };
    }
    const parts: string[] = [];
    for (let j = startIdx + 1; j <= endIdx; j += 1) {
      const part = lines[j]!.text.trim();
      if (part) parts.push(part);
    }
    const joined = parts.join(' ').trim();
    return { startIdx, endIdx, keyName, comment, parsedValue: joined || null };
  }

  // Empty value on the key line: may have an indented scalar on following lines,
  // or may simply be empty followed by indented comments (which must NEVER be treated as a value).
  if (value === '') {
    let probe = startIdx + 1;
    while (probe < lines.length) {
      const t = lines[probe]!.text;
      if (t.trim() === '' || /^[ \t]+#/.test(t)) {
        probe += 1;
        continue;
      }
      break;
    }
    if (probe < lines.length && /^[ \t]+[^#\s]/.test(lines[probe]!.text)) {
      const indentedRaw = lines[probe]!.text.trimStart();
      const nested = parseScalarSpan(lines, probe, keyName, indentedRaw);
      return {
        startIdx,
        endIdx: nested.endIdx,
        keyName,
        comment,
        parsedValue: nested.parsedValue,
      };
    }
    return { startIdx, endIdx: startIdx, keyName, comment, parsedValue: null };
  }

  // Plain scalar (possibly spanning indented continuation lines if there was no inline comment).
  const endIdx = comment ? startIdx : findIndentedPlainEnd(lines, startIdx);
  const parts = [value.trim()];
  for (let j = startIdx + 1; j <= endIdx; j += 1) {
    const part = lines[j]!.text.trim();
    if (part) parts.push(part);
  }
  const joined = parts.join(' ').trim();
  const parsedValue = !joined || YAML_NULL_LITERAL_RE.test(joined) ? null : joined;
  return { startIdx, endIdx, keyName, comment, parsedValue };
}

function matchTopLevelField(line: string, keyLower: string) {
  const match = /^([\w"'-]+)[ \t]*:[ \t]*(.*)$/.exec(line);
  if (!match) return null;
  const key = unquoteYamlScalar(match[1]!);
  return key.toLowerCase() === keyLower ? match : null;
}

function findTopLevelScalarSpans(
  lines: readonly FrontmatterLine[],
  keyLower: string,
): TopLevelScalarSpan[] {
  const spans: TopLevelScalarSpan[] = [];
  for (let i = 0; i < lines.length; i += 1) {
    const match = matchTopLevelField(lines[i]!.text, keyLower);
    if (!match) continue;
    const span = parseScalarSpan(lines, i, match[1]!, match[2] ?? '');
    spans.push(span);
    i = span.endIdx;
  }
  return spans;
}

interface TopLevelTagsSpan {
  readonly startIdx: number;
  readonly endIdx: number;
  readonly keyName: string;
  readonly comment: string;
  readonly tags: string[];
  readonly flowComments?: Map<number, string>;
}

function findTopLevelTagsSpans(lines: readonly FrontmatterLine[]) {
  const spans: TopLevelTagsSpan[] = [];
  let incomplete = false;
  for (let i = 0; i < lines.length; i += 1) {
    const match = matchTopLevelField(lines[i]!.text, 'tags');
    if (!match) continue;
    const keyName = match[1]!;
    let first = match[2] ?? '';
    const { value, comment } = splitYamlInlineComment(first);
    const tags: string[] = [];
    let endIdx = i;

    if (!value) {
      for (let j = i + 1; j < lines.length; j += 1) {
        const lineText = lines[j]!.text;
        if (/^[ \t]*(?:#|$)/.test(lineText)) continue;
        if (endIdx === i && /^[ \t]+\[/.test(lineText)) {
          first = lineText.trimStart();
          endIdx = j;
          break;
        }
        const itemMatch = /^[ \t]*-[ \t]+(.*)$/.exec(lineText);
        if (!itemMatch) break;
        const itemVal = splitYamlInlineComment(itemMatch[1] ?? '').value;
        const clean = unquoteYamlScalar(itemVal).trim();
        if (clean) tags.push(clean);
        endIdx = j;
      }
    }
    if (first.startsWith('[')) {
      const flow = scanFlowTags(lines, endIdx, first);
      if (!flow) {
        incomplete = true;
        continue;
      }
      spans.push({
        startIdx: i,
        endIdx: flow.endIdx,
        keyName,
        comment: flow.comments.get(i) ?? comment,
        tags: flow.tags,
        flowComments: flow.comments,
      });
      i = flow.endIdx;
      continue;
    } else if (value) {
      const trimmedVal = value.trim();
      const wasQuoted =
        trimmedVal.length >= 2 &&
        ((trimmedVal.startsWith('"') && trimmedVal.endsWith('"')) ||
          (trimmedVal.startsWith("'") && trimmedVal.endsWith("'")));
      if (wasQuoted || !YAML_NULL_LITERAL_RE.test(trimmedVal)) {
        const clean = unquoteYamlScalar(trimmedVal).trim();
        if (clean) tags.push(clean);
      }
    }

    spans.push({ startIdx: i, endIdx, keyName, comment, tags });
    i = endIdx;
  }
  return { spans, incomplete };
}

function textAfterRemoval(lines: readonly FrontmatterLine[], text: string): string {
  if (!/^[ \t]+#/.test(text)) return text;
  // YAML can absorb a newly adjacent indented comment into a block scalar, even in a nested mapping.
  let indent = Infinity;
  for (let i = lines.length - 1; i >= 0 && indent > 0; i -= 1) {
    const line = lines[i]!.text;
    const depth = line.search(/\S/);
    if (depth < 0 || depth >= indent) continue;
    indent = depth;
    const { value } = splitYamlInlineComment(line.slice(depth));
    const header = value
      .slice(value.lastIndexOf(':') + 1)
      .trim()
      .replace(/^-\s+/, '');
    if (YAML_BLOCK_SCALAR_RE.test(header) && depth < text.search(/\S/)) return text.trimStart();
  }
  return text;
}

function updateFrontmatterTopLevelScalar(
  markdown: string,
  keyLower: string,
  nextValue: string | null,
): string {
  const block = parseFrontmatterBlock(markdown);
  const clean = nextValue === null ? null : nextValue.trim() || null;

  if (!block.frontmatter) {
    if (clean === null) return markdown;
    const rendered = formatYamlScalar(clean);
    if (!block.body) {
      return `${block.bom}---${block.eol}${keyLower}: ${rendered}${block.eol}---${block.eol}`;
    }
    if (block.body.startsWith('\r\n') || block.body.startsWith('\n')) {
      return `${block.bom}---${block.eol}${keyLower}: ${rendered}${block.eol}---${block.eol}${block.body}`;
    }
    return `${block.bom}---${block.eol}${keyLower}: ${rendered}${block.eol}---${block.eol}${block.eol}${block.body}`;
  }

  if (block.isEmpty) {
    if (clean === null) return markdown;
    return `${block.bom}---${block.openEol}${keyLower}: ${formatYamlScalar(clean)}${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  const spans = findTopLevelScalarSpans(block.lines, keyLower);
  if (spans.length > 0) {
    const lastSpan = spans[spans.length - 1]!;
    const dropSet = new Set<number>();
    for (const span of spans) {
      if (clean !== null && span === lastSpan) continue;
      for (let idx = span.startIdx; idx <= span.endIdx; idx += 1) dropSet.add(idx);
    }

    const nextLines: FrontmatterLine[] = [];
    let afterRemoval = false;
    for (let i = 0; i < block.lines.length; i += 1) {
      if (dropSet.has(i)) {
        afterRemoval = true;
        continue;
      }
      if (clean !== null && i === lastSpan.startIdx) {
        nextLines.push({
          text: `${lastSpan.keyName}: ${formatYamlScalar(clean)}${formatInlineComment(lastSpan.comment)}`,
          eol: block.lines[lastSpan.endIdx]!.eol,
        });
        i = lastSpan.endIdx;
        afterRemoval = false;
        continue;
      }
      const line = { ...block.lines[i]! };
      if (afterRemoval && line.text.trim()) {
        line.text = textAfterRemoval(nextLines, line.text);
        afterRemoval = false;
      }
      nextLines.push(line);
    }

    if (nextLines.length === 0) {
      return `${block.bom}---${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
    }
    nextLines[nextLines.length - 1] = {
      text: nextLines[nextLines.length - 1]!.text,
      eol: '',
    };
    const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
    return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  if (clean === null) return markdown;
  const nextLines = block.lines.map((l) => ({ ...l }));
  if (nextLines.length > 0 && !nextLines[nextLines.length - 1]!.eol) {
    nextLines[nextLines.length - 1]!.eol = block.openEol;
  }
  nextLines.push({ text: `${keyLower}: ${formatYamlScalar(clean)}`, eol: '' });
  const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
  return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
}

/** Parse status, tags (both inline `[a, b]` and multi-line YAML lists), and priority from YAML frontmatter. */
export function parseFrontmatterMeta(markdown: string): NoteFrontmatterMeta {
  const block = parseFrontmatterBlock(markdown);
  const meta: NoteFrontmatterMeta = { status: 'todo', tags: [] };
  if (!block.frontmatter || block.isEmpty) return meta;

  const titleSpans = findTopLevelScalarSpans(block.lines, 'title');
  const lastTitle = titleSpans[titleSpans.length - 1]?.parsedValue;
  if (lastTitle) meta.title = lastTitle;

  const statusSpans = findTopLevelScalarSpans(block.lines, 'status');
  const lastStatus = statusSpans[statusSpans.length - 1]?.parsedValue;
  if (lastStatus) {
    const lower = lastStatus.toLowerCase();
    if (lower === 'done' || lower === 'completed' || lower === 'complete') meta.status = 'done';
    else if (
      lower === 'in-progress' ||
      lower === 'in_progress' ||
      lower === 'in progress' ||
      lower === 'doing' ||
      lower === 'active'
    ) {
      meta.status = 'in-progress';
    } else {
      meta.status = 'todo';
    }
  }

  const prioritySpans = findTopLevelScalarSpans(block.lines, 'priority');
  const lastPriority = prioritySpans[prioritySpans.length - 1]?.parsedValue;
  if (lastPriority) meta.priority = lastPriority;

  for (const tagSpan of findTopLevelTagsSpans(block.lines).spans) {
    meta.tags.push(...tagSpan.tags);
  }
  return meta;
}

/**
 * Extract the exact raw top-level `status` string from YAML frontmatter (or `null` when absent/null).
 * Matches Rust/YAML last-wins semantics for duplicate keys, skips comments and nested keys,
 * and handles `---` / `...` delimiters, block scalars (`|2-`, `>2+`), and multiline scalars.
 */
export function extractFrontmatterStatus(markdown: string): string | null {
  const block = parseFrontmatterBlock(markdown);
  if (!block.frontmatter || block.isEmpty) return null;
  const spans = findTopLevelScalarSpans(block.lines, 'status');
  if (spans.length === 0) return null;
  return spans[spans.length - 1]!.parsedValue;
}

/**
 * Update, insert, or clear top-level `status:` inside YAML frontmatter without disturbing
 * the body, other frontmatter fields, comments, indentation, `---`/`...` delimiters, BOM, or CRLF.
 */
export function updateFrontmatterStatus(markdown: string, nextStatus: string | null): string {
  return updateFrontmatterTopLevelScalar(markdown, 'status', nextStatus);
}

/** Update, insert, or clear top-level `priority:` inside YAML frontmatter. */
export function updateFrontmatterPriority(markdown: string, nextPriority: string | null): string {
  return updateFrontmatterTopLevelScalar(markdown, 'priority', nextPriority);
}

/** Update or insert top-level inline YAML `tags: [...]` inside frontmatter. */
export function updateFrontmatterTags(markdown: string, nextTags: readonly string[]): string {
  const block = parseFrontmatterBlock(markdown);
  const unique = [...new Set(nextTags.map((t) => t.trim()).filter(Boolean))];
  const rendered = `tags: [${unique.map((t) => formatYamlScalar(t)).join(', ')}]`;

  if (!block.frontmatter) {
    if (unique.length === 0) return markdown;
    if (!block.body) return `${block.bom}---${block.eol}${rendered}${block.eol}---${block.eol}`;
    if (block.body.startsWith('\r\n') || block.body.startsWith('\n')) {
      return `${block.bom}---${block.eol}${rendered}${block.eol}---${block.eol}${block.body}`;
    }
    return `${block.bom}---${block.eol}${rendered}${block.eol}---${block.eol}${block.eol}${block.body}`;
  }

  if (block.isEmpty) {
    if (unique.length === 0) return markdown;
    return `${block.bom}---${block.openEol}${rendered}${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  const { spans, incomplete } = findTopLevelTagsSpans(block.lines);
  if (incomplete) return markdown;
  if (spans.length > 0) {
    const lastSpan = spans[spans.length - 1]!;
    const replacements = new Map<number, string | null>();
    for (const span of spans) {
      if (unique.length === 0 || span !== lastSpan) replacements.set(span.startIdx, null);
      for (let idx = span.startIdx + 1; idx <= span.endIdx; idx += 1) {
        const text = span.flowComments?.get(idx) ?? block.lines[idx]!.text;
        replacements.set(idx, text.trimStart().startsWith('#') ? text : null);
      }
    }

    const nextLines: FrontmatterLine[] = [];
    let afterRemoval = false;
    for (let i = 0; i < block.lines.length; i += 1) {
      const replacement = replacements.get(i);
      if (replacement === null) {
        afterRemoval = true;
        continue;
      }
      if (unique.length > 0 && i === lastSpan.startIdx) {
        nextLines.push({
          text: `${lastSpan.keyName}: [${unique.map((t) => formatYamlScalar(t)).join(', ')}]${formatInlineComment(lastSpan.comment)}`,
          eol: block.lines[i]!.eol,
        });
        continue;
      }
      const line = { ...block.lines[i]! };
      line.text = replacement ?? line.text;
      if (afterRemoval && line.text.trim()) {
        line.text = textAfterRemoval(nextLines, line.text);
        afterRemoval = false;
      }
      nextLines.push(line);
    }

    if (nextLines.length === 0) {
      return `${block.bom}---${block.openEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
    }
    nextLines[nextLines.length - 1] = {
      text: nextLines[nextLines.length - 1]!.text,
      eol: '',
    };
    const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
    return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
  }

  if (unique.length === 0) return markdown;
  const nextLines = block.lines.map((l) => ({ ...l }));
  if (nextLines.length > 0 && !nextLines[nextLines.length - 1]!.eol) {
    nextLines[nextLines.length - 1]!.eol = block.openEol;
  }
  nextLines.push({ text: rendered, eol: '' });
  const rebuilt = nextLines.map((l) => l.text + l.eol).join('');
  return `${block.bom}---${block.openEol}${rebuilt}${block.beforeCloseEol}${block.closeDelim}${block.afterCloseEol}${block.body}`;
}
