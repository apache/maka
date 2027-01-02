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

import { boundedJson } from './boundedJson.ts';

type CommunityRoomSpaceInfo = {
  id: string;
  displayName: string;
  description: string;
  defaultCompanionSpaces: string[];
  capabilities: string[];
};
export type CommunityPluginRepo = {
  name: string;
  id: string | null;
  description: string;
  installable: boolean;
  category: 'room' | 'quick' | 'other' | 'unknown';
  title: string;
  version: string | null;
  roomSpaces: CommunityRoomSpaceInfo[];
};

export type CommunitySearchScope = 'default' | 'room';

function record(value: unknown): Record<string, unknown> | undefined {
  if (value && typeof value === 'object' && !Array.isArray(value))
    return value as Record<string, unknown>;
}

function text(value: unknown) {
  return typeof value === 'string' ? value.trim() : '';
}

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === 'string') : [];
}

function category(app: Record<string, unknown> | undefined): CommunityPluginRepo['category'] {
  if (!app) return 'unknown';
  const contributions = record(record(app.ui)?.contributions);
  if (
    contributions &&
    Object.values(contributions).some((value) => {
      const item = record(value);
      return item?.kind === 'view' && item.contract === 'maka.quick-launcher.tool';
    })
  )
    return 'quick';
  return 'ui' in app ||
    'host' in app ||
    'composition' in app ||
    Object.keys(record(app.hosts) ?? {}).length
    ? 'other'
    : 'unknown';
}

export function communityRepository(
  name: string,
  locale: string,
  description: string,
  release: { tag: string; manifest: Record<string, unknown> | null } | null,
  head: Record<string, unknown> | null,
): CommunityPluginRepo {
  const metadata = release?.manifest ?? head;
  const localized = record(record(metadata?.localizations)?.[locale]);
  const spaces: CommunityRoomSpaceInfo[] = [];
  if (Array.isArray(metadata?.roomSpaces)) {
    for (const item of metadata.roomSpaces) {
      const id = text(item?.id);
      if (!id) continue;
      spaces.push({
        id,
        displayName: text(item.displayName) || id,
        description: text(item.description),
        defaultCompanionSpaces: strings(item.defaultCompanionSpaces),
        capabilities: strings(item.capabilities),
      });
    }
  }
  // HEAD can already describe the next release.
  const tag = release?.tag ?? '';
  return {
    name,
    id: text(metadata?.id) || null,
    installable: release !== null,
    title: text(localized?.displayName) || text(metadata?.displayName),
    description: text(localized?.description) || text(metadata?.description) || description,
    category: spaces.length ? 'room' : category(record(metadata?.application)),
    roomSpaces: spaces,
    version:
      text(release?.manifest?.version) || (/^v?\d+(\.\d+)*([-+].*)?$/i.test(tag) ? tag : null),
  };
}

export type CommunityReleaseProbe = (
  repo: string,
) => Promise<{ installable: boolean; tag: string | null }>;

class GitHubRateLimit extends Error {}

class GitHubHttpError extends Error {
  readonly status: number;

  constructor(status: number) {
    super('GitHub HTTP ' + status);
    this.name = 'GitHubHttpError';
    this.status = status;
  }
}

function accessDenied(error: unknown) {
  return error instanceof Error && 'code' in error && error.code === 'ERR_ACCESS_DENIED';
}

function networkFailure(error: unknown) {
  if (!error || typeof error !== 'object') return false;
  if ('name' in error) {
    const name = error.name;
    if (
      name === 'TypeError' ||
      name === 'AbortError' ||
      name === 'TimeoutError' ||
      name === 'NetworkError' ||
      name === 'HostOfflineError'
    )
      return true;
  }
  if ('status' in error && typeof error.status === 'number')
    return [408, 425, 429, 500, 502, 503, 504].includes(error.status);
  return false;
}

async function github(url: string, init?: RequestInit) {
  const response = await fetch(url, { signal: AbortSignal.timeout(15000), ...init });
  if (response.ok) return response;
  if ((response.type as string) === 'opaqueredirect')
    throw new TypeError('GitHub release redirect is not readable.');
  await response.body?.cancel();
  if (init?.redirect === 'manual' && response.status >= 300 && response.status < 400)
    return response;
  if (response.status === 404 || response.status === 410) return null;
  if (response.status === 403 || response.status === 429)
    throw new GitHubRateLimit('GitHub rate limit reached. Try again later.');
  throw new GitHubHttpError(response.status);
}

export function communityProblem(reason: unknown, translate: typeof import('./locale').tr) {
  if (accessDenied(reason)) return 'GitHub · ' + translate('Access denied');
  if (networkFailure(reason)) return 'GitHub · ' + translate('Could not connect.');
  return reason instanceof GitHubRateLimit
    ? translate('GitHub rate limit reached. Try again later.')
    : String(reason);
}

async function releaseFromRedirect(name: string) {
  let url = new URL(`https://github.com/${name}/releases/latest/download/plugin.maka-plugin`);
  let tag = '';
  for (let hop = 0; hop <= 10; hop++) {
    const response = await github(url.href, { method: 'HEAD', redirect: 'manual' });
    if (!response) return null;
    if (response.ok) return { tag };
    const location = response.headers.get('location');
    if (!location) throw new Error('Missing GitHub release redirect');
    url = new URL(location, url);
    if (url.protocol !== 'https:') throw new Error('Non-HTTPS GitHub release redirect');
    if (!tag && url.hostname === 'github.com') {
      const match = /^\/[^/]+\/[^/]+\/releases\/download\/(.+)\/[^/]+$/.exec(url.pathname);
      if (match) {
        try {
          tag = decodeURIComponent(match[1]).trim();
        } catch (error) {
          if (!(error instanceof URIError)) throw error;
          tag = match[1].trim();
        }
      }
    }
  }
  throw new Error('Too many GitHub release redirects');
}

