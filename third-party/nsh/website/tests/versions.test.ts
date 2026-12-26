import { afterAll, beforeAll, expect, test } from 'bun:test';
import type { SiteVersion } from '../src/lib/versions';

// `versions.ts` reads its `PUBLIC_SITE_*` variables once at load, so the test
// values go into `import.meta.env` before importing it and are restored in
// `afterAll` for the rest of the suite. The query makes it a copy of its own:
// another test's file may have loaded the module before.

type VersionsModule = typeof import('../src/lib/versions');

const ENV_KEYS = ['PUBLIC_SITE_VERSIONS', 'PUBLIC_SITE_VERSION', 'PUBLIC_SITE_LATEST_VERSION'] as const;
const VERSIONS: SiteVersion[] = [
  { id: 'v0.8.0', label: 'v0.8.0' },
  { id: 'main', label: 'main' },
  { id: 'v0.7.2', label: 'v0.7.2' },
];

const env = (import.meta as unknown as { env: Record<string, string | undefined> }).env;
const original: Record<string, string | undefined> = {};
let versions: VersionsModule;

beforeAll(async () => {
  for (const key of ENV_KEYS) {
    original[key] = env[key];
  }
  env.PUBLIC_SITE_VERSIONS = JSON.stringify(VERSIONS);
  env.PUBLIC_SITE_VERSION = 'main';
  env.PUBLIC_SITE_LATEST_VERSION = 'v0.8.0';
  versions = await import(`../src/lib/versions?${ENV_KEYS[0]}`);
});

afterAll(() => {
  for (const key of ENV_KEYS) {
    if (original[key] === undefined) {
      delete env[key];
    } else {
      env[key] = original[key];
    }
  }
});

test('versionPath strips the base from a page path with or without trailing slashes', () => {
  expect(versions.versionPath('/versions/main/docs/x', '/versions/main')).toBe('/docs/x');
  expect(versions.versionPath('/versions/main/docs/x/', '/versions/main')).toBe('/docs/x');
  expect(versions.versionPath('/versions/main/docs/x', '/versions/main/')).toBe('/docs/x');
  expect(versions.versionPath('/versions/main/docs/x/', '/versions/main/')).toBe('/docs/x');
});

test('versionPath returns / for a version home page', () => {
  expect(versions.versionPath('/versions/main', '/versions/main')).toBe('/');
  expect(versions.versionPath('/versions/main/', '/versions/main')).toBe('/');
  expect(versions.versionPath('/versions/main', '/versions/main/')).toBe('/');
  expect(versions.versionPath('/versions/main/', '/versions/main/')).toBe('/');
});

test('versionPath leaves the path as it is when the base is /', () => {
  expect(versions.versionPath('/docs/x', '/')).toBe('/docs/x');
  expect(versions.versionPath('/', '/')).toBe('/');
});

test('versionHref places the latest version at the site root', () => {
  const latest = VERSIONS[0];
  expect(versions.versionHref(latest, '/docs/x')).toBe('/docs/x');
  expect(versions.versionHref(latest, '/')).toBe('/');
});

test('versionHref places other versions below /versions/<id>', () => {
  const older = VERSIONS[2];
  expect(versions.versionHref(older, '/docs/x')).toBe('/versions/v0.7.2/docs/x');
  expect(versions.versionHref(older, '/')).toBe('/versions/v0.7.2');
});

test('versionHref escapes a version id that holds a slash', () => {
  const slashed: SiteVersion = { id: 'release/v0.7', label: 'release/v0.7' };
  expect(versions.versionHref(slashed, '/docs/x')).toBe('/versions/release%2Fv0.7/docs/x');
  expect(versions.versionHref(slashed, '/')).toBe('/versions/release%2Fv0.7');
});

test('siteVersions lists the configured versions', () => {
  expect(versions.siteVersions).toEqual(VERSIONS);
});

test('isLatestVersion is false when main is not the latest version', () => {
  expect(versions.currentVersion).toBe('main');
  expect(versions.latestVersion).toBe('v0.8.0');
  expect(versions.isLatestVersion).toBe(false);
});

test('siteVersions falls back to main alone when PUBLIC_SITE_VERSIONS is not JSON', async () => {
  const previous = env.PUBLIC_SITE_VERSIONS;
  env.PUBLIC_SITE_VERSIONS = '{not json';
  try {
    const fresh = (await import('../src/lib/versions?broken' as string)) as VersionsModule;
    expect(fresh.siteVersions).toEqual([{ id: 'main', label: 'main' }]);
  } finally {
    env.PUBLIC_SITE_VERSIONS = previous;
  }
});

test('siteVersions omits entries without an id or a label', async () => {
  const previous = env.PUBLIC_SITE_VERSIONS;
  env.PUBLIC_SITE_VERSIONS = JSON.stringify([
    { id: 'v0.8.0', label: 'v0.8.0' },
    { id: 'missing-label' },
    { label: 'missing-id' },
    null,
    { id: 'v0.7.2', label: 'v0.7.2' },
  ]);
  try {
    const fresh = (await import('../src/lib/versions?filtered' as string)) as VersionsModule;
    expect(fresh.siteVersions).toEqual([
      { id: 'v0.8.0', label: 'v0.8.0' },
      { id: 'v0.7.2', label: 'v0.7.2' },
    ]);
  } finally {
    env.PUBLIC_SITE_VERSIONS = previous;
  }
});
