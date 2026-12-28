import type { APIRoute } from 'astro';
import { builtEffects, type Effect } from '../lib/effects';
import { effectsMarkdown } from '../lib/effects-markdown';
import { markdownResponse } from '../lib/markdown-endpoint';
import { pages, type Page } from '../lib/sections';

export async function getStaticPaths() {
  const effects = builtEffects();
  return [
    ...(await pages('en')).filter((page) => page.slug === 'index').map((page) => ({ params: { section: page.section }, props: { page } })),
    // The Effects wall's list; a build without effects has neither.
    ...(effects.length > 0 ? [{ params: { section: 'effects' }, props: { effects } }] : []),
  ];
}

export const GET: APIRoute = ({ props }) => {
  const { page, effects } = props as { page?: Page; effects?: Effect[] };
  if (page) return markdownResponse(page);
  return new Response(effectsMarkdown(effects ?? []), { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });
};
