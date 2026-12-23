import type { Lang } from './site';

export type SectionId = 'docs' | 'elements' | 'modules';

export interface Section {
  id: SectionId;
  label: Record<Lang, string>;
  blurb: Record<Lang, string>;
}

/** The three content sections, in navigation order. Their directories are `website/<id>`. */
export const SECTIONS: Section[] = [
  {
    id: 'docs',
    label: { en: 'Docs', 'zh-CN': '文档' },
    blurb: {
      en: 'Install the toolchain, write a first app, and learn how state, layout, styles and navigation work.',
      'zh-CN': '安装工具链、编写第一个应用，了解状态、布局、样式与导航的工作方式。',
    },
  },
  {
    id: 'elements',
    label: { en: 'Elements', 'zh-CN': '元素' },
    blurb: {
      en: 'The primitives every UI is built from — View, Text, Image, scroll views, lists — and the base components of nsh/base, in Rust and TSX.',
      'zh-CN': '构成所有界面的原语——View、Text、Image、滚动视图、列表——以及 nsh/base 的基础组件，均附 Rust 与 TSX 示例。',
    },
  },
  {
    id: 'modules',
    label: { en: 'API', 'zh-CN': 'API' },
    blurb: {
      en: 'The modules apps import: nsh, nsh/base, navigation, storage, the platform modules and the global APIs.',
      'zh-CN': '应用导入的模块：nsh、nsh/base、导航、存储、平台模块与全局 API。',
    },
  },
];

/**
 * Sidebar and `/llms.txt` groups, keyed by the `group` frontmatter field.
 *
 * Groups appear in this exact order so `docs` follows a learning path
 * (onboarding -> UI foundations -> interaction & data -> Rust/native ->
 * platforms -> publishing -> delivery/security -> tools/internals) and
 * `elements` lists primitives before `nsh/base` components.
 *
 * Keep all released group keys here so versioned builds (`scripts/versions.js`)
 * continue grouping historical release snapshots cleanly.
 */
export const GROUPS: Record<string, Record<Lang, string>> = {
  start: { en: 'Start here', 'zh-CN': '入门' },
  ui: { en: 'Building UI', 'zh-CN': '构建界面' },
  interaction: { en: 'Interaction and data', 'zh-CN': '交互与数据' },
  rust: { en: 'Rust and native extensions', 'zh-CN': 'Rust 与原生扩展' },
  platforms: { en: 'Platforms', 'zh-CN': '平台' },
  publishing: { en: 'Publishing', 'zh-CN': '发布' },
  delivery: { en: 'Delivery and security', 'zh-CN': '下发与安全' },
  tools: { en: 'Tools and internals', 'zh-CN': '工具与原理' },
  // Elements: the primitives of `nsh`, then the base components of `nsh/base`.
  primitives: { en: 'Primitives', 'zh-CN': '原语' },
  base: { en: 'Base', 'zh-CN': 'Base' },
};

export const DOCS_GROUPS = [
  'start',
  'ui',
  'interaction',
  'rust',
  'platforms',
  'publishing',
  'delivery',
  'tools',
] as const;

export const ELEMENT_GROUPS = ['primitives', 'base'] as const;

const GROUP_ORDER = Object.keys(GROUPS);

/** Sort rank for a sidebar group key; ungrouped or unknown keys sort last. */
export function groupRank(group?: string): number {
  if (!group) return GROUP_ORDER.length;
  const idx = GROUP_ORDER.indexOf(group);
  return idx === -1 ? GROUP_ORDER.length : idx;
}

export interface SortableEntry {
  slug: string;
  group?: string;
  order?: number;
  title: string;
}

/**
 * Compare two pages within the same section for sidebar, pager, and `/llms.txt` order.
 * `index` always leads; then group rank (when pages carry a `group`), then `order`, then title.
 */
export function compareSectionEntries(a: SortableEntry, b: SortableEntry): number {
  if (a.slug === 'index' || b.slug === 'index') return a.slug === 'index' ? -1 : 1;
  return (
    groupRank(a.group) - groupRank(b.group) ||
    (a.order ?? 999) - (b.order ?? 999) ||
    a.title.localeCompare(b.title, 'en', { sensitivity: 'base' })
  );
}

export interface LlmsPageEntry {
  section: SectionId;
  slug: string;
  title: string;
  description: string;
  group?: string;
  href: string;
}

/**
 * Format `/llms.txt` using the same section and sidebar-group taxonomy humans see,
 * with English sections first and `zh-CN` separated cleanly underneath.
 */
export function formatLlmsIndex(
  header: string,
  siteUrl: string,
  pagesByLang: Record<Lang, LlmsPageEntry[]>,
): string {
  const parts = [header];

  for (const lang of ['en', 'zh-CN'] as Lang[]) {
    const all = pagesByLang[lang] ?? [];
    for (const section of SECTIONS) {
      const list = all.filter((page) => page.section === section.id);
      if (list.length === 0) continue;

      const sectionHeading = lang === 'en' ? section.label.en : `${section.label['zh-CN']}（中文）`;
      const hasKnownGroups = list.some((page) => page.group && GROUPS[page.group]);

      if (!hasKnownGroups) {
        parts.push(
          `## ${sectionHeading}\n\n${list
            .map((p) => `- [${p.title}](${siteUrl}${p.href}.md): ${p.description}`)
            .join('\n')}\n`,
        );
        continue;
      }

      // Emit contiguous runs by group key (preserving section order; ungrouped
      // pages such as `elements/index.md` sit under the section heading itself).
      const runs: Array<{ group?: string; items: LlmsPageEntry[] }> = [];
      for (const page of list) {
        const key = page.group && GROUPS[page.group] ? page.group : undefined;
        const last = runs[runs.length - 1];
        if (last && last.group === key) last.items.push(page);
        else runs.push({ group: key, items: [page] });
      }

      for (const run of runs) {
        const heading = run.group
          ? `${sectionHeading} — ${GROUPS[run.group][lang]}`
          : sectionHeading;
        parts.push(
          `## ${heading}\n\n${run.items
            .map((p) => `- [${p.title}](${siteUrl}${p.href}.md): ${p.description}`)
            .join('\n')}\n`,
        );
      }
    }
  }

  return parts.join('\n');
}
