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
import type { SessionRef } from '@shared/makaServer';
import {
  LogOut,
  Menu,
  Moon,
  Search,
  Server,
  SlidersHorizontal,
  Sun,
  SunMoon,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { MakaMark } from './components/MakaMark';
import {
  ApiError,
  type DirectorySnapshot,
  MakaServerApi,
  type ServerHostEntry,
  type WhoAmI,
} from './lib/api';
import { detectLocale, type Locale, translate } from './lib/i18n';
import { ConfigView } from './views/ConfigView';
import { FleetView } from './views/FleetView';
import { MirrorView } from './views/MirrorView';
import { SearchView } from './views/SearchView';
import { SignInView } from './views/SignInView';

type ThemePreference = 'system' | 'light' | 'dark';
type Route =
  | { kind: 'computer'; rootId: string; session: SessionRef | null }
  | { kind: 'search' }
  | { kind: 'fleet' }
  | { kind: 'config' };

const TOKEN_STORAGE_KEY = 'maka.web.token';
const THEME_STORAGE_KEY = 'maka.web.theme';
const DIRECTORY_POLL_MS = 15_000;

function loadStoredToken(): string | null {
  return localStorage.getItem(TOKEN_STORAGE_KEY) || sessionStorage.getItem(TOKEN_STORAGE_KEY);
}

function saveStoredToken(token: string, persist: boolean) {
  if (persist) {
    localStorage.setItem(TOKEN_STORAGE_KEY, token);
    sessionStorage.removeItem(TOKEN_STORAGE_KEY);
  } else {
    sessionStorage.setItem(TOKEN_STORAGE_KEY, token);
    localStorage.removeItem(TOKEN_STORAGE_KEY);
  }
}

function clearStoredToken() {
  localStorage.removeItem(TOKEN_STORAGE_KEY);
  sessionStorage.removeItem(TOKEN_STORAGE_KEY);
}

function loadTheme(): ThemePreference {
  const raw = localStorage.getItem(THEME_STORAGE_KEY);
  return raw === 'light' || raw === 'dark' || raw === 'system' ? raw : 'system';
}

export function App() {
  const [locale, setLocale] = useState<Locale>(() => detectLocale());
  const [theme, setTheme] = useState<ThemePreference>(() => loadTheme());
  const [token, setToken] = useState<string | null>(() => loadStoredToken());
  const [whoami, setWhoami] = useState<WhoAmI | null>(null);
  const [directory, setDirectory] = useState<DirectorySnapshot | null>(null);
  const [booting, setBooting] = useState<boolean>(() => Boolean(loadStoredToken()));
  const [bootError, setBootError] = useState('');
  const [bootNonce, setBootNonce] = useState(0);
  const knownHostNamesRef = useRef<Map<string, string>>(new Map());
  const [route, setRoute] = useState<Route>({ kind: 'fleet' });
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [toast, setToast] = useState('');

  const tr = useCallback(
    (key: string, params?: Record<string, string | number>) => translate(locale, key, params),
    [locale],
  );
  const trRef = useRef(tr);
  trRef.current = tr;

  const showToast = useCallback((message: string) => {
    setToast(message);
    window.setTimeout(() => setToast((cur) => (cur === message ? '' : cur)), 2400);
  }, []);

  useEffect(() => {
    const root = document.documentElement;
    if (theme === 'system') root.removeAttribute('data-theme');
    else root.setAttribute('data-theme', theme);
    localStorage.setItem(THEME_STORAGE_KEY, theme);
  }, [theme]);

  useEffect(() => {
    localStorage.setItem('maka.web.locale', locale);
    document.documentElement.lang = locale;
  }, [locale]);

  const api = useMemo(() => (token ? new MakaServerApi(token) : null), [token]);

  const signOut = useCallback(() => {
    clearStoredToken();
    setToken(null);
    setWhoami(null);
    setDirectory(null);
    setBootError('');
    setBooting(false);
  }, []);

  const refreshDirectory = useCallback(async () => {
    if (!api) return;
    try {
      const snap = await api.directory();
      setDirectory(snap);
    } catch (cause) {
      if (cause instanceof ApiError && (cause.status === 401 || cause.status === 403)) {
        signOut();
      }
    }
  }, [api, signOut]);

  // Track last-known host names so revoked hosts opened via search or mirror keep readable labels.
  useEffect(() => {
    if (!directory) return;
    for (const host of directory.hosts) {
      knownHostNamesRef.current.set(host.rootId, host.displayName);
    }
  }, [directory]);

  // Bootstrap session when a stored token is present.
  useEffect(() => {
    if (!api) {
      setBooting(false);
      setBootError('');
      return;
    }
    let active = true;
    setBooting(true);
    setBootError('');
    void Promise.all([api.whoami(), api.directory()])
      .then(([me, snap]) => {
        if (!active) return;
        setWhoami(me);
        setDirectory(snap);
        setBootError('');
        setRoute((prev) => {
          if (prev.kind === 'computer' && snap.hosts.some((h) => h.rootId === prev.rootId)) {
            return prev;
          }
          if (snap.hosts.length > 0) {
            return { kind: 'computer', rootId: snap.hosts[0]!.rootId, session: null };
          }
          return me.role === 'device' ? { kind: 'search' } : { kind: 'fleet' };
        });
      })
      .catch((cause) => {
        if (!active) return;
        if (cause instanceof ApiError && (cause.status === 401 || cause.status === 403)) {
          signOut();
        } else {
          setBootError(
            cause instanceof Error && cause.message
              ? cause.message
              : trRef.current('Unable to reach Maka Server.'),
          );
        }
      })
      .finally(() => {
        if (active) setBooting(false);
      });
    return () => {
      active = false;
    };
  }, [api, bootNonce, signOut]);

  // Background directory refresh while tab is visible.
  useEffect(() => {
    if (!api || !whoami) return;
    const tick = () => {
      if (document.visibilityState === 'visible') void refreshDirectory();
    };
    const timer = window.setInterval(tick, DIRECTORY_POLL_MS);
    document.addEventListener('visibilitychange', tick);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener('visibilitychange', tick);
    };
  }, [api, whoami, refreshDirectory]);

  if (booting) {
    return (
      <div className="flex h-full items-center justify-center bg-canvas">
        <MakaMark size={28} />
      </div>
    );
  }

  if (api && (!whoami || !directory) && bootError) {
    return (
      <div className="flex h-full w-full items-center justify-center bg-chrome p-6">
        <div className="w-full max-w-[360px] space-y-4 rounded-[12px] bg-panel p-6 text-center">
          <div className="flex justify-center">
            <MakaMark size={32} />
          </div>
          <p className="text-[14px] text-ink">{bootError}</p>
          <div className="flex items-center justify-center gap-2">
            <button
              type="button"
              onClick={() => setBootNonce((n) => n + 1)}
              className="h-9 rounded-[8px] bg-action px-4 text-[13px] font-medium text-on-action hover:bg-action-hover"
            >
              {tr('Retry')}
            </button>
            <button
              type="button"
              onClick={signOut}
              className="h-9 rounded-[8px] bg-card px-3.5 text-[13px] font-medium text-secondary hover:bg-card-raised hover:text-ink"
            >
              {tr('Sign out')}
            </button>
          </div>
        </div>
      </div>
    );
  }

  if (!api || !whoami || !directory) {
    return (
      <SignInView
        tr={tr}
        onAuthenticated={(newToken, me, persist) => {
          saveStoredToken(newToken, persist);
          setWhoami(me);
          setToken(newToken);
        }}
      />
    );
  }

  const canManageFleet = whoami.role === 'admin' || whoami.role === 'control';
  const isAdmin = whoami.role === 'admin';
  const roleLabel =
    whoami.role === 'admin'
      ? tr('Admin')
      : whoami.role === 'control'
        ? tr('Control')
        : tr('Device');

  const hostName = (rootId: string) =>
    directory.hosts.find((host) => host.rootId === rootId)?.displayName ?? rootId.slice(0, 8);

  const selectRoute = (next: Route) => {
    setRoute(next);
    setDrawerOpen(false);
  };

  const cycleTheme = () => {
    setTheme((prev) => (prev === 'system' ? 'light' : prev === 'light' ? 'dark' : 'system'));
  };

  const renderSidebar = (inDrawer: boolean) => (
    <div
      className={`flex h-full flex-col bg-chrome text-ink ${inDrawer ? 'pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)]' : ''}`}
    >
      <div className="flex h-12 shrink-0 items-center justify-between gap-2 px-3.5">
        <div className="flex min-w-0 items-center gap-2">
          <MakaMark size={22} />
          <span className="truncate text-[14px] font-semibold tracking-[-0.01em] text-ink">
            Maka
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <span className="shrink-0 rounded bg-surface px-1.5 py-0.5 text-[11px] font-medium text-muted">
            {roleLabel}
          </span>
          {inDrawer && (
            <button
              type="button"
              onClick={() => setDrawerOpen(false)}
              aria-label={tr('Close')}
              className="inline-flex h-11 w-11 items-center justify-center rounded-lg text-muted hover:bg-raised hover:text-ink"
            >
              <X className="h-4 w-4" />
            </button>
          )}
        </div>
      </div>

      <nav className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
        <div className="space-y-0.5">
          <button
            type="button"
            onClick={() => selectRoute({ kind: 'search' })}
            className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-[13.5px] transition-colors ${route.kind === 'search' ? 'bg-raised font-medium text-ink' : 'text-secondary hover:bg-surface hover:text-ink'}`}
          >
            <Search className="h-4 w-4 shrink-0 text-muted" />
            <span>{tr('Search')}</span>
          </button>

          {canManageFleet && (
            <button
              type="button"
              onClick={() => selectRoute({ kind: 'fleet' })}
              className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-[13.5px] transition-colors ${route.kind === 'fleet' ? 'bg-raised font-medium text-ink' : 'text-secondary hover:bg-surface hover:text-ink'}`}
            >
              <Server className="h-4 w-4 shrink-0 text-muted" />
              <span>{tr('Fleet')}</span>
            </button>
          )}

          {isAdmin && (
            <button
              type="button"
              onClick={() => selectRoute({ kind: 'config' })}
              className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-[13.5px] transition-colors ${route.kind === 'config' ? 'bg-raised font-medium text-ink' : 'text-secondary hover:bg-surface hover:text-ink'}`}
            >
              <SlidersHorizontal className="h-4 w-4 shrink-0 text-muted" />
              <span>{tr('Shared config')}</span>
            </button>
          )}
        </div>

        <div className="mt-5 px-2.5 pb-1.5 text-[13px] font-normal text-muted">
          {tr('Computers')}
        </div>

        {directory.hosts.length === 0 ? (
          <div className="px-2.5 py-2 text-xs text-muted">{tr('No computers enrolled yet.')}</div>
        ) : (
          <div className="space-y-0.5">
            {directory.hosts.map((host) => {
              const selected = route.kind === 'computer' && route.rootId === host.rootId;
              return (
                <button
                  key={host.rootId}
                  type="button"
                  onClick={() =>
                    selectRoute({ kind: 'computer', rootId: host.rootId, session: null })
                  }
                  className={`flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-1.5 text-left text-[13.5px] transition-colors ${selected ? 'bg-raised font-medium text-ink' : 'text-secondary hover:bg-surface hover:text-ink'}`}
                >
                  <span className="flex min-w-0 items-center gap-2">
                    <span
                      className={`h-2 w-2 shrink-0 rounded-full ${host.online ? 'bg-success' : 'bg-muted/60'}`}
                    />
                    <span className="truncate">{host.displayName}</span>
                  </span>
                  {!host.online && (
                    <span className="shrink-0 text-[11px] text-muted">{tr('Offline')}</span>
                  )}
                </button>
              );
            })}
          </div>
        )}
      </nav>

      <div className="flex shrink-0 items-center justify-between px-2.5 py-2">
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={cycleTheme}
            title={tr('Theme')}
            aria-label={tr('Theme')}
            className="inline-flex h-11 w-11 items-center justify-center rounded-lg text-muted hover:bg-surface hover:text-ink md:h-8 md:w-8"
          >
            {theme === 'light' ? (
              <Sun className="h-4 w-4" />
            ) : theme === 'dark' ? (
              <Moon className="h-4 w-4" />
            ) : (
              <SunMoon className="h-4 w-4" />
            )}
          </button>
          <button
            type="button"
            onClick={() => setLocale((cur) => (cur === 'zh-CN' ? 'en' : 'zh-CN'))}
            className="inline-flex h-11 items-center justify-center rounded-lg px-3 text-xs font-medium text-muted hover:bg-surface hover:text-ink md:h-8 md:px-2"
          >
            {locale === 'zh-CN' ? 'EN' : '中文'}
          </button>
        </div>
        <button
          type="button"
          onClick={signOut}
          title={tr('Sign out')}
          aria-label={tr('Sign out')}
          className="inline-flex h-11 w-11 items-center justify-center rounded-lg text-muted hover:bg-surface hover:text-ink md:h-8 md:w-8"
        >
          <LogOut className="h-4 w-4" />
        </button>
      </div>
    </div>
  );

  const activeHost: ServerHostEntry | null =
    route.kind === 'computer'
      ? (directory.hosts.find((host) => host.rootId === route.rootId) ?? {
          rootId: route.rootId,
          peerId: '',
          displayName: knownHostNamesRef.current.get(route.rootId) ?? route.rootId.slice(0, 12),
          capabilities: [],
          lastHeartbeatAtMs: null,
          joinedAtMs: 0,
          revokedAtMs: 1,
          revision: 0,
          online: false,
        })
      : null;

  return (
    <div className="flex h-full min-h-0 w-full overflow-hidden bg-chrome">
      {/* Desktop sidebar: parts from the content panel by fill step alone */}
      <aside className="hidden h-full w-[256px] shrink-0 md:block">{renderSidebar(false)}</aside>

      {/* Mobile slide-over drawer */}
      {drawerOpen && (
        <div className="fixed inset-0 z-40 flex md:hidden">
          <div
            className="fixed inset-0 bg-scrim"
            onClick={() => setDrawerOpen(false)}
            aria-hidden="true"
          />
          <div className="relative z-50 h-full w-[264px] shadow-dialog">{renderSidebar(true)}</div>
        </div>
      )}

      {/* Main content sheet: Desktop's inset rounded-12px panel */}
      <main className="flex min-w-0 flex-1 flex-col md:py-2 md:pr-2">
        {/* Mobile top bar */}
        <div className="flex h-12 shrink-0 items-center justify-between bg-chrome px-3 md:hidden">
          <button
            type="button"
            onClick={() => setDrawerOpen(true)}
            aria-label={tr('Open menu')}
            className="inline-flex h-9 w-9 items-center justify-center rounded-lg text-ink hover:bg-raised"
          >
            <Menu className="h-4 w-4" />
          </button>
          <div className="flex items-center gap-1.5">
            <MakaMark size={18} />
            <span className="text-[14px] font-semibold text-ink">Maka</span>
          </div>
          <div className="w-9" />
        </div>

        <div className="flex min-h-0 flex-1 overflow-hidden bg-panel md:rounded-[12px]">
          {route.kind === 'computer' && activeHost && (
            <MirrorView
              api={api}
              host={activeHost}
              selectedSession={route.session}
              onSelectSession={(session) =>
                setRoute({ kind: 'computer', rootId: activeHost.rootId, session })
              }
              tr={tr}
            />
          )}
          {route.kind === 'search' && (
            <SearchView
              api={api}
              hostName={hostName}
              onOpenSession={(ref) =>
                setRoute({ kind: 'computer', rootId: ref.rootId, session: ref })
              }
              tr={tr}
            />
          )}
          {route.kind === 'fleet' && canManageFleet && (
            <FleetView
              api={api}
              whoami={whoami}
              directory={directory}
              onRefreshDirectory={refreshDirectory}
              onOpenHost={(rootId) => setRoute({ kind: 'computer', rootId, session: null })}
              onToast={showToast}
              tr={tr}
            />
          )}
          {route.kind === 'config' && isAdmin && (
            <ConfigView api={api} onToast={showToast} tr={tr} />
          )}
        </div>
      </main>

      {toast && (
        <div
          role="status"
          className="fixed right-5 bottom-5 z-50 rounded-lg border border-line bg-canvas px-3.5 py-2 text-[13px] font-medium text-ink shadow-floating"
        >
          {toast}
        </div>
      )}
    </div>
  );
}
