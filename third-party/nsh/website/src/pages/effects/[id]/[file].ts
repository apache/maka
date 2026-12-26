import { readFile } from 'node:fs/promises';
import type { APIRoute } from 'astro';
import { mediaFiles } from '../../../lib/effects';
import { isLatestVersion } from '../../../lib/versions';

// The effects' stills and loops, `/effects/<id>/still.webp`, and their
// photographs, `/effects/photos/<name>.webp`. The site's root alone has them,
// for the pages and the players of every version.
export const getStaticPaths = () => (isLatestVersion ? mediaFiles() : []).map(({ id, file, path }) => ({ params: { id, file }, props: { path } }));

export const GET: APIRoute<{ path: string }> = async ({ props }) => {
  const type = props.path.endsWith('.mp4') ? 'video/mp4' : 'image/webp';
  return new Response(new Uint8Array(await readFile(props.path)), { headers: { 'Content-Type': type } });
};
