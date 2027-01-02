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

import {
  computed,
  effect,
  host as nshHost,
  mount,
  platform,
  setColorScheme,
  signal,
  Text,
  View,
  type JSX,
} from 'nsh';
import {
  createUiThemeAdapter,
  darkBackground,
  MakaUiProvider,
  presetLooks,
  resolveSidebarSelectedRowInteractiveColors,
  resolveTheme,
  UI_RUNTIME_CONTRACT_VERSION,
  type Look,
  type ResolvedTheme,
} from '@maka-agent/ui';
import type { UiToolkit } from '../../../../../packages/plugin-sdk/src/workbench.js';
import { type Host, HostProvider } from '../../app/host';
import type { Browsing, BrowserProject, BrowserScope, BrowserSession } from '../../app/browsing';
import { Icon, isIconName } from '../../app/Icon';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createSidebarPreferencesOwner } from '../../app/sidebarPreferences';
import { WorkspaceBrowser } from '../../app/WorkspaceBrowser';

type SidebarThemeMode = 'light' | 'dark' | 'paper-mixed';

const PAPER_DARK_SIDEBAR_LOOK: Look = {
  ...presetLooks.paper,
  cssVars: {
    ...presetLooks.paper.cssVars,
    light: { ...presetLooks.paper.cssVars.light, card: '#101010' },
  },
};

const SIDEBAR_THEME_PRESETS: Record<
  SidebarThemeMode,
  { look: Look | null; scheme: 'light' | 'dark'; highContrast: boolean }
> = {
  light: { look: presetLooks.default, scheme: 'light', highContrast: false },
  dark: { look: presetLooks.default, scheme: 'dark', highContrast: false },
  'paper-mixed': { look: PAPER_DARK_SIDEBAR_LOOK, scheme: 'light', highContrast: false },
};

function makeSidebarRuntime(theme: () => ResolvedTheme): UiToolkit<JSX.Element> {
  const toast: UiToolkit<JSX.Element>['toast'] = () => {};
  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(theme),
    icon: (name, props) => {
      if (isIconName(name)) {
        const color = () => {
          const raw = props?.color;
          return typeof raw === 'function' ? raw() : raw;
        };
        return (
          <Icon name={name} size={props?.size ?? 14} color={color() ?? ''} filled={props?.filled} />
        );
      }
      return <Text style={{ fontSize: props?.size ?? 14 }}>*</Text>;
    },
    toast,
    overlays: {
      toast,
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => 'en',
      isRtl: () => false,
    },
  };
}

const workspacePath = '/work/maka';
const project: BrowserProject = {
  reference: { id: 'project-1', revision: 'rev-1' },
  name: 'Maka',
  archived: false,
  available: true,
  path: workspacePath,
};

