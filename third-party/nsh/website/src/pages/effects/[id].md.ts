import type { APIRoute } from 'astro';
import { builtEffects } from '../../lib/effects';
import { effectMarkdown } from '../../lib/effects-markdown';

export function getStaticPaths() {
  return builtEffects().map((effect) => ({ params: { id: effect.id }, props: { effect } }));
}

export const GET: APIRoute = ({ props }) =>
  new Response(effectMarkdown(props.effect), { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });
