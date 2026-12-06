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
 * Pure TypeScript LaTeX math parser & SVG renderer for Maka Notes.
 * Zero external dependencies; renders crisp vector SVG compatible with both
 * Maka's native usvg/resvg diagram rasterizer and standalone HTML/PDF export.
 */

const SYMBOLS: Record<string, string> = {
  // Lowercase Greek
  alpha: 'α',
  beta: 'β',
  gamma: 'γ',
  delta: 'δ',
  epsilon: 'ϵ',
  varepsilon: 'ε',
  zeta: 'ζ',
  eta: 'η',
  theta: 'θ',
  vartheta: 'ϑ',
  iota: 'ι',
  kappa: 'κ',
  lambda: 'λ',
  mu: 'μ',
  nu: 'ν',
  xi: 'ξ',
  pi: 'π',
  varpi: 'ϖ',
  rho: 'ρ',
  varrho: 'ϱ',
  sigma: 'σ',
  varsigma: 'ς',
  tau: 'τ',
  upsilon: 'υ',
  phi: 'ϕ',
  varphi: 'φ',
  chi: 'χ',
  psi: 'ψ',
  omega: 'ω',
  // Uppercase Greek
  Gamma: 'Γ',
  Delta: 'Δ',
  Theta: 'Θ',
  Lambda: 'Λ',
  Xi: 'Ξ',
  Pi: 'Π',
  Sigma: 'Σ',
  Upsilon: 'Υ',
  Phi: 'Φ',
  Psi: 'Ψ',
  Omega: 'Ω',
  // Operators & relations
  pm: '±',
  mp: '∓',
  times: '×',
  div: '÷',
  cdot: '·',
  cdots: '⋯',
  ldots: '…',
  dots: '…',
  vdots: '⋮',
  ddots: '⋱',
  ast: '∗',
  star: '⋆',
  circ: '∘',
  bullet: '•',
  oplus: '⊕',
  otimes: '⊗',
  odot: '⊙',
  le: '≤',
  leq: '≤',
  ge: '≥',
  geq: '≥',
  ne: '≠',
  neq: '≠',
  approx: '≈',
  equiv: '≡',
  sim: '∼',
  simeq: '≃',
  cong: '≅',
  propto: '∝',
  ll: '≪',
  gg: '≫',
  in: '∈',
  notin: '∉',
  ni: '∋',
  subset: '⊂',
  supset: '⊃',
  subseteq: '⊆',
  supseteq: '⊇',
  cup: '∪',
  cap: '∩',
  setminus: '∖',
  emptyset: '∅',
  varnothing: '∅',
  forall: '∀',
  exists: '∃',
  nexists: '∄',
  neg: '¬',
  lnot: '¬',
  land: '∧',
  lor: '∨',
  implies: '⟹',
  iff: '⟺',
  to: '→',
  rightarrow: '→',
  leftarrow: '←',
  leftrightarrow: '↔',
  Rightarrow: '⇒',
  Leftarrow: '⇐',
  Leftrightarrow: '⇔',
  mapsto: '↦',
  uparrow: '↑',
  downarrow: '↓',
  infty: '∞',
  partial: '∂',
  nabla: '∇',
  angle: '∠',
  perp: '⊥',
  parallel: '∥',
  prime: '′',
  degree: '°',
  therefore: '∴',
  because: '∵',
  ell: 'ℓ',
  hbar: 'ℏ',
  Re: 'ℜ',
  Im: 'ℑ',
  aleph: 'ℵ',
  wp: '℘',
  quad: '  ',
  qquad: '    ',
  ',': ' ',
  ';': ' ',
  ':': ' ',
  '!': '',
  ' ': ' ',
  '{': '{',
  '}': '}',
  '%': '%',
  '&': '&',
  '#': '#',
  _: '_',
  $: '$',
  '|': '‖',
};

