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

import { host as fixture, keymap, mount, signal, Text, View, type JSX } from 'nsh';
import { Input } from 'nsh/base';
import { createResources } from '../../app/stage/resources';
import { ResourcePane } from '../../app/stage/ResourcePane';
import { HostProvider, type Host } from '../../app/host';
import { ToolCard } from '../../app/ToolCard';
import { viewRuntimeContext } from '../../app/plugins/viewContext';
import type { UiRuntime } from '../../../../../packages/plugin-sdk/src/workbench';
import type { Row } from '../../app/history';
import type {
  ResourceUpdate,
  AgentHistorySourceRead,
  HistoryTool,
  TerminalOutputEvent,
  TerminalSize,
} from '../../../../../packages/plugin-sdk/src/index.js';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

const sessionId = 'workspace-session';
const cwd = '/work/maka';
const size = { cols: 80, rows: 24 };
let ptySize = size;
const makeShell = (
  cmd: string,
  initiator: ResourceUpdate['initiator'],
  status: ResourceUpdate['result']['status'],
  startedAt: number,
): ResourceUpdate => ({
  sessionId,
  ownership: { kind: 'local' },
  correlation: {},
  visibility: 'model',
  initiator,
  result: {
    ref: cmd,
    kind: 'shell_run',
    mode: 'pty',
    status,
    cwd,
    cmd,
    startedAt,
    updatedAt: startedAt,
    revision: 1,
  },
});
const running = makeShell('cargo test', 'agent', 'running', 1);
const finished = makeShell('cargo fmt', 'agent', 'completed', 2);
const pipe = makeShell('print log', 'agent', 'running', 3);
pipe.result.mode = 'pipes';
pipe.result.output = {
  mode: 'pipes',
  stdout: 'pipeline output',
  stderr: '',
  stdoutTruncated: false,
  stderrTruncated: false,
  redacted: false,
};
const old = makeShell('historical', 'user', 'completed', 4);
const shells = [running, finished, pipe, old];
let nextShell = 0;
let nextController = 0;
let occupied = false;
let listOffline = false;
const starts = signal(0);
let failStart = false;
let failedStartReceipt = false;
const phases = ['list', 'pending', 'recovery', 'start', 'receipt', 'ready'] as const;
type ControllerDelay = 'acquire' | 'release' | 'close' | 'failed-release';
let delayed: (typeof phases)[number] | ControllerDelay | null = null;
const controlled = new Set<string>();
let failStop = false;
let cleanupFailure = false;
let gate: Promise<void> | null = null;
let resume: (() => void) | undefined;
const pause = (phase: typeof delayed) => {
  delayed = phase;
  gate = new Promise<void>((resolve) => {
    resume = resolve;
  });
};
const stopped = signal<string[]>([]);
const page = () => ({
  resources: [...shells],
  total: shells.length,
  revision: String(shells.map((s) => s.result.revision)),
});
let notifyList: (() => void) | undefined;
const watchStreams = new Map<string, ReturnType<typeof stream>>();
function exit(ref: string, code: number) {
  const index = shells.findIndex((s) => s.result.ref === ref);
  const shell = shells[index]!;
  const updated: ResourceUpdate = {
    ...shell,
    result: {
      ...shell.result,
      revision: shell.result.revision + 1,
      status: code ? 'failed' : 'cancelled',
      exitCode: code,
    },
  };
  shells[index] = updated;
  notifyList?.();
  return updated;
}
const position = {
  kind: 'live',
  sequence: 1,
  fact: '532f49ac-d198-470a-b046-c2e018bfa279',
  itemIndex: 0,
} as const;
const command: HistoryTool = {
  toolUseId: 'command',
  call: {
    name: 'Shell',
    title: null,
    origin: 'provider',
    ancestorToolUseIds: [],
    presentation: 'maka.workspace.Processes@1/execute',
    position,
    dispatched: true,
    pending: false,
  },
  result: {
    position: { ...position, sequence: 2 },
    settlement: 'returned',
    isError: false,
    image: false,
    images: 0,
  },
};
const toolRow: Row = {
  key: 'command',
  field: 'result',
  role: 'tool_result',
  text: '',
  tool: command,
};
const completed = <T,>(value: T) => ({ kind: 'completed' as const, value });
const recorded = JSON.stringify(completed(finished.result));
const ViewRuntime = viewRuntimeContext.Provider;
const runtime = { renderer: () => null } as unknown as UiRuntime<JSX.Element>;

