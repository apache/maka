import { getCollection, type CollectionEntry } from 'astro:content';
import {
  GROUPS,
  SECTIONS,
  compareSectionEntries,
  type Section,
  type SectionId,
} from './docs-taxonomy';
import { isMachine } from './locales';
import { url, type Lang } from './site';

export { GROUPS, SECTIONS, type Section, type SectionId };

export interface Page {
  section: SectionId;
  lang: string;
  /** Whether a machine locale's page has its translation; else it shows the English. */
  translated: boolean;
  /** The file name without `.md`; `index` is the section's own page. */
  slug: string;
  title: string;
  description: string;
  order?: number;
  demo?: string;
  /** The sidebar group (a key of `GROUPS`), taken from the English page. */
  group?: string;
  /** Route without the base: `/docs`, `/zh-CN/elements/view`. */
  route: string;
  /** Link to the page, base included. */
  href: string;
  /** Source path relative to the website directory, e.g. `docs/index.md`. */
  filePath: string;
  /** The file to edit: the page's own, or the English it was translated from. */
  sourcePath: string;
  entry: CollectionEntry<any>;
}

function collectionName(section: SectionId, lang: Lang) {
  return (lang === 'zh-CN' ? `zh-${section}` : section) as any;
}

export function routeOf(section: SectionId, slug: string, lang: string): string {
  return `/${lang === 'en' ? '' : `${lang}/`}${section}${slug === 'index' ? '' : `/${slug}`}`;
}

const cache = new Map<string, Promise<Page[]>>();

/** Every English page, in its translation where there is one. */
async function loadMachine(locale: string): Promise<Page[]> {
  const entries = new Map<string, CollectionEntry<any>>();
  for (const section of SECTIONS) {
    for (const entry of await getCollection(`${locale}-${section.id}` as any)) entries.set(`${section.id}/${entry.id}`, entry as CollectionEntry<any>);
  }
  return (await pages('en')).map((page) => {
    const entry = entries.get(`${page.section}/${page.slug}`);
    const route = routeOf(page.section, page.slug, locale);
    return {
      ...page,
      lang: locale,
      translated: !!entry,
      route,
      href: url(route),
      title: entry?.data.title ?? page.title,
      description: entry?.data.description ?? page.description,
      filePath: (entry?.filePath ?? page.filePath).replace(/^\.\//, ''),
      entry: entry ?? page.entry,
    };
  });
}

async function load(lang: Lang): Promise<Page[]> {
  const all: Page[] = [];
  for (const section of SECTIONS) {
    const entries = await getCollection(collectionName(section.id, lang));
    // A Chinese page sorts by its English counterpart, so both locales list
    // the same pages in the same order whatever the translated titles are.
    const english = lang === 'en' ? entries : await getCollection(collectionName(section.id, 'en'));
    // Pages sort by `GROUPS` order (when grouped), then `order`, then title.
    // `index` always leads. Base components have no `order`, so they list by
    // name (`tests/elements.test.ts`).
    const key = (entry: CollectionEntry<any>) => {
      const source = english.find((e) => e.id === entry.id) ?? entry;
      return {
        slug: entry.id,
        group: source.data.group as string | undefined,
        order: source.data.order as number | undefined,
        title: source.data.title as string,
      };
    };
    const sorted = [...entries].sort((a, b) => compareSectionEntries(key(a), key(b)));
    for (const entry of sorted) {
      const route = routeOf(section.id, entry.id, lang);
      all.push({
        section: section.id,
        lang,
        translated: true,
        slug: entry.id,
        title: entry.data.title,
        description: entry.data.description,
        order: entry.data.order,
        group: (english.find((e) => e.id === entry.id) ?? entry).data.group,
        demo: entry.data.demo,
        route,
        href: url(route),
        filePath: (entry.filePath ?? `${lang === 'zh-CN' ? 'zh-CN/' : ''}${section.id}/${entry.id}.md`).replace(/^\.\//, ''),
        sourcePath: (entry.filePath ?? `${section.id}/${entry.id}.md`).replace(/^\.\//, ''),
        entry,
      });
    }
  }
  return all;
}

/** Every page of a locale: sections in navigation order, each sorted for its sidebar. */
export function pages(lang: string): Promise<Page[]> {
  let pending = cache.get(lang);
  if (!pending) {
    pending = isMachine(lang) ? loadMachine(lang) : load(lang as Lang);
    cache.set(lang, pending);
  }
  return pending;
}

/** Where a section's link in the bar goes: its index page, else its first page. */
export async function sectionHref(section: SectionId, lang: string): Promise<string> {
  const own = (await pages(lang)).find((page) => page.section === section);
  if (own) return own.href;
  // A section not translated yet falls back to the English one.
  const english = (await pages('en')).find((page) => page.section === section);
  return english?.href ?? url(`${lang === 'zh-CN' ? 'zh-CN/' : ''}${section}`);
}

export async function sectionHrefs(lang: string): Promise<Record<SectionId, string>> {
  const entries = await Promise.all(SECTIONS.map(async (s) => [s.id, await sectionHref(s.id, lang)] as const));
  return Object.fromEntries(entries) as Record<SectionId, string>;
}