const BIG_OPS: Record<string, string> = {
  sum: '∑',
  prod: '∏',
  coprod: '∐',
  int: '∫',
  iint: '∬',
  iiint: '∭',
  oint: '∮',
  bigcup: '⋃',
  bigcap: '⋂',
  bigoplus: '⨁',
  bigotimes: '⨂',
  lim: 'lim',
  sup: 'sup',
  inf: 'inf',
  max: 'max',
  min: 'min',
  arg: 'arg',
};

const FUNCTIONS = new Set([
  'sin',
  'cos',
  'tan',
  'cot',
  'sec',
  'csc',
  'arcsin',
  'arccos',
  'arctan',
  'sinh',
  'cosh',
  'tanh',
  'log',
  'ln',
  'exp',
  'det',
  'dim',
  'ker',
  'gcd',
  'deg',
  'mod',
  'Pr',
]);

const BLACKBOARD: Record<string, string> = {
  N: 'ℕ',
  Z: 'ℤ',
  Q: 'ℚ',
  R: 'ℝ',
  C: 'ℂ',
  H: 'ℍ',
  P: 'ℙ',
  E: '𝔼',
  F: '𝔽',
};

const ACCENTS: Record<string, string> = {
  hat: '^',
  bar: '¯',
  overline: '¯',
  vec: '→',
  tilde: '~',
  dot: '˙',
  ddot: '¨',
};

type MathNode =
  | { kind: 'row'; items: MathNode[] }
  | { kind: 'text'; value: string; style: 'italic' | 'normal' | 'bold' }
  | { kind: 'op'; symbol: string; isTextOp: boolean }
  | { kind: 'frac'; num: MathNode; den: MathNode }
  | { kind: 'sqrt'; index: MathNode | null; body: MathNode }
  | { kind: 'script'; base: MathNode; sub: MathNode | null; sup: MathNode | null; stacked: boolean }
  | { kind: 'accent'; mark: string; body: MathNode }
  | { kind: 'delim'; left: string; right: string; body: MathNode }
  | { kind: 'matrix'; left: string; right: string; rows: MathNode[][] };

interface ParserState {
  src: string;
  pos: number;
}

function skipWs(st: ParserState) {
  while (st.pos < st.src.length && /s/.test(st.src[st.pos]!)) st.pos += 1;
}

function readCommand(st: ParserState): string {
  st.pos += 1; // skip backslash
  if (st.pos >= st.src.length) return '';
  const ch = st.src[st.pos]!;
  if (!/[A-Za-z]/.test(ch)) {
    st.pos += 1;
    return ch;
  }
  const start = st.pos;
  while (st.pos < st.src.length && /[A-Za-z]/.test(st.src[st.pos]!)) st.pos += 1;
  return st.src.slice(start, st.pos);
}

function readGroupText(st: ParserState): string {
  skipWs(st);
  if (st.src[st.pos] !== '{') {
    const ch = st.src[st.pos] ?? '';
    if (ch) st.pos += 1;
    return ch;
  }
  st.pos += 1;
  let depth = 1;
  const start = st.pos;
  while (st.pos < st.src.length && depth > 0) {
    const c = st.src[st.pos]!;
    if (c === '\\') {
      st.pos += 2;
      continue;
    }
    if (c === '{') depth += 1;
    else if (c === '}') depth -= 1;
    if (depth > 0) st.pos += 1;
  }
  const out = st.src.slice(start, st.pos);
  if (st.src[st.pos] === '}') st.pos += 1;
  return out;
}

function readDelimiter(st: ParserState): string {
  skipWs(st);
  if (st.pos >= st.src.length) return '';
  if (st.src[st.pos] === '.') {
    st.pos += 1;
    return '';
  }
  if (st.src[st.pos] === '\\') {
    const cmd = readCommand(st);
    if (cmd === '{' || cmd === 'lbrace') return '{';
    if (cmd === '}' || cmd === 'rbrace') return '}';
    if (cmd === 'langle') return '⟨';
    if (cmd === 'rangle') return '⟩';
    if (cmd === 'lfloor') return '⌊';
    if (cmd === 'rfloor') return '⌋';
    if (cmd === 'lceil') return '⌈';
    if (cmd === 'rceil') return '⌉';
    if (cmd === '|') return '‖';
    return SYMBOLS[cmd] ?? cmd;
  }
  const ch = st.src[st.pos]!;
  st.pos += 1;
  return ch;
}