const stream = (...values: unknown[]) => {
  let receive: ((value: unknown) => void) | undefined;
  return {
    next() {
      if (values.length) return Promise.resolve(completed(values.shift()));
      return new Promise((resolve) => {
        receive = resolve;
      });
    },
    emit(value: unknown) {
      if (receive) {
        receive(completed(value));
        receive = undefined;
      } else values.push(value);
    },
    async close() {
      receive?.(null);
    },
  };
};
const received = signal('');
let emitOutput: (dataBase64: string) => void;
let endOutput: () => void;
let keyboardEvents = 0;
const error = signal('');
const host = {
  async query(
    service: string,
    method: string,
    input: AgentHistorySourceRead | { sessionId: string; ref: string },
  ) {
    if (
      service === 'agent' &&
      method === 'source' &&
      'field' in input &&
      input.sessionId === sessionId
    ) {
      const text = input.path
        ? JSON.stringify(input.path.at(-1) === 'status' ? 'completed' : 0)
        : recorded;
      return {
        kind: 'ready',
        through: 2,
        source: {
          position: command.result!.position,
          timestamp: null,
          role: 'tool_result',
          fields: ['result'],
          field: 'result',
          path: input.path,
          format: 'json',
          offset: 0,
          totalBytes: text.length,
          text,
          tool: command,
        },
      };
    }
    if (
      service === 'terminal' &&
      method === 'read' &&
      input.sessionId === sessionId &&
      'ref' in input
    ) {
      const found = shells.find((s) => s.result.ref === input.ref);
      if (found) return completed(found);
    }
    if (service === 'terminal' && method === 'list') return completed(page());
    if (service === 'terminal' && method === 'control') {
      const ctrl = input as unknown as {
        controller: { target: { ref: string }; controllerId: string };
        sequence: number;
        size?: { cols: number; rows: number };
        input?: string;
        actions?: Array<{ type: string; key?: string; modifiers?: string[] }>;
      };
      if (ctrl.size) fixture.post('resize', ctrl.size);
      if ('input' in ctrl || 'actions' in ctrl) fixture.post('control', ctrl);
      const ref = ctrl.controller.target.ref;
      if (typeof ctrl.input === 'string') {
        if (ctrl.input.includes('\r')) received.set(`${++keyboardEvents}: Enter reached ${ref}`);
        if (ctrl.input.includes('\x03')) received.set(`Interrupt reached ${ref}`);
        if (ctrl.input.includes('\x17')) received.set(`Word delete reached ${ref}`);
      }
      for (const action of ctrl.actions ?? []) {
        if (action.type === 'key' && action.key === 'enter')
          received.set(`${++keyboardEvents}: Enter reached ${ref}`);
        if (action.type === 'key' && action.key === 'c' && action.modifiers?.includes('ctrl'))
          received.set(`Interrupt reached ${ref}`);
        if (action.type === 'paste' && gate && !delayed) await gate;
      }
      return completed({ sequence: ctrl.sequence, controllerId: ctrl.controller.controllerId });
    }
    throw new Error(`Unexpected query ${service}.${method}`);
  },
  async subscribe(service: string, method: string, input: any) {
    if (service === 'agent' && method === 'watchFiles') return stream();
    if (service !== 'terminal') throw new Error(`Unexpected subscription: ${service}.${method}`);
    if (method === 'watchList') {
      fixture.post('watchList', input);
      if (listOffline) throw new Error('Terminal list unavailable');
      if (delayed === 'list') await gate;
      const list = stream(page());
      notifyList = () => list.emit(page());
      return {
        ...list,
        close() {
          fixture.post('unwatchList', input);
          return list.close();
        },
      };
    }
    if (method === 'watch') {
      const current = shells.find((s) => s.result.ref === input.ref);
      const s = stream(current);
      watchStreams.set(input.ref, s);
      return {
        ...s,
        close() {
          if (watchStreams.get(input.ref) === s) watchStreams.delete(input.ref);
          return s.close();
        },
      };
    }
    if (method === 'acquire') {
      fixture.post('acquire', input);
      const shell = shells.find((shell) => shell.result.ref === input.ref);
      if (!shell) throw new Error('Unknown terminal');
      if (shell.initiator === 'agent' && !shell.result.awaitingInput)
        throw new Error('Agent terminal must remain read-only');
      if (shell.result.status === 'starting') throw new Error('Terminal is not ready');
      if (shell.result.status !== 'running') throw new Error('Active PTY is not available');
      if (occupied || controlled.has(input.ref))
        throw new Error('Terminal already has a connected controller');
      controlled.add(input.ref);
      if (delayed === 'acquire') await gate;
      const output = {
        mode: 'pty' as const,
        ...ptySize,
        screen: '',
        scrollback: '',
        cursor: { x: 0, y: 0, visible: true },
        alternateScreen: false,
        truncated: false,
        redacted: false,
      };
      const resource: ResourceUpdate = { ...shell, result: { ...shell.result, output } };
      const controllerId = `controller-${++nextController}`;
      const lease = stream({ held: true, controllerId, nextSequence: 1, resource });
      return {
        ...lease,
        async close() {
          if (delayed === 'close') await gate;
          controlled.delete(input.ref);
          await lease.close();
        },
      };
    }
    if (method === 'watchOutput') {
      const events: TerminalOutputEvent[] = [];
      const geometry = { size: ptySize, initialSize: size };
      if (input.after === 0) {
        events.push({ kind: 'resize', sequence: 1, ...geometry });
        events.push({
          kind: 'data',
          sequence: 2,
          ...geometry,
          dataBase64: 'G1syNDsxSFRlcm1pbmFsIOeVjGU=',
        });
        events.push({ kind: 'data', sequence: 3, ...geometry, dataBase64: 'zIFvaw==' });
      }
      const shell = shells.find((shell) => shell.result.ref === input.target.ref);
      const live = shell?.result.status === 'starting' || shell?.result.status === 'running';
      events.push({
        kind: live ? 'pending' : 'closed',
        after: 3,
        ...geometry,
      });
      const output = stream(...events);
      let sequence = 3;
      endOutput = () => output.emit({ kind: 'closed', after: sequence, ...geometry });
      emitOutput = (dataBase64) =>
        output.emit({ kind: 'data', sequence: ++sequence, ...geometry, dataBase64 });
      return output;
    }
    throw new Error(`Unexpected subscription: ${service}.${method}`);
  },
  session() {
    return {
      sessionId,
      async pendingTerminals() {
        if (delayed === 'pending') await gate;
        return delayed === 'recovery' ? [{ id: 'recover' }] : [];
      },
      async recoverTerminal() {
        await gate;
        return {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { value: completed({}) } },
          },
        };
      },
      async terminal(method: string, input: any) {
        let value: unknown;
        let cleanupError: string | undefined;
        switch (method) {
          case 'start': {
            fixture.post('start', input);
            starts.set(starts() + 1);
            if (delayed === 'start') await gate;
            if (failStart) {
              failStart = false;
              throw new Error('Start failed');
            }
            if (failedStartReceipt) {
              failedStartReceipt = false;
              const startingShell = makeShell(
                '"/bin/zsh" -l',
                'user',
                'starting',
                shells.length + 1,
              );
              startingShell.result.ref = 'shell-' + ++nextShell;
              const index = shells.length;
              shells.push(startingShell);
              notifyList?.();
              await new Promise((resolve) => setTimeout(resolve, 20));
              const failedShell: ResourceUpdate = {
                ...startingShell,
                result: {
                  ...startingShell.result,
                  revision: startingShell.result.revision + 1,
                  status: 'failed',
                  exitCode: 1,
                },
              };
              shells[index] = failedShell;
              notifyList?.();
              value = failedShell;
              break;
            }
            const shell = makeShell('"/bin/zsh" -l', 'user', 'running', shells.length + 1);
            shell.result.ref = 'shell-' + ++nextShell;
            if (delayed === 'ready') {
              const index = shells.length;
              shells.push({ ...shell, result: { ...shell.result, status: 'starting' } });
              notifyList?.();
              await gate;
              shell.result.revision++;
              shells[index] = shell;
              notifyList?.();
            } else shells.push(shell);
            if (delayed === 'receipt') {
              notifyList?.();
              await gate;
            }
            value = shell;
            break;
          }
          case 'stop': {
            if (input.sessionId !== sessionId) throw new Error('Unexpected stop target');
            if (failStop) {
              failStop = false;
              throw new Error('Stop failed');
            }
            stopped.set([...stopped(), input.ref]);
            if (gate && !delayed) await gate;
            value = { applied: true, resource: exit(input.ref, 0) };
            if (cleanupFailure) {
              cleanupError = 'Cleanup unconfirmed';
              cleanupFailure = false;
            }
            break;
          }
          case 'release':
            if (delayed === 'release' || delayed === 'failed-release') {
              const fail = delayed === 'failed-release';
              await gate;
              if (fail) throw new Error('Release failed');
            }
            value = {};
            break;
          default:
            throw new Error(`Unexpected mutation: ${method}`);
        }
        return {
          cleanupError,
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: { kind: 'returned', result: { value: completed(value) } },
            },
          },
        };
      },
    };
  },
} as unknown as Host;

