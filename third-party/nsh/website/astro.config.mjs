import { defineConfig } from 'astro/config';
import tailwindcss from '@tailwindcss/vite';
import pagefind from 'astro-pagefind';
import { rehypeHeadingIds, unified } from '@astrojs/markdown-remark';
import { remarkCallouts } from './src/lib/remark-callouts.js';
import { remarkCodeTabs } from './src/lib/remark-code-tabs.js';
import { remarkDemo } from './src/lib/remark-demo.js';
import { remarkDocLinks } from './src/lib/remark-doc-links.js';
import { remarkLocaleHeadingIds } from './src/lib/remark-locale-heading-ids.js';
import { remarkStripTitle } from './src/lib/remark-strip-title.js';
import { rehypeHeadingAnchors } from './src/lib/rehype-heading-anchors.js';
import { rehypeCjkPunctuation } from './src/lib/rehype-cjk-punctuation.js';
import { demoState } from './src/lib/demo.js';
import { shikiConfig } from './src/lib/markdown.js';
import { playDev } from './src/lib/play-dev.js';
import { galleryUiStyles } from './src/lib/gallery-ui-css.js';

const configuredBase = process.env.PUBLIC_SITE_BASE || '/';
const BASE = configuredBase === '/' ? '/' : `/${configuredBase.replace(/^\/+|\/+$/g, '')}/`;

export default defineConfig({
  site: 'https://nsh.dev',
  base: BASE,
  // `scripts/versions.js` writes each version into its place in one dist.
  outDir: process.env.SITE_OUT_DIR || './dist',
  output: 'static',
  trailingSlash: 'never',

  // The platform pages' former paths. Astro places each source below `base`
  // but writes the destination as given, so it gets the base too (a version
  // at /versions/<tag> would redirect into the root's version).
  redirects: Object.fromEntries(
    Object.entries({
      '/docs/embedding-ios': '/docs/ios',
      '/docs/embedding-android': '/docs/android',
      '/zh-CN/docs/embedding-ios': '/zh-CN/docs/ios',
      '/zh-CN/docs/embedding-android': '/zh-CN/docs/android',
    }).map(([from, to]) => [from, `${BASE.replace(/\/$/, '')}${to}`]),
  ),

  integrations: [pagefind()],

  markdown: {
    processor: unified({
      remarkPlugins: [
        remarkStripTitle,
        remarkLocaleHeadingIds,
        remarkCallouts,
        remarkCodeTabs,
        [remarkDocLinks, { base: BASE }],
        [remarkDemo, { base: BASE, state: demoState() }],
      ],
      rehypePlugins: [rehypeHeadingIds, rehypeHeadingAnchors, rehypeCjkPunctuation],
    }),
    shikiConfig,
    defaultHighlightLang: 'sh',
  },

  vite: {
    plugins: [galleryUiStyles(), tailwindcss(), playDev(BASE)],
    // The playground's editor (CodeMirror, about 500 kB) is one chunk,
    // loaded by that page only.
    build: {
      chunkSizeWarningLimit: 600,
      // Astro builds for `esnext`, so the CSS minifier had no browsers to
      // prefix for: it kept one of a hand-written `backdrop-filter` pair and
      // dropped the other, and Chrome and Firefox lost the nav's blur. With
      // Vite's own baseline it writes the prefixes Safari still needs.
      cssTarget: ['chrome111', 'edge111', 'firefox114', 'safari16.4'],
    },
  },
});