function parseGroup(st: ParserState): MathNode {
  skipWs(st);
  if (st.src[st.pos] === '{') {
    st.pos += 1;
    const node = parseSequence(st, '}');
    if (st.src[st.pos] === '}') st.pos += 1;
    return node;
  }
  return parseAtom(st);
}

function parseEnvironment(st: ParserState, envName: string): MathNode {
  const endTag = `\\end{${envName}}`;
  const endIdx = st.src.indexOf(endTag, st.pos);
  const bodyStr = endIdx >= 0 ? st.src.slice(st.pos, endIdx) : st.src.slice(st.pos);
  st.pos = endIdx >= 0 ? endIdx + endTag.length : st.src.length;

  const rawRows = bodyStr
    .split(/\\\\/)
    .map((r) => r.trim())
    .filter(Boolean);
  const rows: MathNode[][] = rawRows.map((rowStr) =>
    rowStr.split('&').map((cell) => parseSequence({ src: cell.trim(), pos: 0 })),
  );

  let left = '';
  let right = '';
  if (envName === 'pmatrix') {
    left = '(';
    right = ')';
  } else if (envName === 'bmatrix') {
    left = '[';
    right = ']';
  } else if (envName === 'Bmatrix') {
    left = '{';
    right = '}';
  } else if (envName === 'vmatrix') {
    left = '|';
    right = '|';
  } else if (envName === 'Vmatrix') {
    left = '‖';
    right = '‖';
  } else if (envName === 'cases') {
    left = '{';
    right = '';
  }
  return { kind: 'matrix', left, right, rows };
}

function parseAtom(st: ParserState): MathNode {
  skipWs(st);
  if (st.pos >= st.src.length) return { kind: 'text', value: '', style: 'normal' };
  const ch = st.src[st.pos]!;
  if (ch === '{') {
    st.pos += 1;
    const node = parseSequence(st, '}');
    if (st.src[st.pos] === '}') st.pos += 1;
    return node;
  }
  if (ch === '\\') {
    const cmd = readCommand(st);
    if (cmd === 'frac' || cmd === 'dfrac' || cmd === 'tfrac') {
      const num = parseGroup(st);
      const den = parseGroup(st);
      return { kind: 'frac', num, den };
    }
    if (cmd === 'sqrt') {
      skipWs(st);
      let index: MathNode | null = null;
      if (st.src[st.pos] === '[') {
        st.pos += 1;
        index = parseSequence(st, ']');
        if (st.src[st.pos] === ']') st.pos += 1;
      }
      const body = parseGroup(st);
      return { kind: 'sqrt', index, body };
    }
    if (cmd === 'left') {
      const left = readDelimiter(st);
      const body = parseSequence(st, '\\right');
      let right = '';
      if (st.src.startsWith('\\right', st.pos)) {
        st.pos += '\\right'.length;
        right = readDelimiter(st);
      }
      return { kind: 'delim', left, right, body };
    }
    if (cmd === 'begin') {
      const envName = readGroupText(st).trim();
      return parseEnvironment(st, envName);
    }
    if (cmd === 'text' || cmd === 'textrm' || cmd === 'mathrm' || cmd === 'operatorname') {
      return { kind: 'text', value: readGroupText(st), style: 'normal' };
    }
    if (cmd === 'mathbf' || cmd === 'boldsymbol' || cmd === 'bm') {
      return { kind: 'text', value: readGroupText(st), style: 'bold' };
    }
    if (cmd === 'mathit' || cmd === 'mathcal') {
      return { kind: 'text', value: readGroupText(st), style: 'italic' };
    }
    if (cmd === 'mathbb') {
      const raw = readGroupText(st);
      const mapped = [...raw].map((c) => BLACKBOARD[c] ?? c).join('');
      return { kind: 'text', value: mapped, style: 'bold' };
    }
    if (cmd in ACCENTS) {
      return { kind: 'accent', mark: ACCENTS[cmd]!, body: parseGroup(st) };
    }
    if (cmd in BIG_OPS) {
      const sym = BIG_OPS[cmd]!;
      return { kind: 'op', symbol: sym, isTextOp: /^[a-z]+$/i.test(sym) };
    }
    if (FUNCTIONS.has(cmd)) {
      return { kind: 'text', value: cmd, style: 'normal' };
    }
    if (cmd in SYMBOLS) {
      return { kind: 'text', value: SYMBOLS[cmd]!, style: 'normal' };
    }
    if (cmd === '\\') {
      return { kind: 'text', value: ' ', style: 'normal' };
    }
    return { kind: 'text', value: cmd, style: 'normal' };
  }

  st.pos += 1;
  if (/[A-Za-z]/.test(ch)) {
    return { kind: 'text', value: ch, style: 'italic' };
  }
  if (/[0-9.]/.test(ch)) {
    let end = st.pos;
    while (end < st.src.length && /[0-9.]/.test(st.src[end]!)) end += 1;
    const value = ch + st.src.slice(st.pos, end);
    st.pos = end;
    return { kind: 'text', value, style: 'normal' };
  }
  if (ch === '-') return { kind: 'text', value: '−', style: 'normal' };
  if ('=+-<>'.includes(ch)) return { kind: 'text', value: ` ${ch} `, style: 'normal' };
  return { kind: 'text', value: ch, style: 'normal' };
}