function Fixture() {
  fixture.on('output', (dataBase64: string) => emitOutput(dataBase64));
  fixture.on('end-output', () => endOutput());
  fixture.on('controller-delay', (phase: ControllerDelay | null) => {
    if (phase) pause(phase);
    else {
      delayed = null;
      resume?.();
      gate = null;
    }
  });
  fixture.on('occupied', (value: boolean) => {
    occupied = value;
  });
  fixture.on('list-offline', (value: boolean) => {
    listOffline = value;
  });
  fixture.on('resize', (value: TerminalSize) => {
    ptySize = value;
  });
  fixture.on('failed-start-receipt', (value: boolean) => {
    failedStartReceipt = value;
  });
  fixture.on(
    'agent-awaiting',
    (payload: { ref: string; awaitingInput?: ResourceUpdate['result']['awaitingInput'] }) => {
      const index = shells.findIndex((s) => s.result.ref === payload.ref);
      if (index < 0) return;
      const prev = shells[index]!;
      const result = { ...prev.result };
      if (payload.awaitingInput) result.awaitingInput = payload.awaitingInput;
      else delete result.awaitingInput;
      const updated: ResourceUpdate = { ...prev, result };
      shells[index] = updated;
      watchStreams.get(payload.ref)?.emit(updated);
    },
  );
  fixture.on('open-agent-terminal', (ref: string) => {
    void resources.openAgentTerminal({ sessionId, ref }, () => false);
  });
  const blocked = signal(false);
  fixture.on('blocked', (value: boolean) => blocked.set(value));
  keymap.bind('ctrl+c', () => received.set('Workbench interrupt'), { when: 'always' });
  const sessions = signal([sessionId]);
  const resources = createResources(host, {
    sessions,
    blocked,
    directory: () => cwd,
    report: (reason) => error.set(String(reason)),
  });
  fixture.on('open-image', (uri: string) =>
    resources.openImage({
      uri,
      width: 1,
      height: 1,
      source: {
        kind: 'attachment-image',
        read: { sessionId, source: { kind: 'artifact', id: uri }, offset: 0 },
      },
    }),
  );
  return (
    <HostProvider value={host}>
      <View style={{ width: '100%', height: '100%', gap: 4 }}>
        <View style={{ flexDirection: 'row', gap: 8, flexShrink: 0 }}>
          <View testID="open-launchpad" onPress={() => resources.openLaunchpad({ sessionId })}>
            <Text>Launchpad</Text>
          </View>
          <View
            testID="open-shells"
            onPress={() => resources.inventory({ sessionId, kind: 'terminals' })}
          >
            <Text>Shells</Text>
          </View>
          <View
            testID="commands"
            onPress={() => resources.inventory({ sessionId, kind: 'agent-terminals' })}
          >
            <Text>Inspect</Text>
          </View>
          <View testID="natural" onPress={() => exit('shell-1', 7)}>
            <Text>Exit</Text>
          </View>
          <View
            testID="fail"
            onPress={() => {
              failStop = true;
            }}
          >
            <Text>Fail</Text>
          </View>
          <View
            testID="cleanup"
            onPress={() => {
              cleanupFailure = true;
            }}
          >
            <Text>Cleanup</Text>
          </View>
          <View testID="pause" onPress={() => pause(null)}>
            <Text>Pause</Text>
          </View>
          <View
            testID="resume"
            onPress={() => {
              delayed = null;
              resume?.();
              gate = null;
            }}
          >
            <Text>Go</Text>
          </View>
          <Text>{'Stopped: ' + stopped().join(',')}</Text>
        </View>
        <View style={{ flexDirection: 'row', gap: 8, flexShrink: 0 }}>
          <Text>{'Starts: ' + starts()}</Text>
          <Input testID="composer-input" value="" style={{ width: 60, height: 18 }} />
          <View testID="files" onPress={() => resources.openFiles({ sessionId })}>
            <Text>Files</Text>
          </View>
          <View
            testID="existing"
            onPress={() => {
              shells.push(makeShell('existing', 'user', 'running', 5));
            }}
          >
            <Text>Seed</Text>
          </View>
          <View
            testID="fail-start"
            onPress={() => {
              failStart = true;
            }}
          >
            <Text>Reject</Text>
          </View>
          <View
            testID="switch-session"
            onPress={() => sessions.set(sessions()[0] === sessionId ? ['other'] : [sessionId])}
          >
            <Text>Switch</Text>
          </View>
          <Each of={phases}>
            {(phase) => (
              <View testID={'hold-' + phase()} onPress={() => pause(phase())}>
                <Text>{phase()}</Text>
              </View>
            )}
          </Each>
        </View>
        <If when={!resources.shown()}>
          <ViewRuntime value={runtime}>
            <ToolCard
              row={() => toolRow}
              sessionId={sessionId}
              ownerKey={() => toolRow.key}
              through={() => 2}
              expanded={() => true}
              original={() => false}
              maxHeight={() => 240}
              expand={() => {}}
              showOriginal={() => {}}
              openLink={async () => {}}
              previewImage={() => {}}
              previewTerminal={(ref, restoreFocus) =>
                void resources.openAgentTerminal({ sessionId, ref }, restoreFocus)
              }
              userScroll={() => {}}
            />
          </ViewRuntime>
        </If>
        <If when={error() || received()}>
          <Text>{error() || received()}</Text>
        </If>
        <Each of={resources.shown() ? [resources.instance()] : []} key={(value) => value}>
          {() => <ResourcePane resources={resources} docked={false} />}
        </Each>
      </View>
    </HostProvider>
  );
}

mount(() => {
  installWorkbenchLocaleCatalog();
  return <Fixture />;
});