async function releaseFromApi(name: string) {
  const repository = name.split('/').map(encodeURIComponent).join('/');
  const url = `https://api.github.com/repos/${repository}/releases/latest`;
  const response = await github(url);
  if (!response) return null;
  const release = record(await boundedJson(response, 1024 * 1024));
  if (!release) throw new Error('Invalid GitHub release for ' + name);
  const tag = text(release.tag_name);
  if (!tag) throw new Error('Missing GitHub release tag for ' + name);
  const assets = Array.isArray(release.assets) ? release.assets : [];
  if (!assets.some((asset) => record(asset)?.name === 'plugin.maka-plugin')) return null;
  return { tag };
}

async function latestRelease(name: string, probe?: CommunityReleaseProbe) {
  if (probe) {
    const release = await probe(name);
    return release.installable ? { tag: text(release.tag) } : null;
  }
  try {
    return await releaseFromRedirect(name);
  } catch (error) {
    if (!(error instanceof TypeError) && !(error instanceof Error && error.name === 'TimeoutError'))
      throw error;
  }
  return releaseFromApi(name);
}

async function manifest(name: string, ref: string) {
  const parts = ref.split('/');
  if (parts.some((p) => !p || p === '.' || p === '..'))
    throw new Error('Invalid GitHub release tag');
  const url =
    'https://raw.githubusercontent.com/' +
    name +
    '/' +
    parts.map(encodeURIComponent).join('/') +
    '/maka.extension.json';
  const response = await github(url);
  if (!response) return null;
  const metadata = record(await boundedJson(response, 1024 * 1024));
  if (!metadata) throw new Error('Invalid plugin manifest for ' + name);
  return metadata;
}

export async function inspectCommunity(
  name: string,
  locale: string,
  description = '',
  strict = true,
  releaseProbe?: CommunityReleaseProbe,
) {
  if (
    !/^[\w.-]+\/[\w.-]+$/.test(name) ||
    name.split('/').some((part) => part === '.' || part === '..')
  )
    throw new Error('Invalid GitHub repository name');
  function unavailable(error: unknown): null {
    if (strict || accessDenied(error) || networkFailure(error) || error instanceof GitHubRateLimit)
      throw error;
    return null;
  }
  let metadataNetworkFailure = false;
  function optionalMetadata(error: unknown): null {
    if (strict || accessDenied(error) || error instanceof GitHubRateLimit) throw error;
    if (networkFailure(error)) metadataNetworkFailure = true;
    return null;
  }
  const probe = releaseProbe
    ? await latestRelease(name, releaseProbe)
    : await latestRelease(name).catch(unavailable);
  const release = probe
    ? {
        tag: probe.tag,
        manifest: probe.tag ? await manifest(name, probe.tag).catch(optionalMetadata) : null,
      }
    : null;
  const head =
    release?.manifest || metadataNetworkFailure
      ? null
      : await manifest(name, 'HEAD').catch(optionalMetadata);
  return communityRepository(name, locale, description, release, head);
}

const pageSize = 25;
const inspectConcurrency = 6;

async function mapConcurrent<T, R>(
  items: T[],
  limit: number,
  work: (item: T) => Promise<R>,
): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  let failed = false;
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    for (;;) {
      if (failed) return;
      const index = next++;
      if (index >= items.length) return;
      try {
        results[index] = await work(items[index]);
      } catch (error) {
        failed = true;
        throw error;
      }
    }
  });
  await Promise.all(workers);
  return results;
}

export function communitySearchUrl(term: string, page: number, scope: CommunitySearchScope) {
  if (!Number.isInteger(page) || page < 1 || page > 1000 / pageSize)
    throw new Error('Invalid GitHub search page');
  const topic = scope === 'room' ? 'maka-room-plugin' : 'maka-plugin';
  const words = Array.from(term)
    .slice(0, 120)
    .join('')
    .replace(/[^\p{L}\p{N}_.-]/gu, ' ')
    .trim();
  const params = new URLSearchParams({
    q: ('topic:' + topic + ' archived:false fork:true ' + words).trim(),
    page: String(page),
    per_page: String(pageSize),
    sort: 'stars',
    order: 'desc',
  });
  return { topic, url: 'https://api.github.com/search/repositories?' + params };
}

export async function searchCommunity(
  term: string,
  page: number,
  locale: string,
  scope: CommunitySearchScope,
  releaseProbe?: CommunityReleaseProbe,
) {
  const { topic, url } = communitySearchUrl(term, page, scope);
  const response = await github(url);
  if (!response) throw new Error('GitHub search unavailable');
  const { items, total_count } = await response.json();
  if (!Array.isArray(items) || !Number.isInteger(total_count))
    throw new Error('Invalid GitHub search results');
  const more = items.length === pageSize && page * pageSize < Math.min(total_count, 1000);
  const matches = items.filter((item) => strings(item?.topics).includes(topic));
  const repositories = await mapConcurrent(matches, inspectConcurrency, async (item) => {
    if (typeof item.full_name !== 'string') throw new Error('Missing GitHub repository name');
    return inspectCommunity(item.full_name, locale, text(item.description), false, releaseProbe);
  });
  return { repositories, more };
}
