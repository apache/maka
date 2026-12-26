import { visit } from 'unist-util-visit';

// Full-width punctuation fills a whole em. In Simplified Chinese fonts an
// opening bracket sits at the right of its em, every other mark at the left,
// and the rest is blank. Next to inline code, whose box has its own padding,
// a blank facing the code reads as a hole: "长度，  `px`". Such a mark is set
// at half width (the `halt` feature of the CJK fonts the site falls back to),
// and so is a mark after code that runs into another mark ("`x`）；"), as
// consecutive marks are set. A blank facing text stays, and so do full stops,
// question and exclamation marks, which keep their full width in body text.
//
// A line may also break after a mark before code: code starting with "." or
// ")" otherwise allows no break there (Unicode line breaking), so a narrow
// screen split the code itself (".bg(colo" / "r)").
// Curly quotes are left out: the Latin font draws them, with no blank.
const FULL_WIDTH = /[、，。．；：！？（）［］【】〔〕「」『』《》〈〉]/;
const OPENING = /[（［【〔「『《〈]/;
const STOP = /[。．！？]/;
const WRAPPERS = new Set(['a', 'strong', 'em', 'b', 'i']);

// Inline code, also when a link or emphasis holds nothing else.
function isInlineCode(node) {
  if (node?.type !== 'element') return false;
  if (node.tagName === 'code') return true;
  return WRAPPERS.has(node.tagName) && node.children.length === 1 && isInlineCode(node.children[0]);
}

function halt(value) {
  return { type: 'element', tagName: 'span', properties: { className: ['cjk-halt'] }, children: [{ type: 'text', value }] };
}

// A mark right before code: its blank faces the code unless it opens.
const haltsBefore = (mark) => !OPENING.test(mark) && !STOP.test(mark);
// A mark right after code: an opening mark's blank faces the code; another
// mark's blank faces what follows, squeezed only when that is a mark too.
const haltsAfter = (mark, next) => OPENING.test(mark) || (!STOP.test(mark) && FULL_WIDTH.test(next ?? ''));

export function rehypeCjkPunctuation() {
  return (tree) => {
    visit(tree, 'element', (parent) => {
      if (parent.tagName === 'pre' || parent.tagName === 'code') return;
      const out = [];
      let changed = false;
      parent.children.forEach((node, i) => {
        if (node.type !== 'text' || !node.value) return out.push(node);
        const afterCode = isInlineCode(parent.children[i - 1]);
        const beforeCode = isInlineCode(parent.children[i + 1]);
        const value = node.value;
        const first = value[0];
        const last = value[value.length - 1];
        // A lone mark between two pieces of code is both.
        if (afterCode && beforeCode && value.length === 1 && FULL_WIDTH.test(first)) {
          changed = true;
          out.push(haltsAfter(first, undefined) || haltsBefore(first) ? halt(first) : node);
          if (!OPENING.test(first)) out.push(wbr());
          return;
        }
        const head = afterCode && FULL_WIDTH.test(first) && haltsAfter(first, value[1]);
        const tailMark = beforeCode && value.length > (head ? 1 : 0) && FULL_WIDTH.test(last);
        const tail = tailMark && haltsBefore(last);
        const breakAfterTail = tailMark && !OPENING.test(last);
        if (!head && !tail && !breakAfterTail) return out.push(node);
        changed = true;
        let text = value;
        if (head) {
          out.push(halt(first));
          text = text.slice(1);
        }
        if (tail) text = text.slice(0, -1);
        if (text) out.push({ type: 'text', value: text });
        if (tail) out.push(halt(last));
        if (breakAfterTail) out.push(wbr());
      });
      if (changed) parent.children = out;
    });
  };
}

function wbr() {
  return { type: 'element', tagName: 'wbr', properties: {}, children: [] };
}