function makeSession(
  id: string,
  title: string,
  updatedAt: number,
  activity: BrowserSession['activity'] = 'idle',
): BrowserSession {
  return {
    id,
    kind: 'agent',
    revision: 1,
    title,
    labels: [],
    updatedAt,
    archived: false,
    pinned: false,
    parentSessionId: null,
    activity,
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: null,
    branch: null,
    permissions: { access: 'workspace_write', requestPermissions: true },
    boundaryRevision: 1,
    binding: { id: '47a24946-26e1-4451-9584-19e5120dfab8', permissionEpoch: 1 },
    dataSource: {
      stateDomain: '0'.repeat(64),
      deployment: '47a24946-26e1-4451-9584-19e5120dfab8',
      namespace: [],
    },
    workspace: { projectId: project.reference.id, path: workspacePath },
  };
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const baseNow = Date.now();
  const themeMode = signal<SidebarThemeMode>('light');
  nshHost.on('theme-mode', (value: unknown) => {
    if (value === 'light' || value === 'dark' || value === 'paper-mixed') {
      themeMode.set(value);
    }
  });
  const theme = computed(() => {
    const preset = SIDEBAR_THEME_PRESETS[themeMode()];
    return resolveTheme({
      look: preset.look,
      environment: {
        systemColorScheme: preset.scheme,
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: { highContrast: preset.highContrast },
    });
  });
  effect(() => {
    setColorScheme(SIDEBAR_THEME_PRESETS[themeMode()].scheme);
  });
  const runtime = makeSidebarRuntime(theme);

  const visible = signal(true);
  nshHost.on('sidebar-visible', (value: unknown) => visible.set(value === true));
  const selected = signal<string | null>('s-selected');
  const reopenedPreferences = signal('');
  nshHost.on('queue-sidebar-change', async () => {
    let saved: string | null = null;
    let writes = 0;
    const storage = {
      getItem: async () => saved,
      async setItem(_key: string, value: string): Promise<void> {
        if (++writes === 1) {
          owner.setConversationsCollapsed(true);
          throw new Error('temporary write failure');
        }
        saved = value;
      },
    };
    const owner = createSidebarPreferencesOwner(storage);
    owner.setSortMode('time');
    await owner.whenIdle().catch(() => {});
    const reopened = createSidebarPreferencesOwner(storage);
    await reopened.initialize();
    reopenedPreferences.set(
      `saved:${reopened.sortMode()}:${reopened.conversationsCollapsed()}:${writes}`,
    );
  });
  const beside = signal<string[]>([]);
  const sessions = signal<BrowserSession[]>([
    makeSession('s-selected', 'Selected conversation', baseNow - 60_000),
    makeSession('s-alpha', 'Alpha review', baseNow - 120_000),
    makeSession('s-beta', 'Beta review', baseNow - 180_000),
    makeSession('s-working', 'Working review', baseNow - 240_000, 'working'),
    { ...makeSession('s-unread', 'Unread review', baseNow - 300_000), hasUnread: true },
  ]);

  nshHost.on('enable-two-line-rows', () => {
    sessions.set(
      sessions().map((session) =>
        session.id === 's-selected' || session.id === 's-alpha'
          ? {
              ...session,
              homeRoomTitle: session.id === 's-selected' ? 'Release room' : 'Design system room',
              revision: session.revision + 1,
            }
          : session,
      ),
    );
  });

  const projects = signal<BrowserProject[]>([project]);
  nshHost.on('long-projects', () => {
    const next: BrowserProject = {
      ...project,
      reference: { id: 'project-2', revision: 'rev-1' },
      name: 'Website',
      path: '/work/website',
    };
    projects.set([project, next]);
    sessions.set(
      [project, next].flatMap(({ reference, name, path }) =>
        Array.from({ length: 30 }, (_, index) => ({
          ...makeSession(`${reference.id}-${index}`, `${name} ${index}`, baseNow - index * 60_000),
          workspace: { projectId: reference.id, path: path ?? workspacePath },
        })),
      ),
    );
  });

  nshHost.on('catalog-tick', (value: unknown) => {
    const patch = value as {
      id: string;
      activity: BrowserSession['activity'];
      title?: string;
    };
    sessions.set(
      sessions().map((session) =>
        session.id === patch.id
          ? {
              ...session,
              activity: patch.activity,
              title: patch.title ?? session.title,
              revision: session.revision + 1,
            }
          : session,
      ),
    );
  });

  const scope: BrowserScope = { kind: 'all' };
  const browsing: Browsing = {
    scope: () => scope,
    filter: () => 'all',
    needsYouCount: () => 0,
    sessions,
    hasMore: () => false,
    loading: () => false,
    projects,
    error: () => '',
    groupedSessions: () => [],
    sessionGroups: () => [],
    sessionGroupsLoaded: () => true,
    sessionGroupsError: () => '',
    acquireGroupedSessions: () => () => {},
    projectError: () => '',
    setScope() {},
    setFilter() {},
    async refresh() {},
    async loadMore() {
      return 'complete';
    },
  };

  const stubHost = {
    async query() {
      return {};
    },
    async control() {
      return {};
    },
  } as unknown as Host;

  const themeProbe = computed(() => {
    const t = theme();
    const sel = resolveSidebarSelectedRowInteractiveColors(t);
    return [
      `mode:${themeMode()}`,
      `canvas:${t.surfaces.canvas.background}`,
      `canvasDark:${darkBackground(t.surfaces.canvas.background) ? 1 : 0}`,
      `selUsesSheet:${sel.usesSheet ? 1 : 0}`,
      `selRestDark:${darkBackground(sel.restBg) ? 1 : 0}`,
      `selHoverDark:${darkBackground(sel.hoverBg) ? 1 : 0}`,
      `selPressDark:${darkBackground(sel.pressBg) ? 1 : 0}`,
    ].join('|');
  });

  return (
    <HostProvider value={stubHost}>
      <MakaUiProvider runtime={runtime}>
        <View
          testID="sidebar-surface-host"
          style={{ flex: 1, backgroundColor: theme().surfaces.canvas.background }}
        >
          <Text>{'selected:' + (selected() ?? '')}</Text>
          <Text>{'beside:' + beside().join(',')}</Text>
          <If when={reopenedPreferences()}>
            <Text>{reopenedPreferences()}</Text>
          </If>
          <Text testID="sidebar-theme-probe">{themeProbe()}</Text>
          <WorkspaceBrowser
            browsing={browsing}
            docked={() => true}
            visible={visible}
            connectionLost={() => false}
            selected={selected}
            canOpenBeside={() => true}
            beside={beside}
            openBeside={(id) => beside.set([...beside(), id])}
            switching={() => false}
            focusRequest={() => false}
            focusHandled={() => {}}
            attach={() => {}}
            close={() => {}}
            collapse={() => {}}
            selectSession={async (id) => {
              selected.set(id);
              return true;
            }}
            create={async () => {}}
            newConversation={() => {}}
            settings={() => {}}
            search={() => {}}
            changeSession={async () => {}}
          />
        </View>
      </MakaUiProvider>
    </HostProvider>
  );
}

mount(Fixture);
