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
 * ASF source-header audit.
 *
 * The audit asserts two properties of the tree it is pointed at, and nothing
 * else:
 *
 *   1. Every entry is classified exactly once — covered, excluded with a
 *      recorded reason, or an audit failure. Nothing is dropped from the tree
 *      under audit; the enumeration only decides which tree that is.
 *   2. In every covered file the ASF license text occurs exactly once, and
 *      that occurrence has accepted syntax at the top of the file.
 *
 * Both are properties of the artifact, stated without reference to what
 * `write` produces. That separation is the point: an audit defined as "starts
 * with the bytes this module emits" can only confirm its own writer, and will
 * accept a second header stacked on top of a first one it failed to recognize.
 *
 * So detection is deliberately loose and acceptance deliberately strict.
 * `countLicenseText` finds the license text through any comment syntax,
 * indentation, or line wrapping; acceptance preserves the license lines,
 * allowing only horizontal spacing differences inside an accepted syntax.
 * `write` inserts a header where there is none and refuses every other state,
 * because every other state is a decision a person has to make.
 *
 * See `.github/ASF_SOURCE_HEADERS.md` for the policy this file implements.
 */

import { execFileSync } from 'node:child_process';
import {
  existsSync,
  readFileSync,
  readdirSync,
  realpathSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { basename, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const defaultRepoRoot = resolve(import.meta.dirname, '..');
const maxCommandBuffer = 64 * 1024 * 1024;

/**
 * The header from https://www.apache.org/legal/src-headers.html, verbatim.
 * An empty string renders as a comment line with no trailing whitespace.
 */
export const licenseLines = [
  'Licensed to the Apache Software Foundation (ASF) under one',
  'or more contributor license agreements.  See the NOTICE file',
  'distributed with this work for additional information',
  'regarding copyright ownership.  The ASF licenses this file',
  'to you under the Apache License, Version 2.0 (the',
  '"License"); you may not use this file except in compliance',
  'with the License.  You may obtain a copy of the License at',
  '',
  '    http://www.apache.org/licenses/LICENSE-2.0',
  '',
  'Unless required by applicable law or agreed to in writing,',
  'software distributed under the License is distributed on an',
  '"AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY',
  'KIND, either express or implied.  See the License for the',
  'specific language governing permissions and limitations',
  'under the License.',
];

/**
 * Comment syntaxes the header is rendered into. `prefixPattern` matches the
 * lines that must stay first in the file — an interpreter shebang or an HTML
 * doctype — so the header goes directly below them instead of breaking them.
 */
const commentStyles = {
  block: { open: '/*', line: ' *', close: ' */', prefixPattern: /^#![^\n]*\n/ },
  slash: { linePrefix: '//' },
  dash: { linePrefix: '--' },
  hash: { linePrefix: '#', prefixPattern: /^#![^\n]*\n/ },
  // A doctype must open an HTML file, and YAML front matter must open a
  // Markdown file, so the header follows either one.
  html: {
    open: '<!--',
    line: ' ',
    close: '-->',
    prefixPattern: /^(?:<!doctype html>\n|---\n[\s\S]*?\n---\n)/i,
  },
  // An Astro component opens with its frontmatter fence, and the header is the
  // first thing inside it.
  astro: { open: '/*', line: ' *', close: ' */', prefixPattern: /^---\n/ },
};

/**
 * File extensions covered by the header policy, and the comment syntax used
 * for each, in writer preference order. A covered file must carry the header.
 */
const coveredExtensions = new Map([
  ['.astro', ['astro']],
  ['.cjs', ['block']],
  ['.css', ['block']],
  ['.ftl', ['hash']],
  ['.html', ['html']],
  ['.js', ['block']],
  ['.jsonc', ['slash']],
  ['.md', ['html']],
  ['.m', ['block']],
  ['.mjs', ['block']],
  ['.mts', ['block']],
  ['.nsh', ['hash']],
  ['.ps1', ['hash']],
  ['.py', ['hash']],
  ['.rc', ['block']],
  ['.rs', ['block']],
  ['.sh', ['hash']],
  ['.sql', ['block', 'dash']],
  ['.svg', ['html']],
  ['.swift', ['block']],
  ['.toml', ['hash']],
  ['.ts', ['block']],
  ['.tsx', ['block']],
  ['.yaml', ['hash']],
  ['.yml', ['hash']],
]);

/** Covered files whose name carries no extension. */
const coveredNames = new Map([
  ['Dockerfile', ['hash']],
  ['pre-commit', ['hash']],
  ['justfile', ['hash']],
]);

const startsWith = (prefix) => (path) => path === prefix || path.startsWith(`${prefix}/`);
const hasExtension =
  (...extensions) =>
  (path) =>
    extensions.some((extension) => path.endsWith(extension));
const isOneOf = (...paths) => {
  const set = new Set(paths);
  return (path) => set.has(path);
};
const isNamed = (...names) => {
  const set = new Set(names);
  return (path) => set.has(basename(path));
};
const isUnder =
  (prefix, ...extensions) =>
  (path) =>
    startsWith(prefix)(path) && hasExtension(...extensions)(path);

// Finite reviewed upstream files, not a blanket third-party directory exemption.
// New Maka-only source files still require ASF headers.
const upstreamFiles = new Set(
  [
    'async-io',
    'gix-index',
    'gix-discover',
    'reqwest',
    'image-webp',
    'termina',
    'nsh',
    'nsh-system-controls',
    'playwright',
  ].flatMap((project) =>
    Object.keys(
      JSON.parse(
        readFileSync(join(defaultRepoRoot, `third-party/${project}/upstream.json`), 'utf8'),
      ).files,
    ).map((path) => `third-party/${project}/${path}`),
  ),
);

/**
 * The reviewed exclusion list. Order matters only for reporting: a file is
 * attributed to the first rule that matches it.
 *
 * A rule either names the files it excludes or states a structural property
 * that holds for anything it matches. A bare directory prefix does neither: it
 * silently lends its justification to whatever is added to that directory
 * next, which is the failure this audit exists to prevent.
 *
 * There is deliberately no rule for paths `.gitattributes` keeps out of the
 * archive. Restating that here would put the same fact in two places and let
 * the copy answer for the original — an extracted candidate that somehow
 * contained such a path would be excused by the very reason that says it
 * cannot be there. `listCheckoutFiles` asks Git instead.
 */
export const exclusionRules = [
  {
    id: 'network-test-certificates',
    justification:
      'Generated PEM certificates and a public test-only key for loopback TLS acceptance. Their format is consumed directly by TLS parsers; provenance and regeneration guidance live in the adjacent README.md.',
    matches: isOneOf(
      'platform/network/tests/integration/fixtures/ca.pem',
      'platform/network/tests/integration/fixtures/localhost.pem',
      'platform/network/tests/integration/fixtures/localhost.key',
    ),
  },
  {
    id: 'asf-release-documents',
    justification:
      'These files are the license, notice, and incubation disclosure themselves. ASF policy fixes their contents, so a header inside them would be circular.',
    matches: isOneOf('DISCLAIMER', 'LICENSE', 'NOTICE'),
  },
  {
    id: 'third-party-license-texts',
    justification:
      'Third-party license and notice texts redistributed with the product. An ASF header on any of them would assert ASF provenance over content ASF does not own. The upstream texts additionally have to stay byte-identical to what their projects published. Some aggregated notices are generator output that a hand-written header would not survive.',
    matches: (path) =>
      isOneOf(
        'products/maka/cli/DEPENDENCIES.rust.tsv',
        'platform/computer-use/THIRD_PARTY_NOTICES',
        'products/maka/cli/THIRD_PARTY_NOTICES.txt',
        'third-party/nsh/website/src/lib/nsmetry/LICENSE',
      )(path) || path.startsWith('scripts/rust/licenses/'),
  },
  {
    id: 'third-party-source',
    justification:
      'Work of third parties kept under its own license, including files Maka adapted from an upstream project and therefore does not wholly own. ASF policy treats the non-Maka portion of a mixed-origin file as third-party work, so Maka may not assert a whole-file ASF header over one; whether a heavily modified file should instead carry a combined header is a PPMC decision, not a mechanical sweep. Their attribution belongs to LICENSE and the NOTICE audit, not to this gate.',
    matches: (path) =>
      isOneOf(
        'products/maka/workbench/app/Icon.tsx',
        'products/maka/workbench/app/lucide.ts',
        'products/maka/workbench/app/materialSymbols.ts',
        'products/maka/workbench/app/pierreIcons.js',
        'products/maka/workbench/scripts/lucide.py',
        // OpenCode MIT adaptation; exact origin and full MIT text in LICENSE / docs/code-origin-audit.md.
        'plugins/agent/model/src/adapters/error/overflow.rs',
        // Codex Apache-2.0 adaptations; exact origins and modifications in SOURCE.md / README.md / LICENSE.
        'plugins/workspace/workspace-files/patch/src/lib.rs',
        'plugins/workspace/workspace-files/patch/src/parser.rs',
        'plugins/workspace/workspace-files/patch/src/seek_sequence.rs',
        'plugins/workspace/workspace-files/patch/src/text_file.rs',
        'plugins/workspace/workspace-files/patch/src/update.rs',
        'platform/sandbox/src/seatbelt/base.sbpl',
        'platform/sandbox/src/seatbelt/network.sbpl',
        'platform/sandbox/src/windows/mxc.rs',
        'platform/sandbox/src/windows/mxc/availability.rs',
        'platform/sandbox/src/windows/mxc/policy.rs',
      )(path) ||
      upstreamFiles.has(path) ||
      isUnder('patches', '.patch')(path),
  },
  {
    id: 'generated-files',
    justification:
      'Mechanically derived from a generator in this repository. A hand-written header would be reverted by the next regeneration; the generators themselves carry the header.',
    matches: isOneOf('Cargo.lock', 'third-party/termina/Cargo.lock'),
  },
  {
    id: 'verbatim-runtime-payloads',
    justification:
      'Bundled skills and runtime API documentation are embedded verbatim and delivered to the model as instructions or tool output. Skill bytes also participate in catalog and installation digests. A header would become agent prompt text and change those digests. Each payload is listed, so new content is reviewed rather than inheriting this reason from its directory.',
    matches: isOneOf(
      'platform/computer-use/skills/maka-cua/SKILL.md',
      'platform/computer-use/locales/docs/api.en.md',
      'platform/computer-use/locales/docs/api.zh-CN.md',
      'platform/computer-use/locales/docs/api.zh-TW.md',
      'platform/computer-use/locales/docs/api.zh-HK.md',
      'platform/computer-use/locales/docs/api.ja.md',
      'platform/computer-use/locales/docs/api.ko.md',
      'platform/computer-use/locales/docs/api.es.md',
      'platform/computer-use/locales/docs/api.fr.md',
      'platform/computer-use/locales/docs/api.de.md',
      'platform/computer-use/locales/docs/api.pt-BR.md',
      'platform/computer-use/locales/docs/api.ru.md',
      'platform/computer-use/locales/docs/api.it.md',
      'plugins/agent/native/src/owner/memory/extraction-relations.md',
      'plugins/agent/native/src/owner/memory/resolution-prompt.md',
      'plugins/agent/tools/src/cell/python.md',
      'skills/maka-generative-ui/SKILL.md',
      'skills/maka-generative-ui/references/charts-and-overlays.md',
      'skills/maka-generative-ui/references/forms-and-actions.md',
      'skills/maka-generative-ui/references/layout-and-data.md',
      'skills/maka-plugin-authoring/SKILL.md',
      'skills/maka-plugin-authoring/references/api-map.md',
      'skills/maka-plugin-authoring/references/models-and-execution.md',
      'skills/maka-plugin-authoring/references/native-rust.md',
      'skills/maka-plugin-authoring/references/product-sources.md',
      'skills/maka-plugin-authoring/references/quickstart.md',
      'skills/maka-plugin-authoring/references/runtime-ui.md',
      'skills/maka-plugin-authoring/references/state-and-authority.md',
      'skills/maka-plugin-authoring/references/testing-and-shipping.md',
      'skills/maka-plugin-authoring/references/tools-and-input.md',
      'skills/maka-plugin-authoring/references/ui-plugins.md',
      'skills/maka-theme/SKILL.md',
    ),
  },
  {
    id: 'verbatim-github-templates',
    justification:
      'GitHub copies this file into every new pull request description. A header here would be republished into unrelated prose instead of licensing a source file.',
    matches: isOneOf('.github/pull_request_template.md'),
  },
  {
    id: 'no-comment-syntax',
    justification:
      'The format has no comment syntax, so a header could only be added by corrupting the file for its parser.',
    matches: hasExtension('.csv', '.json', '.jsonl', '.paths'),
  },
  {
    id: 'binary-files',
    justification:
      'Binary image and database content. There is no text position in these formats where a header could be added without corrupting the file.',
    matches: hasExtension('.ico', '.png', '.sqlite'),
  },
  {
    id: 'binary-compression-dictionaries',
    justification:
      'Static schema-only zstd compression dictionary embedded via include_bytes!. Binary dictionary bytes carry no comment position, and modifying them breaks decoding of encoding = 3 rows.',
    matches: isOneOf('platform/event-log/src/content/dict_v1.bin'),
  },
  {
    id: 'no-creative-content',
    justification:
      'Version-control metadata and platform manifests whose content is a list of names or required platform keys. Apache RAT excludes the same kind of file by default.',
    matches: (path) =>
      isNamed('.gitignore')(path) ||
      isOneOf('.git-blame-ignore-revs', '.gitattributes', '.mailmap')(path),
  },
  {
    id: 'website-machine-readable-entry-points',
    justification:
      'Published robots, sitemap, and llms entry points are protocol payloads kept intentionally minimal for crawlers and automated readers; adding an in-band source header would add non-index content to those public files.',
    matches: isOneOf(
      'website/public/llms.txt',
      'website/public/robots.txt',
      'website/public/sitemap.xml',
    ),
  },
];

/**
 * In-band claims that a file carries someone else's work. This gate cannot
 * determine provenance — that is a fact about people, not a property of a path
 * — but it can refuse to let an unreviewed claim through. A covered file that
 * announces a foreign origin must appear in `reviewedProvenance` with the
 * decision that nonetheless put an ASF header on it.
 *
 * The markers are deliberately narrow. Measured over the whole tree, an SPDX
 * identifier, an explicit copyright line, and `Adapted from` hit three files
 * between them; `derived from` hits seventy, and an upstream project name like
 * `opencode` hits forty-five because Maka supports it as a provider. A net
 * that noisy gets answered with a list of paths added to quiet it, which is
 * the failure this rule exists to avoid.
 *
 * This is a net, not a proof. It catches a file that states its origin; it
 * cannot catch prose that merely alludes to one, and `edit-replace.ts` — which
 * says it "matches opencode's replacers" — is invisible to it.
 */
const provenanceMarkers = [
  /\bSPDX-License-Identifier\b/,
  /\bCopyright\s+(?:\(c\)|©|\d{4})/i,
  /\bAdapted from\b/i,
];

/**
 * Covered files whose provenance markers have been reviewed, with the reason
 * they may carry the ASF header anyway.
 */
const reviewedProvenance = new Map([
  [
    'docs/code-origin-audit.md',
    'Maka-authored source record quotes the attributed OpenCode copyright; the upstream MIT license is preserved in LICENSE.',
  ],
  [
    'plugins/workspace/workspace-files/patch/SOURCE.md',
    'Maka-authored adaptation record quoting the attributed upstream copyright.',
  ],
  [
    'platform/sandbox/README.md',
    'Maka-authored sandbox documentation records attributed Codex source provenance.',
  ],
  [
    'platform/sandbox/README.zh-CN.md',
    'Maka-authored sandbox documentation records attributed Codex source provenance.',
  ],
  [
    'products/maka/workbench/scripts/pierre-icons.mjs',
    'Maka-authored generator script that emits the upstream Pierre MIT attribution header into app/pierreIcons.js.',
  ],
  ['website/src/copy/en.ts', 'Website footer copy includes the ASF copyright statement.'],
  ['website/src/copy/zh-CN.ts', 'Website footer copy includes the ASF copyright statement.'],
  ['website/test/site.test.mjs', 'Checks the ASF copyright statement in the built website.'],
  ['.github/ASF_SOURCE_HEADERS.md', 'Documents the provenance marker policy.'],
  ['scripts/asf-license-headers.mjs', 'Defines provenance markers and their interpretation.'],
  ['scripts/asf-license-headers.test.mjs', 'Synthetic fixtures exercise provenance detection.'],
]);

/**
 * Covered files that carry the license text as data as well as in their own
 * header, so "exactly once" does not apply to them.
 */
const licenseTextAsData = new Map([
  [
    'scripts/asf-license-headers.mjs',
    'Defines `licenseLines`, the header text this policy renders.',
  ],
]);

export function renderHeader(styleName) {
  const style = commentStyles[styleName];
  if (!style) throw new Error(`Unknown comment style: ${styleName}`);
  if (style.linePrefix) {
    const body = licenseLines
      .map((text) => (text ? `${style.linePrefix} ${text}` : style.linePrefix))
      .join('\n');
    return `${body}\n`;
  }
  const body = licenseLines
    .map((text) => (text ? `${style.line} ${text}` : style.line.trimEnd()))
    .join('\n');
  return `${style.open}\n${body}\n${style.close}\n`;
}

export function commentStylesFor(path) {
  const name = basename(path);
  if (coveredNames.has(name)) return coveredNames.get(name);
  const extension = name.includes('.') ? name.slice(name.lastIndexOf('.')) : '';
  return coveredExtensions.get(extension);
}

/**
 * Classification does not depend on which tree is being audited. A rule that
 * held in one and not the other would be a rule whose reason is really about
 * membership in the release, and membership is decided by the enumeration.
 */
export function classifyPath(path) {
  const rule = exclusionRules.find((candidate) => candidate.matches(path));
  if (rule) return { rule: rule.id, status: 'excluded' };
  const styles = commentStylesFor(path);
  if (styles) return { status: 'covered', styles };
  return { status: 'unclassified' };
}

/** Accepted syntax at the top, with unchanged license lines apart from horizontal spacing. */
export function findHeaderOffset(contents, styleNames) {
  const normalize = (line) => line.replace(/^[ \t]+|[ \t]+$/g, '').replace(/[ \t]+/g, ' ');
  for (const styleName of styleNames) {
    const style = commentStyles[styleName];
    const prefix = style.prefixPattern?.exec(contents)?.[0] ?? '';
    const bodyStart = style.open ? 1 : 0;
    const lineCount = licenseLines.length + (style.open ? 2 : 0);
    const lines = contents.slice(prefix.length).split('\n', lineCount + 1);
    if (lines.length <= lineCount) continue;
    if (style.open && (lines[0] !== style.open || lines[lineCount - 1] !== style.close)) continue;
    const marker = style.linePrefix ?? style.line;
    if (
      licenseLines.every((expected, index) => {
        const line = lines[bodyStart + index];
        const body = line.startsWith(marker)
          ? line.slice(marker.length)
          : marker.trim() === '' && line === ''
            ? ''
            : undefined;
        return body !== undefined && normalize(body) === normalize(expected);
      })
    )
      return prefix.length;
  }
  return -1;
}

export function hasHeader(contents, styleNames) {
  return findHeaderOffset(contents, styleNames) >= 0;
}

/** The opening line of the ASF header, which every rendering of it contains. */
const licenseMarker = licenseLines[0];

/**
 * Detection, loosely: comment punctuation and line wrapping flattened away, so
 * the license text is found whatever syntax it was written in — a `//` header,
 * a JSDoc block, `#`, SQL `--`, an HTML comment, an `https` variant of
 * the URL, or a rewrapped paragraph.
 */
export function countLicenseText(contents) {
  const flattened = contents.replace(/[*#/-]/g, ' ').replace(/\s+/g, ' ');
  let count = 0;
  let index = flattened.indexOf(licenseMarker);
  while (index >= 0) {
    count += 1;
    index = flattened.indexOf(licenseMarker, index + licenseMarker.length);
  }
  return count;
}

/**
 * How a covered file stands against property 2. Only `absent` is safe for a
 * program to act on; every other state is one a person has to resolve.
 */
export function classifyHeader(contents, styleNames, { textAsData = false } = {}) {
  const occurrences = countLicenseText(contents);
  if (occurrences === 0) return 'absent';
  if (occurrences > 1 && !textAsData) return 'duplicated';
  return hasHeader(contents, styleNames) ? 'canonical' : 'unrecognized';
}

export class HeaderNotWritableError extends Error {
  constructor(status) {
    super(
      status === 'duplicated'
        ? 'the file already contains the ASF license text more than once; remove the extra copy by hand'
        : 'the file already carries the ASF license text in a form this policy does not recognize; reconcile it by hand',
    );
    this.name = 'HeaderNotWritableError';
    this.status = status;
  }
}

/**
 * Inserts the header, and only ever that. A file that already carries the
 * license text in some other shape is left alone and reported, because
 * rewriting it would mean deciding what someone else's rendering meant.
 */
export function applyHeader(contents, styleNames, options) {
  const status = classifyHeader(contents, styleNames, options);
  if (status === 'canonical') return contents;
  if (status !== 'absent') throw new HeaderNotWritableError(status);
  const styleName = styleNames[0];
  const style = commentStyles[styleName];
  const prefix = style.prefixPattern?.exec(contents)?.[0] ?? '';
  const rest = contents.slice(prefix.length);
  const separator = rest.trimStart() === '' ? '' : '\n';
  return `${prefix}${renderHeader(styleName)}${separator}${rest.replace(/^\n+/, '')}`;
}

/**
 * The paths `git archive` prunes from the source release, asked of Git rather
 * than restated here. `export-ignore` on a directory prunes the whole subtree,
 * but `git check-attr` reports one path at a time and does not inherit, so
 * every ancestor is queried too — `.claude` carries the attribute while
 * `.claude/launch.json` reports `unspecified`.
 */
function exportIgnoredPaths(root, paths) {
  const candidates = new Set();
  for (const path of paths) {
    const segments = path.split('/');
    for (let index = 1; index <= segments.length; index += 1) {
      candidates.add(segments.slice(0, index).join('/'));
    }
  }
  const queried = [...candidates].sort();
  if (queried.length === 0) return new Set();
  const report = execFileSync('git', ['check-attr', '-z', '--stdin', 'export-ignore'], {
    cwd: root,
    encoding: 'utf8',
    input: `${queried.join('\0')}\0`,
    maxBuffer: maxCommandBuffer,
  }).split('\0');
  const ignored = new Set();
  // Each record is path, attribute, value.
  for (let index = 0; index + 2 < report.length; index += 3) {
    if (report[index + 2] === 'set') ignored.add(report[index]);
  }
  return ignored;
}

/**
 * The files a source release would carry: tracked files plus untracked files
 * Git would not ignore, minus what `export-ignore` prunes from the archive. A
 * new file is therefore audited before it is ever staged, while ignored local
 * scratch files stay out of the gate entirely.
 *
 * Subtracting here is not the enumeration excusing itself — it is what decides
 * which artifact the checkout stands in for. Nothing is subtracted from the
 * archive, where the artifact is already fixed.
 */
function listCheckoutFiles(root) {
  const names = execFileSync(
    'git',
    ['ls-files', '-z', '--cached', '--others', '--exclude-standard'],
    { cwd: root, encoding: 'utf8', maxBuffer: maxCommandBuffer },
  )
    .split('\0')
    .filter(Boolean);
  const deleted = new Set(
    execFileSync('git', ['ls-files', '-z', '--deleted'], {
      cwd: root,
      encoding: 'utf8',
      maxBuffer: maxCommandBuffer,
    }).split('\0'),
  );
  const unique = [...new Set(names)].filter((path) => !deleted.has(path)).sort();
  const ignored = exportIgnoredPaths(root, unique);
  const released = unique.filter((path) =>
    path
      .split('/')
      .every((_, index, segments) => !ignored.has(segments.slice(0, index + 1).join('/'))),
  );
  return { files: released, irregular: [] };
}

/**
 * Every entry on disk, with nothing skipped by name. An extracted candidate
 * that contains a build directory is not a tree to audit around: the files in
 * it are unclassified and the gate says so. An entry that is neither a
 * directory nor a regular file is reported rather than passed over, because
 * silently dropping entries is how an audit comes to describe a smaller tree
 * than the one being released.
 */
function listArchiveFiles(root) {
  const files = [];
  const irregular = [];
  const walk = (directory) => {
    const entries = readdirSync(directory, { withFileTypes: true }).sort((left, right) =>
      left.name < right.name ? -1 : 1,
    );
    for (const entry of entries) {
      const absolutePath = join(directory, entry.name);
      const path = relative(root, absolutePath).split(sep).join('/');
      if (entry.isDirectory()) {
        walk(absolutePath);
        continue;
      }
      if (entry.isFile()) files.push(path);
      else irregular.push(path);
    }
  };
  walk(root);
  return { files, irregular };
}

/**
 * A checkout is audited through Git so that ignored local scratch files cannot
 * fail the gate. An extracted archive has no index, so every entry on disk is
 * audited.
 */
export function listSourceFiles(root) {
  if (existsSync(join(root, '.git'))) {
    return { ...listCheckoutFiles(root), mode: 'checkout' };
  }
  return { ...listArchiveFiles(root), mode: 'archive' };
}

export function auditSourceFiles({ files, irregular = [], mode }) {
  const excludedByRule = new Map();
  const unclassified = [];
  let covered = 0;

  for (const path of files) {
    const classification = classifyPath(path);
    if (classification.status === 'unclassified') {
      unclassified.push(path);
      continue;
    }
    if (classification.status === 'excluded') {
      const paths = excludedByRule.get(classification.rule) ?? [];
      paths.push(path);
      excludedByRule.set(classification.rule, paths);
      continue;
    }
    covered += 1;
  }

  const staleRules =
    mode === 'checkout'
      ? exclusionRules.filter((rule) => !excludedByRule.has(rule.id)).map((rule) => rule.id)
      : [];

  return {
    covered,
    duplicated: [],
    excludedByRule,
    irregular: [...irregular],
    missing: [],
    staleRules,
    unclassified,
    unrecognized: [],
    unreviewedProvenance: [],
  };
}

export function auditTree({ root = defaultRepoRoot } = {}) {
  const listing = listSourceFiles(root);
  const result = auditSourceFiles(listing);
  for (const path of listing.files) {
    const classification = classifyPath(path);
    if (classification.status !== 'covered') continue;
    const contents = readFileSync(join(root, path), 'utf8');
    const status = classifyHeader(contents, classification.styles, {
      textAsData: licenseTextAsData.has(path),
    });
    if (status === 'absent') result.missing.push(path);
    else if (status === 'duplicated') result.duplicated.push(path);
    else if (status === 'unrecognized') result.unrecognized.push(path);
    if (
      !reviewedProvenance.has(path) &&
      provenanceMarkers.some((marker) => marker.test(contents))
    ) {
      result.unreviewedProvenance.push(path);
    }
  }
  return { ...result, mode: listing.mode, root };
}

export function auditStaged({ root = defaultRepoRoot } = {}) {
  const output = execFileSync('git', ['diff', '--cached', '--name-only', '--diff-filter=A', '-z'], {
    cwd: root,
    encoding: 'utf8',
    maxBuffer: maxCommandBuffer,
  });
  const files = output.split('\0').filter(Boolean);
  const result = auditSourceFiles({ files, mode: 'staged' });
  for (const path of files) {
    const classification = classifyPath(path);
    if (classification.status !== 'covered') continue;
    const contents = execFileSync('git', ['show', `:${path}`], {
      cwd: root,
      encoding: 'utf8',
      maxBuffer: maxCommandBuffer,
    });
    const status = classifyHeader(contents, classification.styles, {
      textAsData: licenseTextAsData.has(path),
    });
    if (status === 'absent') result.missing.push(path);
    else if (status === 'duplicated') result.duplicated.push(path);
    else if (status === 'unrecognized') result.unrecognized.push(path);
    if (
      !reviewedProvenance.has(path) &&
      provenanceMarkers.some((marker) => marker.test(contents))
    ) {
      result.unreviewedProvenance.push(path);
    }
  }
  return { ...result, mode: 'staged', root };
}

export function writeHeaders({ root = defaultRepoRoot } = {}) {
  const { files } = listSourceFiles(root);
  const changed = [];
  for (const path of files) {
    const classification = classifyPath(path);
    if (classification.status !== 'covered') continue;
    const absolutePath = join(root, path);
    const contents = readFileSync(absolutePath, 'utf8');
    let updated;
    try {
      updated = applyHeader(contents, classification.styles, {
        textAsData: licenseTextAsData.has(path),
      });
    } catch (error) {
      if (error instanceof HeaderNotWritableError) throw new Error(`${path}: ${error.message}`);
      throw error;
    }
    if (updated === contents) continue;
    writeFileSync(absolutePath, updated);
    changed.push(path);
  }
  return changed;
}

function reportExclusions(result) {
  console.log('Reviewed exclusions:');
  for (const rule of exclusionRules) {
    const paths = result.excludedByRule.get(rule.id) ?? [];
    console.log(`  ${rule.id}: ${paths.length} file(s)`);
    console.log(`    ${rule.justification}`);
    for (const path of paths) console.log(`      ${path}`);
  }
}

function runCheck({ report, root, staged = false }) {
  const result = staged ? auditStaged({ root }) : auditTree({ root });
  const excluded = [...result.excludedByRule.values()].reduce(
    (total, paths) => total + paths.length,
    0,
  );
  console.log(
    `Audited ${result.covered} covered and ${excluded} excluded file(s) in ${result.mode} mode at ${result.root}`,
  );
  if (report) reportExclusions(result);

  const failures = [
    [
      result.unclassified,
      'match no header rule and no reviewed exclusion. Cover the file type, or record an exclusion with its justification in scripts/asf-license-headers.mjs',
    ],
    [
      result.irregular,
      'are neither a directory nor a regular file. A source release carries files; remove them or classify what they are',
    ],
    [
      result.duplicated,
      'contain the ASF license text more than once. Remove the extra copy by hand',
    ],
    [
      result.unrecognized,
      'carry the ASF license text in a form this policy does not recognize. Reconcile each one by hand rather than adding a second header',
    ],
    [
      result.unreviewedProvenance,
      'claim a third-party origin — an SPDX identifier, a foreign copyright line, or an adaptation notice — while carrying an ASF header. Record the decision in `reviewedProvenance`, or exclude the file as third-party source',
    ],
    [
      result.missing,
      'are missing the ASF license header. Run `node scripts/asf-license-headers.mjs write`',
    ],
  ];

  let failed = false;
  for (const [paths, explanation] of failures) {
    if (paths.length === 0) continue;
    failed = true;
    console.error(`\n${paths.length} file(s) ${explanation}:`);
    for (const path of paths) console.error(`  ${path}`);
  }
  if (result.staleRules.length > 0) {
    failed = true;
    console.error(
      `\n${result.staleRules.length} exclusion rule(s) match nothing and should be removed: ${result.staleRules.join(', ')}`,
    );
  }
  if (failed) process.exitCode = 1;
  else console.log('Every source file carries the ASF header or a reviewed exclusion.');
}

function parseCommandLine(arguments_) {
  const [command, ...tokens] = arguments_;
  let report = false;
  let root = defaultRepoRoot;
  for (let index = 0; index < tokens.length; index += 1) {
    const token = tokens[index];
    if (token === '--report') {
      report = true;
      continue;
    }
    if (token === '--root') {
      const value = tokens[index + 1];
      if (!value || value.startsWith('--')) throw new Error('Missing value for --root');
      root = resolve(value);
      index += 1;
      continue;
    }
    throw new Error(`Unexpected argument: ${token}`);
  }
  return { command, report, root };
}

function main() {
  const { command, report, root } = parseCommandLine(process.argv.slice(2));
  if (!statSync(root).isDirectory()) throw new Error(`Not a directory: ${root}`);
  if (command === 'check') {
    runCheck({ report, root });
    return;
  }
  if (command === 'check-staged') {
    runCheck({ report, root, staged: true });
    return;
  }
  if (command === 'write') {
    const changed = writeHeaders({ root });
    console.log(`Added the ASF header to ${changed.length} file(s)`);
    for (const path of changed) console.log(`  ${path}`);
    return;
  }
  throw new Error('Usage: asf-license-headers.mjs <check|write> [--root <dir>] [--report]');
}

if (
  process.argv[1] &&
  realpathSync(fileURLToPath(import.meta.url)) === realpathSync(process.argv[1])
) {
  try {
    main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : error);
    process.exitCode = 1;
  }
}
