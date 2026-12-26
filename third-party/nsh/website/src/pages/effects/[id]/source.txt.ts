import type { APIRoute } from 'astro';
import { builtEffects, effectSource } from '../../../lib/effects';

// An effect's source as it is, which the Playground opens (`#demo=fx-<id>`).
export const getStaticPaths = () => builtEffects().map(({ id }) => ({ params: { id } }));

export const GET: APIRoute = ({ params }) => new Response(`${effectSource(params.id!)}\n`, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
