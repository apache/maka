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

import { cleanup, host as nshHost, type JSX, mount, signal, Text, View } from 'nsh';
import { MakaUiProvider, registerHostUiRuntime } from '@maka-agent/ui';
import { defaultBakaAppearance, type BakaAppearance } from '../../app/bakaAppearance';
import {
  deriveBakaWorkerPills,
  shouldShowBakaWorkerPillsForMode,
} from '../../app/bakaWorkerPillsCore';
import { composerToolbar, type BakaWorkerPillsMode } from '../../app/composerToolbar';
import { visualState, workbenchAvatar } from '../../app/bakaAvatarState';
import { BakaCapsule, bakaCapsuleLayout } from '../../app/BakaCapsule';
import type { WorkspaceBrowserFleet } from '../../app/ComputerFilterPopover';
import { BakaComposerActions } from '../../app/BakaComposerActions';
import { BakaHandoffCard } from '../../app/BakaReply';
import { BakaPanel, BakaPanelToggle } from '../../app/BakaPanel';
import {
  type BakaWorkbench,
  createBakaPanel,
  createBakaWorkCatalog,
  type WorkItem,
} from '../../app/bakaWorkbench';
import { sameSession, workMember, workRef } from '../../app/bakaWorkbenchCore';
import { createBrowsing, type BrowserProject, type BrowserSession } from '../../app/browsing';
import { DiscoveryPanel } from '../../app/DiscoveryPanel';
import { Toaster } from '../../app/Feedback';
import { type Host, HostProvider, type Input } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { createRoomWorkspace } from '../../app/RoomWorkspace';
import { createRootCatalog } from '../../app/rootCatalog';
import type { RootInfo, ScopedSessionRef } from '../../app/scopedRoots';
import { UiError } from '../../app/text';
import { selectBakaOnRoot } from '../../app/sidebarMultiComputer';
import { BakaNavigationProvider } from '../../app/bakaNavigation';
import { Header } from '../../app/WorkbenchHeader';
import { workbenchUiRuntime } from '../../app/uiRuntime';
import {
  canDockPreview,
  DEFAULT_SIDEBAR_WIDTH,
  Workbench,
  WorkbenchTitleBar,
} from '../../app/Workbench';
import { WorkspaceBrowser } from '../../app/WorkspaceBrowser';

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
  overrides: Partial<BrowserSession> = {},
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
    activity: 'idle',
    hasActiveChildren: false,
    hasUnread: false,
    tailMessageId: 'msg-1',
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
    ...overrides,
  };
}

function task(id: string, title: string, bucket: WorkItem['bucket']): WorkItem {
  const updatedAt = Date.now();
  return {
    id,
    title,
    bucket,
    mode: 'delegated',
    statusOverride: null,
    updatedAt,
    mutedNeedsYou: false,
    openChoices: [],
    members: [
      {
        rootId: 'local',
        sessionId: `session-${id}`,
        title: `Record for ${title}`,
        adopted: false,
        archived: bucket === 'done',
        working: bucket === 'in_progress',
        waiting: bucket === 'needs_you',
        failed: false,
        updatedAt,
      },
    ],
  };
}

