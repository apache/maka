// App Stories' screenshots and README media, served from the site's own
// build: `/apps/<id>/<file>`, from the reviewed catalog. Screenshots are WebP
// with the PNG's pixels (`lib/showcase-webp.ts`).
import type { APIRoute } from 'astro';
import { getShowcaseApps, readShowcaseMedia, servedName, type ShowcaseApp } from '../../../lib/showcases';

const TYPES: Record<string, string> = { png: 'image/png', webp: 'image/webp', mp4: 'video/mp4', webm: 'video/webm' };

export async function getStaticPaths() {
  return (await getShowcaseApps()).flatMap((app) => app.media.map((name) => ({ params: { id: app.id, file: servedName(app, name) }, props: { app, name } })));
}

export const GET: APIRoute<{ app: ShowcaseApp; name: string }> = async ({ params, props }) => {
  const bytes = await readShowcaseMedia(props.app, props.name);
  const type = TYPES[params.file!.split('.').pop()!.toLowerCase()];
  return new Response(new Uint8Array(bytes), { headers: { 'Content-Type': type } });
};