function parseSequence(st: ParserState, stopToken?: string): MathNode {
  const items: MathNode[] = [];
  while (st.pos < st.src.length) {
    skipWs(st);
    if (st.pos >= st.src.length) break;
    if (stopToken && st.src.startsWith(stopToken, st.pos)) break;
    if (!stopToken && st.src[st.pos] === '}') break;

    let atom = parseAtom(st);
    let sub: MathNode | null = null;
    let sup: MathNode | null = null;
    while (st.pos < st.src.length) {
      skipWs(st);
      const next = st.src[st.pos];
      if (next === '_' && !sub) {
        st.pos += 1;
        sub = parseGroup(st);
      } else if (next === '^' && !sup) {
        st.pos += 1;
        sup = parseGroup(st);
      } else {
        break;
      }
    }
    if (sub || sup) {
      const stacked = atom.kind === 'op';
      atom = { kind: 'script', base: atom, sub, sup, stacked };
    }
    items.push(atom);
  }
  if (items.length === 1) return items[0]!;
  return { kind: 'row', items };
}

interface Box {
  width: number;
  ascent: number;
  descent: number;
  render: (x: number, baselineY: number) => string;
}

function escapeXml(str: string): string {
  return str
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function measureTextWidth(text: string, fontSize: number): number {
  let w = 0;
  for (const ch of text) {
    if (ch === ' ') w += fontSize * 0.28;
    else if (/[il1.,:;!|']/.test(ch)) w += fontSize * 0.34;
    else if (/[mwMW∑∏∫∞⟹⟺]/.test(ch)) w += fontSize * 0.85;
    else if (/[一-鿿぀-ヿ가-힯]/.test(ch)) w += fontSize * 1.0;
    else w += fontSize * 0.58;
  }
  return Math.max(w, fontSize * 0.2);
}

function layoutNode(node: MathNode, fontSize: number, color: string): Box {
  switch (node.kind) {
    case 'text': {
      const width = measureTextWidth(node.value, fontSize);
      const ascent = fontSize * 0.78;
      const descent = fontSize * 0.26;
      const fontStyle = node.style === 'italic' ? ' font-style="italic"' : '';
      const fontWeight = node.style === 'bold' ? ' font-weight="700"' : '';
      return {
        width,
        ascent,
        descent,
        render: (x, y) =>
          `<text x="${x.toFixed(1)}" y="${y.toFixed(1)}" font-family="Georgia, 'Times New Roman', serif" font-size="${fontSize.toFixed(1)}"${fontStyle}${fontWeight} fill="${color}">${escapeXml(node.value)}</text>`,
      };
    }

    case 'op': {
      const opSize = node.isTextOp ? fontSize : fontSize * 1.45;
      const width = measureTextWidth(node.symbol, opSize) + 4;
      const ascent = opSize * 0.76;
      const descent = opSize * 0.28;
      return {
        width,
        ascent,
        descent,
        render: (x, y) =>
          `<text x="${(x + 2).toFixed(1)}" y="${(y + (node.isTextOp ? 0 : fontSize * 0.14)).toFixed(1)}" font-family="Georgia, 'Times New Roman', serif" font-size="${opSize.toFixed(1)}" fill="${color}">${escapeXml(node.symbol)}</text>`,
      };
    }

    case 'row': {
      if (node.items.length === 0) {
        return { width: 0, ascent: fontSize * 0.7, descent: fontSize * 0.2, render: () => '' };
      }
      const boxes = node.items.map((item) => layoutNode(item, fontSize, color));
      const gap = fontSize * 0.08;
      const width =
        boxes.reduce((sum, b) => sum + b.width, 0) + gap * Math.max(0, boxes.length - 1);
      const ascent = Math.max(...boxes.map((b) => b.ascent));
      const descent = Math.max(...boxes.map((b) => b.descent));
      return {
        width,
        ascent,
        descent,
        render: (x, y) => {
          let cursor = x;
          const parts: string[] = [];
          for (const b of boxes) {
            parts.push(b.render(cursor, y));
            cursor += b.width + gap;
          }
          return parts.join('');
        },
      };
    }

    case 'frac': {
      const childSize = Math.max(10, fontSize * 0.82);
      const numBox = layoutNode(node.num, childSize, color);
      const denBox = layoutNode(node.den, childSize, color);
      const padX = 6;
      const barYOffset = fontSize * 0.28;
      const barGap = 4;
      const innerW = Math.max(numBox.width, denBox.width);
      const width = innerW + padX * 2;
      const ascent = barYOffset + barGap + numBox.descent + numBox.ascent + 2;
      const descent = Math.max(
        fontSize * 0.25,
        barGap + denBox.ascent + denBox.descent - barYOffset + 2,
      );
      return {
        width,
        ascent,
        descent,
        render: (x, y) => {
          const barY = y - barYOffset;
          const numX = x + (width - numBox.width) / 2;
          const numBase = barY - barGap - numBox.descent;
          const denX = x + (width - denBox.width) / 2;
          const denBase = barY + barGap + denBox.ascent;
          return [
            numBox.render(numX, numBase),
            `<line x1="${(x + 2).toFixed(1)}" y1="${barY.toFixed(1)}" x2="${(x + width - 2).toFixed(1)}" y2="${barY.toFixed(1)}" stroke="${color}" stroke-width="1.3" />`,
            denBox.render(denX, denBase),
          ].join('');
        },
      };
    }

    case 'sqrt': {
      const bodyBox = layoutNode(node.body, fontSize, color);
      const idxSize = Math.max(9, fontSize * 0.58);
      const idxBox = node.index ? layoutNode(node.index, idxSize, color) : null;
      const radicalW = fontSize * 0.72;
      const idxW = idxBox ? Math.max(0, idxBox.width - radicalW * 0.35) : 0;
      const topPad = 4;
      const width = idxW + radicalW + bodyBox.width + 6;
      const ascent = bodyBox.ascent + topPad + 2;
      const descent = bodyBox.descent + 1;
      return {
        width,
        ascent,
        descent,
        render: (x, y) => {
          const rx = x + idxW;
          const topY = y - bodyBox.ascent - topPad;
          const botY = y + bodyBox.descent;
          const midY = y - bodyBox.ascent * 0.15;
          const path = `M ${(rx + 1).toFixed(1)} ${midY.toFixed(1)} L ${(rx + radicalW * 0.38).toFixed(1)} ${botY.toFixed(1)} L ${(rx + radicalW).toFixed(1)} ${topY.toFixed(1)} L ${(rx + radicalW + bodyBox.width + 4).toFixed(1)} ${topY.toFixed(1)}`;
          const idxSvg = idxBox ? idxBox.render(x, midY - 3) : '';
          return [
            idxSvg,
            `<path d="${path}" fill="none" stroke="${color}" stroke-width="1.35" stroke-linejoin="round" />`,
            bodyBox.render(rx + radicalW + 2, y),
          ].join('');
        },
      };
    }

    case 'script': {
      const baseBox = layoutNode(node.base, fontSize, color);
      const scriptSize = Math.max(9, fontSize * 0.66);
      const subBox = node.sub ? layoutNode(node.sub, scriptSize, color) : null;
      const supBox = node.sup ? layoutNode(node.sup, scriptSize, color) : null;

      if (node.stacked) {
        const width = Math.max(baseBox.width, subBox?.width ?? 0, supBox?.width ?? 0) + 4;
        const supGap = supBox ? 3 + supBox.ascent + supBox.descent : 0;
        const subGap = subBox ? 3 + subBox.ascent + subBox.descent : 0;
        const ascent = baseBox.ascent + supGap;
        const descent = baseBox.descent + subGap;
        return {
          width,
          ascent,
          descent,
          render: (x, y) => {
            const parts = [baseBox.render(x + (width - baseBox.width) / 2, y)];
            if (supBox) {
              parts.push(
                supBox.render(
                  x + (width - supBox.width) / 2,
                  y - baseBox.ascent - 3 - supBox.descent,
                ),
              );
            }
            if (subBox) {
              parts.push(
                subBox.render(
                  x + (width - subBox.width) / 2,
                  y + baseBox.descent + 3 + subBox.ascent,
                ),
              );
            }
            return parts.join('');
          },
        };
      }

      const scriptW = Math.max(subBox?.width ?? 0, supBox?.width ?? 0);
      const supShift = fontSize * 0.44;
      const subShift = fontSize * 0.26;
      const width = baseBox.width + scriptW + 1;
      const ascent = Math.max(baseBox.ascent, supBox ? supShift + supBox.ascent : 0);
      const descent = Math.max(baseBox.descent, subBox ? subShift + subBox.descent : 0);
      return {
        width,
        ascent,
        descent,
        render: (x, y) => {
          const sx = x + baseBox.width + 1;
          const parts = [baseBox.render(x, y)];
          if (supBox) parts.push(supBox.render(sx, y - supShift));
          if (subBox) parts.push(subBox.render(sx, y + subShift));
          return parts.join('');
        },
      };
    }

    case 'accent': {
      const bodyBox = layoutNode(node.body, fontSize, color);
      const accentH = fontSize * 0.36;
      return {
        width: bodyBox.width,
        ascent: bodyBox.ascent + accentH,
        descent: bodyBox.descent,
        render: (x, y) =>
          [
            bodyBox.render(x, y),
            `<text x="${(x + bodyBox.width / 2).toFixed(1)}" y="${(y - bodyBox.ascent - 1).toFixed(1)}" text-anchor="middle" font-family="Georgia, serif" font-size="${(fontSize * 0.72).toFixed(1)}" fill="${color}">${escapeXml(node.mark)}</text>`,
          ].join(''),
      };
    }

    case 'delim': {
      const bodyBox = layoutNode(node.body, fontSize, color);
      const totalH = bodyBox.ascent + bodyBox.descent;
      const delimSize = Math.max(fontSize, Math.min(totalH * 0.92, fontSize * 2.6));
      const lw = node.left ? measureTextWidth(node.left, delimSize) : 0;
      const rw = node.right ? measureTextWidth(node.right, delimSize) : 0;
      const width = lw + bodyBox.width + rw + 4;
      const ascent = Math.max(bodyBox.ascent, delimSize * 0.65);
      const descent = Math.max(bodyBox.descent, delimSize * 0.35);
      return {
        width,
        ascent,
        descent,
        render: (x, y) => {
          const centerY = y - (bodyBox.ascent - bodyBox.descent) / 2 + delimSize * 0.32;
          const parts: string[] = [];
          if (node.left) {
            parts.push(
              `<text x="${x.toFixed(1)}" y="${centerY.toFixed(1)}" font-family="Georgia, serif" font-size="${delimSize.toFixed(1)}" fill="${color}">${escapeXml(node.left)}</text>`,
            );
          }
          parts.push(bodyBox.render(x + lw + 2, y));
          if (node.right) {
            parts.push(
              `<text x="${(x + lw + 2 + bodyBox.width + 2).toFixed(1)}" y="${centerY.toFixed(1)}" font-family="Georgia, serif" font-size="${delimSize.toFixed(1)}" fill="${color}">${escapeXml(node.right)}</text>`,
            );
          }
          return parts.join('');
        },
      };
    }

    case 'matrix': {
      const cellSize = Math.max(11, fontSize * 0.88);
      const rowBoxes = node.rows.map((row) => row.map((cell) => layoutNode(cell, cellSize, color)));
      const colCount = Math.max(1, ...rowBoxes.map((r) => r.length));
      const colWidths = Array.from({ length: colCount }, (_, ci) =>
        Math.max(12, ...rowBoxes.map((r) => r[ci]?.width ?? 0)),
      );
      const rowHeights = rowBoxes.map((r) => ({
        ascent: Math.max(cellSize * 0.75, ...r.map((c) => c.ascent)),
        descent: Math.max(cellSize * 0.25, ...r.map((c) => c.descent)),
      }));
      const colGap = 14;
      const rowGap = 8;
      const innerW = colWidths.reduce((s, w) => s + w, 0) + colGap * Math.max(0, colCount - 1);
      const innerH =
        rowHeights.reduce((s, rh) => s + rh.ascent + rh.descent, 0) +
        rowGap * Math.max(0, rowHeights.length - 1);
      const bracketW = node.left || node.right ? 12 : 0;
      const lw = node.left ? bracketW : 0;
      const rw = node.right ? bracketW : 0;
      const width = lw + innerW + rw + 8;
      const halfH = innerH / 2 + 4;
      const midOffset = fontSize * 0.28;
      const ascent = halfH + midOffset;
      const descent = Math.max(fontSize * 0.3, halfH - midOffset);

      return {
        width,
        ascent,
        descent,
        render: (x, y) => {
          const topY = y - midOffset - innerH / 2;
          const botY = topY + innerH;
          const parts: string[] = [];
          const drawBracket = (bx: number, kind: string, isLeft: boolean) => {
            if (!kind) return;
            const s = isLeft ? 1 : -1;
            if (kind === '[') {
              parts.push(
                `<path d="M ${(bx + 7 * s).toFixed(1)} ${topY.toFixed(1)} L ${bx.toFixed(1)} ${topY.toFixed(1)} L ${bx.toFixed(1)} ${botY.toFixed(1)} L ${(bx + 7 * s).toFixed(1)} ${botY.toFixed(1)}" fill="none" stroke="${color}" stroke-width="1.4" />`,
              );
            } else if (kind === '|') {
              parts.push(
                `<line x1="${bx.toFixed(1)}" y1="${topY.toFixed(1)}" x2="${bx.toFixed(1)}" y2="${botY.toFixed(1)}" stroke="${color}" stroke-width="1.4" />`,
              );
            } else if (kind === '‖') {
              parts.push(
                `<line x1="${(bx - 1.5).toFixed(1)}" y1="${topY.toFixed(1)}" x2="${(bx - 1.5).toFixed(1)}" y2="${botY.toFixed(1)}" stroke="${color}" stroke-width="1.2" /><line x1="${(bx + 1.5).toFixed(1)}" y1="${topY.toFixed(1)}" x2="${(bx + 1.5).toFixed(1)}" y2="${botY.toFixed(1)}" stroke="${color}" stroke-width="1.2" />`,
              );
            } else if (kind === '{') {
              const midY = (topY + botY) / 2;
              parts.push(
                `<path d="M ${(bx + 7 * s).toFixed(1)} ${topY.toFixed(1)} Q ${(bx + 2 * s).toFixed(1)} ${topY.toFixed(1)} ${(bx + 2 * s).toFixed(1)} ${(midY - 4).toFixed(1)} Q ${(bx + 2 * s).toFixed(1)} ${midY.toFixed(1)} ${(bx - 2 * s).toFixed(1)} ${midY.toFixed(1)} Q ${(bx + 2 * s).toFixed(1)} ${midY.toFixed(1)} ${(bx + 2 * s).toFixed(1)} ${(midY + 4).toFixed(1)} L ${(bx + 2 * s).toFixed(1)} ${(botY - 4).toFixed(1)} Q ${(bx + 2 * s).toFixed(1)} ${botY.toFixed(1)} ${(bx + 7 * s).toFixed(1)} ${botY.toFixed(1)}" fill="none" stroke="${color}" stroke-width="1.4" />`,
              );
            } else {
              // '(' or ')'
              const ctrlX = bx - 5 * s;
              const endX = bx + 6 * s;
              parts.push(
                `<path d="M ${endX.toFixed(1)} ${topY.toFixed(1)} Q ${ctrlX.toFixed(1)} ${((topY + botY) / 2).toFixed(1)} ${endX.toFixed(1)} ${botY.toFixed(1)}" fill="none" stroke="${color}" stroke-width="1.4" />`,
              );
            }
          };

          if (node.left) drawBracket(x + 3, node.left, true);
          if (node.right) drawBracket(x + width - 3, node.right, false);

          let curY = topY;
          for (let ri = 0; ri < rowBoxes.length; ri += 1) {
            const rh = rowHeights[ri]!;
            const baseline = curY + rh.ascent;
            let curX = x + lw + 4;
            for (let ci = 0; ci < rowBoxes[ri]!.length; ci += 1) {
              const cell = rowBoxes[ri]![ci]!;
              const colW = colWidths[ci]!;
              parts.push(cell.render(curX + (colW - cell.width) / 2, baseline));
              curX += colW + colGap;
            }
            curY += rh.ascent + rh.descent + rowGap;
          }
          return parts.join('');
        },
      };
    }
  }
}

export interface RenderedLatexSvg {
  svg: string;
  width: number;
  height: number;
}

/** Render a LaTeX math expression into a clean, self-contained SVG string. */
export function renderLatexToSvg(
  source: string,
  options?: { fontSize?: number; color?: string; paddingX?: number; paddingY?: number },
): RenderedLatexSvg {
  const fontSize = options?.fontSize ?? 20;
  const color = options?.color ?? '#1f2328';
  const padX = options?.paddingX ?? 14;
  const padY = options?.paddingY ?? 10;
  const clean = source.trim();
  const ast = parseSequence({ src: clean, pos: 0 });
  const box = layoutNode(ast, fontSize, color);
  const width = Math.max(32, Math.ceil(box.width + padX * 2));
  const height = Math.max(28, Math.ceil(box.ascent + box.descent + padY * 2));
  const baselineY = padY + box.ascent;
  const body = box.render(padX, baselineY);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}">${body}</svg>`;
  return { svg, width, height };
}