function Fixture() {
  cleanup(registerHostUiRuntime(workbenchUiRuntime));
  installWorkbenchLocaleCatalog();
  const baseNow = Date.now();
  const side = signal<{ ref?: ScopedSessionRef; render(): JSX.Element } | null>(null);
  const closeSide = () => side.set(null);
  const fullscreen = signal(false);
  const panel = createBakaPanel(() => ({ setFullscreen: fullscreen.set }), canDockPreview);
  const reading = signal<'chat' | 'trajectory'>('chat');
  const action = signal('');
  const taskDraft = Symbol('task');
  const selection = signal<ScopedSessionRef | null | typeof taskDraft>(null);
  const selectedRef = () => {
    const ref = selection();
    return ref === taskDraft ? null : ref;
  };
  const selected = () => (selectedRef()?.rootId === 'local' ? selectedRef()!.sessionId : null);
  const canOpenBeside = (ref: ScopedSessionRef) =>
    work.online(ref.rootId) &&
    !sameSession(ref, selectedRef()) &&
    !sameSession(ref, side()?.ref ?? null);
  const handoff = signal<'local' | 'remote' | null>(null);
  const deploy = task('deploy', 'Deploy staging', 'needs_you');
  deploy.members.unshift({
    ...deploy.members[0]!,
    sessionId: 'session-prep',
    title: 'Record for staging setup',
    waiting: false,
    working: true,
  });
  let items = [
    task('notes', 'Release notes', 'in_progress'),
    deploy,
    task('docs', 'Publish docs', 'done'),
    task('build', 'Build package', 'in_progress'),
  ];
  const bakaWorkers = items.flatMap(({ members }) =>
    members.map((member) =>
      makeSession(member.sessionId, member.title, baseNow, {
        parentSessionId: 'baka-root',
        archived: member.archived,
        activity: member.waiting ? 'waiting' : member.working ? 'working' : 'idle',
      }),
    ),
  );
  const room = makeSession('release', 'Release room', baseNow, {
    kind: 'room',
  });
  const sessions = [
    makeSession('s-main', 'Main task', baseNow - 60_000),
    makeSession('baka-root', 'Baka inbox', baseNow),
    ...bakaWorkers,
  ];
  const title = (id: string) => sessions.find((session) => session.id === id)!.title;
  const waitingChild = makeSession('s-main-child', 'Pending approval', baseNow - 15_000, {
    parentSessionId: 's-main',
    activity: 'waiting',
  });

  const roots = signal<RootInfo[]>([]);
  type Snapshot = { sessionId: string; items: WorkItem[] };
  let notify: (snapshot: Snapshot | null) => void;
  const peer = { ...deploy.members[0]!, rootId: 'remote', title: 'Studio setup' };
  nshHost.on('baka-handoff', (root) => {
    if (root === 'remote') {
      items = items.map((item) =>
        item === deploy ? { ...item, members: [...item.members, peer] } : item,
      );
      notify({ sessionId: 'baka-root', items });
    }
    handoff.set(root === 'remote' ? 'remote' : 'local');
  });
  const selfActivity = signal<'working' | 'idle'>('idle');
  const unread = signal(false);
  nshHost.on('baka-status', (status: unknown) => {
    items = [];
    notify({ sessionId: 'baka-root', items });
    selfActivity.set(status === 'working' ? 'working' : 'idle');
    unread.set(status === 'unread');
  });
  nshHost.on('task-title', (title: unknown) => {
    items = items.map((item) => (item.id === 'build' ? { ...item, title: String(title) } : item));
    notify({ sessionId: 'baka-root', items });
  });
  nshHost.on('many-tasks', () => {
    const extra: WorkItem[] = [];
    for (let i = 1; i <= 30; i++) extra.push(task(`wait-${i}`, `Waiting task ${i}`, 'needs_you'));
    for (let i = 1; i <= 6; i++) extra.push(task(`run-${i}`, `Running task ${i}`, 'in_progress'));
    items = [...items, ...extra];
    notify({ sessionId: 'baka-root', items });
  });
  nshHost.on('remote-task', (connected: unknown) => {
    roots.set([
      {
        rootId: 'local',
        name: 'This computer',
        kind: 'local',
        connected: true,
        connecting: false,
        mirrored: false,
        hostFs: true,
        updateSupported: false,
        endpoints: ['agent'],
      },
      {
        rootId: 'remote',
        name: 'Studio',
        kind: 'remote',
        connected: connected === true,
        connecting: false,
        mirrored: false,
        hostFs: false,
        updateSupported: false,
        endpoints: ['agent'],
      },
    ]);
    const remote = task('remote', 'Check build', 'in_progress');
    remote.members[0] = {
      ...remote.members[0]!,
      rootId: 'remote',
      sessionId: 'session-notes',
    };
    items = [...items.filter((item) => item.id !== remote.id), remote];
    notify({ sessionId: 'baka-root', items });
  });
  nshHost.on('finish-task', (id: unknown) => {
    const target = String(id);
    items = items.map((item) =>
      item.id === target ? { ...item, bucket: 'done', statusOverride: null } : item,
    );
    notify({ sessionId: 'baka-root', items });
  });
  nshHost.on('work-finished', () => {
    items = items.map((item) => ({ ...item, bucket: 'done', statusOverride: null }));
    notify({ sessionId: 'baka-root', items });
  });
  const remoteHost = {
    hasMethod: async (_endpoint: string, method: string) => method !== 'watchBakaWorkItems',
    async query(endpoint: string, method: string, input: { sessionId?: string }) {
      if (endpoint === 'agent' && method === 'bakaOutbox') return { enabled: true };
      if (endpoint === 'agent' && method === 'observe' && input.sessionId === 'session-notes')
        throw new UiError('This conversation action is no longer current.');
      throw new Error(`Unexpected remote query ${endpoint}.${method}`);
    },
    async subscribe(endpoint: string, method: string) {
      if (endpoint !== 'settings' || method !== 'watchAssistantPreferences')
        throw new Error(`Unexpected remote subscription ${endpoint}.${method}`);
      let finish!: (value: null) => void;
      const closed = new Promise<null>((resolve) => {
        finish = resolve;
      });
      let first = true;
      return {
        async next() {
          if (!first) return closed;
          first = false;
          return { revision: 1, bakaAppearance: { ...defaultBakaAppearance, displayName: 'Nova' } };
        },
        async close() {
          finish(null);
        },
      };
    },
  } as unknown as Host;
  const reply = (value: unknown) => ({
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: { kind: 'returned', result: { kind: 'success', value } },
      },
    },
  });
  let preferences = { revision: 1, bakaAppearance: defaultBakaAppearance };
  let pushPreferences: ((value: typeof preferences | null) => void) | undefined;
  let publishChats: (() => void) | undefined;
  const moved = new Set<string>();
  const stubHost = {
    hasMethod: async () => true,
    rootId: 'local',
    async query(endpoint: string, method: string, input: { sessionId?: string }) {
      if (endpoint === 'agent' && method === 'observe' && input.sessionId === 'session-notes')
        return { session: sessions.find((row) => row.id === input.sessionId) };
      if (endpoint === 'agent' && method === 'joinedRooms') return { rooms: [] };
      if (endpoint === 'agent' && method === 'projects')
        return { kind: 'projects', projects: [project], next: null };
      if (endpoint === 'agent' && method === 'bakaOutbox') return { enabled: true };
      throw new Error(`Unexpected query ${endpoint}.${method}`);
    },
    async control(
      method: string,
      input: { sessionId: string; action: string; expectedRevision: number },
    ) {
      const session = sessions.find((row) => row.id === input.sessionId);
      if (
        method !== 'changeSession' ||
        !session ||
        session.revision !== input.expectedRevision ||
        (input.action !== 'archive' && input.action !== 'restore')
      )
        throw new Error(`Unexpected control ${method} ${JSON.stringify(input)}`);
      const archived = input.action === 'archive';
      const updated = { ...session, archived, revision: session.revision + 1 };
      sessions[sessions.indexOf(session)] = updated;
      items = items.map((item) => ({
        ...item,
        members: item.members.map((member) =>
          member.sessionId === updated.id ? { ...member, archived } : member,
        ),
      }));
      notify({ sessionId: 'baka-root', items });
      return reply({ kind: 'changed', session: updated });
    },
    async subscribe(
      endpoint: string,
      method: string,
      input: {
        kind: string;
        scope?: { kind: string; sessionId?: string };
        rootsOnly?: boolean;
        filter?: string;
      },
    ) {
      if (endpoint === 'settings' && method === 'watchAssistantPreferences') {
        let first = true;
        return {
          async next() {
            if (first) {
              first = false;
              return preferences;
            }
            return new Promise<typeof preferences | null>((resolve) => {
              pushPreferences = resolve;
            });
          },
          async close() {
            pushPreferences?.(null);
          },
        };
      }
      if (endpoint === 'agent' && method === 'catalog') {
        const chats = input.kind === 'agent' && input.filter === 'all' && input.rootsOnly;
        let revision = 0;
        const page = () => {
          const rows =
            input.kind === 'room'
              ? [room]
              : input.filter === 'archived'
                ? sessions.filter((row) => row.archived)
                : sessions.filter((s) => !s.parentSessionId);
          if (chats) {
            for (const worker of bakaWorkers) {
              if (
                moved.has(worker.id) ||
                items.some(
                  (item) =>
                    item.mode === 'direct' &&
                    item.members.some((member) => member.sessionId === worker.id),
                )
              ) {
                rows.push({ ...worker, bakaChat: true });
              }
            }
          }
          return { sessions: rows, after: null, revision: String(++revision), needsYouCount: 1 };
        };
        let finish: (value: ReturnType<typeof page> | null) => void;
        return {
          async next() {
            if (!revision) return page();
            return new Promise<ReturnType<typeof page> | null>((resolve) => {
              finish = resolve;
              if (chats) publishChats = () => resolve(page());
            });
          },
          async close() {
            if (chats) publishChats = undefined;
            finish?.(null);
          },
        };
      }
      if (endpoint !== 'agent' || method !== 'watchBakaWorkItems') {
        throw new Error(`Unexpected subscription ${endpoint}.${method}`);
      }
      let first = true;
      return {
        async next() {
          if (first) {
            first = false;
            return { sessionId: 'baka-root', items };
          }
          return new Promise<Snapshot | null>((resolve) => {
            notify = resolve;
          });
        },
        async close() {
          notify?.(null);
        },
      };
    },
    async mutation(
      endpoint: string,
      method: string,
      input:
        | Input<'agent', 'changeBakaWorkItem'>
        | { mutation: { bakaAppearance: BakaAppearance } },
    ) {
      if ('mutation' in input) {
        preferences = {
          revision: preferences.revision + 1,
          bakaAppearance: input.mutation.bakaAppearance,
        };
        pushPreferences?.(preferences);
        return reply({ kind: 'committed', revision: preferences.revision });
      }
      if (endpoint !== 'agent' || method !== 'changeBakaWorkItem')
        throw new Error('Unexpected method');
      if (input.kind === 'detach_item' && input.id === 'notes') {
        moved.add('session-notes');
        items = items.filter((item) => item.id !== 'notes');
      } else if (
        input.kind === 'adopt' &&
        input.rootId === 'local' &&
        input.sessionId === 's-main'
      ) {
        const adopted = task('adopted', 'Main task', 'in_progress');
        adopted.members[0]!.sessionId = input.sessionId;
        adopted.members[0]!.adopted = true;
        items = [...items, adopted];
      } else if (input.kind === 'set_mode') {
        items = items.map((item) => (item.id === input.id ? { ...item, mode: input.mode } : item));
      } else throw new Error('Unexpected work change ' + JSON.stringify(input));
      notify({ sessionId: 'baka-root', items });
      publishChats?.();
      return reply({ id: 'sessionId' in input ? input.sessionId : input.id });
    },
  } as unknown as Host;

  const browsing = createBrowsing(stubHost);
  const ensureBakaSession = async () => 'baka-root';
  const managerRootId = () =>
    selectedRef()?.sessionId === 'baka-root' ? selectedRef()!.rootId : 'local';
  const workCatalog = createBakaWorkCatalog({
    roots,
    localRootId: 'local',
    managerRootId,
    computerFilter: () => null,
    ready: () => true,
    resolveHost: async (root) => (root === 'remote' ? remoteHost : stubHost),
    ensureBakaSession,
    flushSessionDraft: async ({ rootId, sessionId }) =>
      rootId === 'local' && sessionId === 'session-notes',
    async sessionChanged({ sessionId: id }) {
      const session = sessions.find((row) => row.id === id)!;
      action.set(`${session.archived ? 'Archived' : 'Restored'} ${session.title}`);
    },
  });
  const select = (id: string | null | typeof taskDraft | ScopedSessionRef) => {
    closeSide();
    panel.dismiss();
    selection.set(typeof id === 'string' ? { rootId: 'local', sessionId: id, kind: 'agent' } : id);
  };
  const work: BakaWorkbench = {
    desktopCapsule: () => false,
    ...workCatalog,
    panel,
    visualState: () => visualState(work.avatar()),
    openBakaOn: async (rootId) => {
      select({ rootId, sessionId: 'baka-root', kind: 'agent' });
      return true;
    },
    active: () => {
      const ref = selectedRef();
      return (
        work.enabled() &&
        (selection() === taskDraft || work.isBakaSelected() || (!!ref && work.managed(ref)))
      );
    },
    enabled: () => workCatalog.available() === true,
    isBakaSelected: () => selectedRef()?.rootId === 'local' && selected() === work.sessionId(),
    selected: selectedRef,
    canNewTask: workCatalog.canManageTasks,
    draftRootId: () => (selection() === taskDraft ? 'local' : null),
    sessionId: () => workCatalog.snapshot()?.sessionId ?? null,
    avatar: () =>
      workbenchAvatar(
        work.items(),
        { activity: selfActivity() },
        unread() && !work.isBakaSelected(),
      ),
    openBaka: () =>
      void selectBakaOnRoot({
        rootId: 'local',
        activeSessionId: work.sessionId,
        ensureBakaSession,
        current: () => true,
        switchSelection: async ({ sessionId }) => {
          select(sessionId);
          return true;
        },
      }),
    newTask: () => select(taskDraft),
    openTarget(item) {
      return workMember(item, undefined, (member) => work.online(member.rootId));
    },
    openItem(item) {
      const ref = work.openTarget(item);
      if (ref) void work.openMember(ref);
      else if (!item.members.length) work.openBaka();
    },
    async openMember(ref) {
      select(ref);
      return true;
    },
    besideTarget: (item) => workMember(item, undefined, (m) => canOpenBeside(workRef(m))),
    openBeside(ref) {
      side.set({
        ref,
        render: () => (
          <View testID="side">
            <Header
              title={sessionTitle(ref)}
              commands={() => {}}
              browser={{ ...browser(), close: closeSide }}
            />
          </View>
        ),
      });
    },
    openBoard() {
      if (work.active() && work.isBakaSelected() && panel.current() === 'tasks') {
        panel.close();
        return;
      }
      if (!work.isBakaSelected()) select(work.sessionId());
      panel.select('tasks');
    },
    openAutomations: () => action.set('Opened automations'),
  };
  work.openBaka();
  const inbox = () => work.active() && work.isBakaSelected();
  const catalog = createRootCatalog(
    () => false,
    roots,
    () => {},
  );
  const sidebarWidth = signal(DEFAULT_SIDEBAR_WIDTH);
  const expanded = signal(true);
  const toggle = () => expanded.set(!expanded());
  const browser = () => ({
    navigationDocked: expanded(),
    previewDocked: false,
    expanded: expanded(),
    hidden: false,
    toggle,
  });
  const roomActive = () => selected() === room.id;
  const rooms = createRoomWorkspace({
    host: stubHost,
    selected: () => (roomActive() ? room.id : null),
    selectRoom(id) {
      select(id);
      return true;
    },
    agentSession: () => (roomActive() ? null : selected()),
    active: roomActive,
    visible: roomActive,
    foreground: () => true,
    browser,
    closeNavigation() {},
    openAgent: select,
    openRoom: select,
    async openLink() {
      throw new Error('Unexpected room link');
    },
  });
  const sessionTitle = (ref: ScopedSessionRef) => {
    if (ref.rootId === 'remote')
      return sameSession(ref, workRef(peer)) ? peer.title : 'Studio conversation';
    return ref.sessionId === room.id ? rooms.title() : title(ref.sessionId);
  };
  const currentTitle = () => (selectedRef() ? sessionTitle(selectedRef()!) : 'New conversation');
  const roomWorkspace = {
    ...rooms,
    sides: () => [],
    closeSide() {},
    preferredSide: () => -1,
    previewShown: () => false,
    previewFullscreen: () => false,
    togglePreviewFullscreen() {},
    previewDialog: () => false,
    closePreview() {},
    preview: () => null,
  };
  const fleet: WorkspaceBrowserFleet = {
    bakaWorkbench: work,
    roomActive,
    roomWorkspace: () => roomWorkspace,
    localRootId: 'local',
    activeRootId: () => 'local',
    roots,
    wslEnvs: () => [],
    selectedRef,
    catalog,
    computerFilter: () => null,
    setComputerFilter() {},
    openSession: select,
    newConversationOn: () => select(null),
    activateWsl() {},
    openRemoteSettings() {},
    openOfflineMirror() {},
  };
  const showCapsule = signal(false);
  nshHost.on('baka-capsule', () => showCapsule.set(true));
  nshHost.on('worker-pills-mode', (value: unknown) => {
    const mode = (
      value === 'when_sidebar_closed' || value === 'always' ? value : 'off'
    ) as BakaWorkerPillsMode;
    composerToolbar.chooseBakaWorkerPills(mode);
  });
  const sidebarVisible = signal(true);
  nshHost.on('sidebar-visible', (value: unknown) => sidebarVisible.set(value === true));
  nshHost.on('status-dot-scenario', () => {
    const failedTask = task('broken', 'Fix migration', 'needs_you');
    failedTask.members[0] = {
      ...failedTask.members[0]!,
      waiting: false,
      failed: true,
      preview: 'Exit code 101 in workbench_ui',
    };
    items = [
      ...items.map((item) => {
        if (item.id === 'build') {
          return {
            ...item,
            members: item.members.map((member, index) =>
              index === 0 ? { ...member, preview: 'Running cargo test --workspace' } : member,
            ),
          };
        }
        if (item.id === 'notes') {
          return {
            ...item,
            members: item.members.map((member, index) =>
              index === 0 ? { ...member, preview: 'Release notes' } : member,
            ),
          };
        }
        return item;
      }),
      failedTask,
    ];
    notify({ sessionId: 'baka-root', items });
  });
  return (
    <HostProvider value={stubHost}>
      <WorkbenchTitleBar showToggle expanded={expanded()} toggle={toggle} />
      <Workbench
        expanded={expanded}
        sidebarWidth={sidebarWidth}
        setSidebarWidth={sidebarWidth.set}
        compactPreview={() => true}
        previewFullscreen={fullscreen}
        previewShown={() => panel.current() !== null}
        previewDialog={() => false}
        closePreview={panel.close}
        preview={(docked) => (
          <BakaPanel
            work={work}
            docked={docked()}
            fullscreen={fullscreen()}
            newDiscovery={false}
            discovery={(header) => (
              <>
                {header(null)}
                <Text>Discovery plans</Text>
              </>
            )}
            details={() => <Text>Session assets</Text>}
          >
            <Text testID="fixture-stage">Stage content</Text>
            <View
              role="button"
              accessibilityLabel="Enter fullscreen"
              onPress={() => fullscreen.set(true)}
              style={{ height: 32, marginTop: 36 }}
            >
              <Text>Enter fullscreen</Text>
            </View>
          </BakaPanel>
        )}
        sides={() => {
          const pane = side();
          return pane ? [pane] : [];
        }}
        closeSide={closeSide}
        navigation={() => (
          <View testID="navigation" style={{ flex: 1 }}>
            <WorkspaceBrowser
              bakaSelfSession={() => ({ activity: selfActivity() })}
              markAllRead={() => unread.set(false)}
              unread={() => ({
                sessions: [],
                baka: unread() ? { sessionId: 'baka-root', through: 1 } : null,
                count: unread() ? 1 : 0,
              })}
              fleet={fleet}
              browsing={browsing}
              docked={() => true}
              visible={sidebarVisible}
              connectionLost={() => false}
              selected={selected}
              switching={() => false}
              focusRequest={() => false}
              focusHandled={() => {}}
              attach={() => {}}
              close={() => {}}
              collapse={() => expanded.set(false)}
              selectSession={async (id) => {
                select(id);
                return true;
              }}
              create={async () => {}}
              newConversation={() => select(null)}
              openBaka={work.openBaka}
              bakaSession={work.sessionId}
              bakaActiveWorkers={() => bakaWorkers}
              bubbledChildren={() => [waitingChild]}
              settings={() => action.set('Opened settings')}
              search={() => action.set('Opened search')}
              changeSession={async () => {}}
            />
          </View>
        )}
      >
        <BakaNavigationProvider
          value={{
            work,
            ownsDiscovery: work.enabled,
            board: () => (
              <If when={inbox()}>
                <BakaPanelToggle work={work} newDiscovery={false} />
              </If>
            ),
            canOpenBeside,
            needsYou: () =>
              !expanded() && inbox() && work.items().some((item) => item.bucket === 'needs_you'),
            showSidebar: () => expanded.set(true),
          }}
        >
          <View testID="main" style={{ flex: 1 }}>
            <If
              when={showCapsule()}
              else={
                <Header
                  actions={
                    <DiscoveryPanel
                      host={stubHost}
                      sessionId="baka-root"
                      selection={async () => null}
                      openWorker={() => {}}
                      chooseModel={() => {}}
                    />
                  }
                  title={currentTitle()}
                  commands={() => {}}
                  browser={browser()}
                />
              }
            >
              <Each of={[managerRootId()]} key={(id) => id}>
                {(root) => (
                  <BakaCapsule
                    layout={bakaCapsuleLayout(work, root())}
                    selfSession={{ activity: selfActivity() }}
                    openChoiceCount={0}
                    work={work}
                    rootId={root()}
                    fleet={fleet}
                    memory={() => action.set('Opened memory')}
                    restart={async () => {}}
                    chat={{
                      empty: () => false,
                      reading,
                      trajectory: () => reading.set('trajectory'),
                      backToChat: () => reading.set('chat'),
                    }}
                  />
                )}
              </Each>
            </If>
            <If when={selectedRef() && work.managed(selectedRef()!)}>
              <View testID="record">
                <Text>{currentTitle()}</Text>
              </View>
            </If>
            <If when={inbox()}>
              <If when={handoff()}>
                <BakaHandoffCard
                  handoff={{
                    rootId: handoff() === 'remote' ? peer.rootId : undefined,
                    sessionId: 'session-prep',
                    title: 'Staging setup',
                    summary: 'Review the\n  staging configuration',
                  }}
                />
              </If>
              <BakaComposerActions
                workerPillsVisible={() =>
                  shouldShowBakaWorkerPillsForMode(composerToolbar.bakaWorkerPills(), expanded())
                }
                workerPills={() =>
                  deriveBakaWorkerPills({
                    workItems: work.items(),
                    isOnline: work.online,
                    resolveTarget: work.openTarget,
                    managerEnabled: work.enabled(),
                    localRootId: 'local',
                  })
                }
                workerPillsScopeKey={() => work.managerRootId()}
                onOpenWorkerPill={(pill, { alt }) => {
                  if (!pill.canOpen || !pill.workItem) return;
                  if (alt) {
                    const beside = work.besideTarget(pill.workItem);
                    if (beside) work.openBeside(beside);
                    return;
                  }
                  work.openItem(pill.workItem);
                }}
              />
            </If>
            <Text>{action()}</Text>
          </View>
        </BakaNavigationProvider>
      </Workbench>
      <Toaster />
    </HostProvider>
  );
}

mount(() => (
  <MakaUiProvider runtime={workbenchUiRuntime}>
    <Fixture />
  </MakaUiProvider>
));
