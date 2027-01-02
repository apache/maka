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

import { cleanup, mount, signal, Text, View, type JSX } from 'nsh';
import { Button } from '@maka-agent/ui';
import type {
  ClientOperation,
  DeploymentRef,
  ManagedInstance,
} from '../../../../../packages/plugin-sdk/src/generated/runtime.js';
import type { UiRuntime } from '../../../../../packages/plugin-sdk/src/workbench.js';
import type { Host } from '../../app/host';
import { createHostQuickToolsDeployment, createQuickTools } from '../../app/QuickTools';
import {
  createVoiceAssetsController,
  type VoiceAssetActionResult,
  type VoiceAssetsHost,
} from '../../app/dictationSettingsCore';
import { createSettingsOperations, settingsValue } from '../../app/settingsOperations';
import { errorText, renderText } from '../../app/text';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';

function makeQuickToolManaged(disabled: boolean): ManagedInstance {
  return {
    instance: ['quick-calc'],
    path: ['quick-calc'],
    package: { id: 'maka.calculator', revision: 'sha256-calc-v1' },
    presentation: { displayName: 'Calculator', description: 'Quick calculator' },
    usePackage: 'ui',
    structural: false,
    disabled,
    parentDisabled: false,
    desktopCapabilities: [],
    contributions: {
      calc: {
        kind: 'view',
        contract: 'maka.quick-launcher.tool',
      },
    },
  };
}

function makeFakeRuntime(): UiRuntime<JSX.Element> {
  return {
    contributions: () => [],
    stages: () => [],
    settings: () => [],
    commands: () => [],
    render: () => <View />,
    renderStage: () => <View />,
    invoke: async () => undefined,
  } as unknown as UiRuntime<JSX.Element>;
}

function makeFakeHost(
  rootId: string,
  impl: {
    pendingSettings: () => Promise<ClientOperation[]>;
    recoverSetting?: (id: string) => Promise<unknown>;
    instances?: () => Promise<{ source: DeploymentRef; instances: ManagedInstance[] }>;
  },
): Host {
  return {
    rootId,
    hasService: (name: string) => name === 'management',
    pendingSettings: impl.pendingSettings,
    recoverSetting: impl.recoverSetting ?? (async () => ({})),
    query: async (endpoint: string, method: string) => {
      if (endpoint === 'management' && method === 'instances' && impl.instances) {
        return impl.instances();
      }
      return {};
    },
    subscribe: async () => {
      let release: ((value: null) => void) | null = null;
      let closed = false;
      return {
        next: () =>
          closed
            ? Promise.resolve(null)
            : new Promise<null>((resolve) => {
                release = resolve;
              }),
        close: async () => {
          closed = true;
          release?.(null);
          release = null;
        },
      };
    },
  } as unknown as Host;
}

function recordedReply(value: unknown) {
  return {
    receipt: {
      kind: 'recorded',
      outcome: {
        kind: 'returned',
        result: { kind: 'success', value },
      },
    },
  };
}

function unresolvedReply() {
  return {
    receipt: {
      kind: 'recorded',
      outcome: { kind: 'unresolved' },
    },
  };
}

function op(id: string, endpoint: string, method: string): ClientOperation {
  return {
    id,
    endpoint,
    method,
    createdAt: 1,
    state: 'dispatched',
  } as unknown as ClientOperation;
}

function BroadcastScenario() {
  const rootId = 'broadcast-root';
  let pendingRows: ClientOperation[] = [];
  let recoverHandler: (id: string) => Promise<unknown> = async () => recordedReply({});
  let calcDisabled = false;
  let deploymentRevision = 1;
  let instanceReads = 0;

  const hostA = makeFakeHost(rootId, {
    pendingSettings: async () => [...pendingRows],
    recoverSetting: async (id) => {
      pendingRows = pendingRows.filter((item) => item.id !== id);
      return recoverHandler(id);
    },
    instances: async () => {
      instanceReads += 1;
      return {
        source: { stateDomain: 'local', deployment: 'default', revision: deploymentRevision },
        instances: [makeQuickToolManaged(calcDisabled)],
      };
    },
  });
  const hostB = makeFakeHost(rootId, {
    pendingSettings: async () => [...pendingRows],
    recoverSetting: async (id) => {
      pendingRows = pendingRows.filter((item) => item.id !== id);
      return recoverHandler(id);
    },
  });

  // App-side QuickTools registers first and becomes recovery leader on this SharedJournal.
  const deployment = createHostQuickToolsDeployment(hostA)!;
  const quick = createQuickTools(makeFakeRuntime(), deployment);
  const triggerOps = createSettingsOperations(hostA);
  const mountSettings = signal(true);
  const settingsError = signal('');
  const settingsErrorEvents = signal(0);
  const quickFailureText = () => {
    const reason = quick.failure();
    return reason === null
      ? ''
      : renderText(errorText(reason, 'Could not load or save quick tool settings.'));
  };
  const quickCalcEnabled = () => {
    const first = quick.plugins()[0];
    return first ? String(first.enabled) : 'none';
  };
  const stepStatus = signal('idle');

  let settingsOps: ReturnType<typeof createSettingsOperations> | null = null;
  function SettingsOwner() {
    const ops = createSettingsOperations(hostB);
    settingsOps = ops;
    ops.onRecoveryError(() => {
      settingsErrorEvents.set(settingsErrorEvents() + 1);
    });
    ops.startPendingRecovery();
    return <Text>{() => `settings-err:${ops.error()}`}</Text>;
  }

  const triggerRecovery = async (
    label: string,
    row: ClientOperation,
    replyFn: (id: string) => Promise<unknown>,
    nextDisabled?: boolean,
  ) => {
    await triggerOps.ready();
    await quick.whenIdle();
    if (nextDisabled !== undefined) {
      calcDisabled = nextDisabled;
      deploymentRevision += 1;
    }
    pendingRows = [row];
    recoverHandler = replyFn;
    const beforeReads = instanceReads;
    // Simulate a disconnected mutation that leaves a pending journal row, letting
    // QuickTools' leader recovery scheduler run recover() automatically.
    await triggerOps.run(async () => {
      throw new Error('disconnected');
    });
    await new Promise((resolve) => setTimeout(resolve, 40));
    await triggerOps.whenIdle();
    await quick.whenIdle();
    settingsError.set(settingsOps?.error() ?? '');
    stepStatus.set(`${label}:reads-delta=${instanceReads - beforeReads}`);
  };

  return (
    <View>
      <If when={mountSettings()}>
        <SettingsOwner />
      </If>
      <Text>{() => `broadcast-step:${stepStatus()}`}</Text>
      <Text>{() => `broadcast-settings:${settingsError()}|events:${settingsErrorEvents()}`}</Text>
      <Text>{() => `broadcast-quick:${quickFailureText()}|enabled:${quickCalcEnabled()}`}</Text>
      <Button
        accessibilityLabel="Broadcast connections conflict"
        onPress={() =>
          void triggerRecovery(
            'connections',
            op('op-conn', 'connections', 'saveConnection'),
            async () => recordedReply({ kind: 'revision_conflict' }),
          )
        }
      >
        <Text>Broadcast connections conflict</Text>
      </Button>
      <Button
        accessibilityLabel="Broadcast management conflict"
        onPress={() =>
          void triggerRecovery(
            'management-conflict',
            op('op-mgmt-1', 'management', 'setEnabled'),
            async () => recordedReply({ status: 'conflict' }),
            true,
          )
        }
      >
        <Text>Broadcast management conflict</Text>
      </Button>
      <Button
        accessibilityLabel="Broadcast management rejection"
        onPress={() =>
          void triggerRecovery(
            'management-rejected',
            op('op-mgmt-2', 'management', 'setEnabled'),
            async () =>
              recordedReply({ status: 'rejected', diagnostic: 'Plugin locked by policy' }),
            false,
          )
        }
      >
        <Text>Broadcast management rejection</Text>
      </Button>
      <Button accessibilityLabel="Unmount settings owner" onPress={() => mountSettings.set(false)}>
        <Text>Unmount settings owner</Text>
      </Button>
      <Button
        accessibilityLabel="Broadcast rpc failure"
        onPress={() =>
          void triggerRecovery(
            'rpc-failure',
            op('op-rpc', 'management', 'setEnabled'),
            async () => {
              throw new Error('RPC connection reset');
            },
          )
        }
      >
        <Text>Broadcast rpc failure</Text>
      </Button>
    </View>
  );
}

function LeaderScenario() {
  const rootId = 'leader-root';
  let mode: 'unresolved' | 'commit' = 'unresolved';
  let pendingRows: ClientOperation[] = [op('op-1', 'management', 'setEnabled')];
  const leaderARecovers = signal(0);
  const leaderBRecovers = signal(0);
  const leaderBRecoveredOps = signal(0);
  const pendingReads = signal(0);
  const mountA = signal(true);
  const mountB = signal(true);
  const cleanupCheck = signal('pending');
  let opsBRef: ReturnType<typeof createSettingsOperations> | null = null;

  const makeHost = () =>
    makeFakeHost(rootId, {
      pendingSettings: async () => {
        pendingReads.set(pendingReads() + 1);
        return [...pendingRows];
      },
      recoverSetting: async (id) => {
        if (mode === 'unresolved') return unresolvedReply();
        pendingRows = pendingRows.filter((item) => item.id !== id);
        return recordedReply({
          status: 'committed',
          value: { stateDomain: 'local', deployment: 'default', revision: 2 },
        });
      },
    });

  function OwnerA() {
    const ops = createSettingsOperations(makeHost());
    ops.startPendingRecovery({
      recover: () => {
        leaderARecovers.set(leaderARecovers() + 1);
        return ops.recover();
      },
    });
    return <Text>owner-a-mounted</Text>;
  }

  function OwnerB() {
    const ops = createSettingsOperations(makeHost());
    opsBRef = ops;
    ops.onRecovered(() => {
      leaderBRecoveredOps.set(leaderBRecoveredOps() + 1);
    });
    ops.startPendingRecovery({
      recover: () => {
        leaderBRecovers.set(leaderBRecovers() + 1);
        return ops.recover();
      },
    });
    return <Text>owner-b-mounted</Text>;
  }

  return (
    <View>
      <If when={mountA()}>
        <OwnerA />
      </If>
      <If when={mountB()}>
        <OwnerB />
      </If>
      <Text>
        {() =>
          `leader-state:a=${leaderARecovers()} b=${leaderBRecovers()} recovered=${leaderBRecoveredOps()} cleanup=${cleanupCheck()}`
        }
      </Text>
      <Button
        accessibilityLabel="Handoff to B and commit"
        onPress={() => {
          mode = 'commit';
          mountA.set(false);
        }}
      >
        <Text>Handoff to B and commit</Text>
      </Button>
      <Button
        accessibilityLabel="Unmount B and verify no leaks"
        onPress={() => {
          void (async () => {
            mode = 'unresolved';
            pendingRows = [op('op-2', 'management', 'setEnabled')];
            // Queue pending row so B schedules a 0ms timer, then immediately unmount B.
            await opsBRef?.run(async () => {
              throw new Error('disconnected');
            });
            mountB.set(false);
            const countAtUnmount = pendingReads();
            const bRecoversAtUnmount = leaderBRecovers();
            setTimeout(() => {
              const ok =
                pendingReads() === countAtUnmount && leaderBRecovers() === bRecoversAtUnmount;
              cleanupCheck.set(
                ok
                  ? 'clean'
                  : `leaked:reads=${pendingReads() - countAtUnmount},recovers=${leaderBRecovers() - bRecoversAtUnmount}`,
              );
            }, 80);
          })();
        }}
      >
        <Text>Unmount B and verify no leaks</Text>
      </Button>
    </View>
  );
}

function InitialPendingScenario() {
  const rootId = 'probe-retry-root';
  let calls = 0;
  let mode: 'fail' | 'deferred' = 'fail';
  let releaseDeferred: ((rows: ClientOperation[]) => void) | null = null;
  let ops1Ref: ReturnType<typeof createSettingsOperations> | null = null;
  let ops2Ref: ReturnType<typeof createSettingsOperations> | null = null;
  let ops3Ref: ReturnType<typeof createSettingsOperations> | null = null;
  const mount1 = signal(true);
  const mount2 = signal(false);
  const mount3 = signal(false);
  const status = signal('idle');

  const makeHost = () =>
    makeFakeHost(rootId, {
      pendingSettings: async () => {
        calls += 1;
        if (mode === 'fail') throw new Error('transient startup error');
        return new Promise<ClientOperation[]>((resolve) => {
          releaseDeferred = resolve;
        });
      },
    });

  function Owner1() {
    ops1Ref = createSettingsOperations(makeHost());
    return <Text>probe-owner-1</Text>;
  }
  function Owner2() {
    ops2Ref = createSettingsOperations(makeHost());
    return <Text>probe-owner-2</Text>;
  }
  function Owner3() {
    ops3Ref = createSettingsOperations(makeHost());
    return <Text>probe-owner-3</Text>;
  }

  const runProbeTest = async () => {
    const ops1 = ops1Ref!;
    // 1. Startup initialPending already failed transiently; pendingKnown stays false and initialPending was cleared.
    await new Promise((resolve) => setTimeout(resolve, 0));
    const afterFailKnown = ops1.pendingKnown();
    const callsAfterFail = calls;

    // 2. Next ready() retries pendingSettings(); concurrent ready() and newly mounted Owner2 reuse the in-flight promise.
    mode = 'deferred';
    const ready1 = ops1.ready();
    const ready2 = ops1.ready();
    mount2.set(true);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const ready3 = ops2Ref!.ready();
    const callsWhileInFlight = calls;

    releaseDeferred?.([]);
    await Promise.all([ready1, ready2, ready3]);
    const afterRetryKnown = ops1.pendingKnown() && ops2Ref!.pendingKnown();

    // 3. Mounting Owner3 once pendingKnown() is true does not probe pendingSettings() again.
    mount3.set(true);
    await new Promise((resolve) => setTimeout(resolve, 0));
    await ops3Ref!.ready();
    const callsAfterKnown = calls;

    status.set(
      `probe:failKnown=${afterFailKnown} failCalls=${callsAfterFail} inFlightCalls=${callsWhileInFlight} retryKnown=${afterRetryKnown} knownCalls=${callsAfterKnown}`,
    );
  };

  return (
    <View>
      <If when={mount1()}>
        <Owner1 />
      </If>
      <If when={mount2()}>
        <Owner2 />
      </If>
      <If when={mount3()}>
        <Owner3 />
      </If>
      <Text>{() => status()}</Text>
      <Button
        accessibilityLabel="Run initialPending probe test"
        onPress={() => void runProbeTest()}
      >
        <Text>Run initialPending probe test</Text>
      </Button>
    </View>
  );
}

function VoiceAssetRecoveryScenario() {
  const rootId = 'voice-asset-recovery-root';
  let pendingRows: ClientOperation[] = [];
  const replies = new Map<string, unknown>();
  const recovered: string[] = [];
  const errors: string[] = [];
  const status = signal('idle');

  const host = makeFakeHost(rootId, {
    pendingSettings: async () => [...pendingRows],
    recoverSetting: async (id) => {
      pendingRows = pendingRows.filter((item) => item.id !== id);
      return recordedReply(replies.get(id));
    },
  });

  const ops = createSettingsOperations(host);
  ops.onRecovered((original) => {
    recovered.push(`${original.method}:${original.id}`);
  });
  ops.onRecoveryError((reason, original) => {
    const msg = reason instanceof Error ? reason.message : String(reason);
    errors.push(`${original?.method ?? 'none'}:${msg}`);
  });

  const runTest = async () => {
    await ops.ready();
    pendingRows = [
      op('va-1', 'settings', 'voiceAssetInstall'),
      op('va-2', 'settings', 'voiceAssetInstall'),
      op('va-3', 'settings', 'voiceAssetRemove'),
      op('va-4', 'settings', 'voiceAssetInstall'),
    ];
    replies.set('va-1', {
      assetId: 'whisper-base-int8',
      status: 'installed',
      freedBytes: 0,
      message: null,
    });
    replies.set('va-2', {
      assetId: 'whisper-base-int8',
      status: 'cancelled',
      freedBytes: 0,
      message: 'Download cancelled',
    });
    replies.set('va-3', {
      assetId: 'whisper-base-int8',
      status: 'removed',
      freedBytes: 29120534,
      message: null,
    });
    replies.set('va-4', {
      assetId: 'whisper-base-int8',
      status: 'failed',
      freedBytes: 0,
      message: 'Proxy refused',
    });
    await ops.recover();
    status.set(`voice-recovery:recovered=${recovered.join(',')} errors=${errors.join(',')}`);
  };

  return (
    <View>
      <Text>{() => status()}</Text>
      <Button accessibilityLabel="Run voice asset recovery test" onPress={() => void runTest()}>
        <Text>Run voice asset recovery test</Text>
      </Button>
    </View>
  );
}

function VoiceAssetBackgroundScenario() {
  const rootId = 'voice-asset-bg-root';
  const showDictation = signal(true);
  const pollingActive = signal(false);
  const cancels = signal(0);
  const conflictingWrites = signal(0);
  const removes = signal(0);
  const policyWrites = signal(0);
  const step = signal('idle');

  let releaseDownload: ((event: unknown) => void) | null = null;
  let phase: 'idle' | 'downloading' | 'partial' | 'removed' = 'idle';

  const makeHost = () =>
    makeFakeHost(rootId, {
      pendingSettings: async () => [],
    });

  const voiceHost: VoiceAssetsHost = {
    async query() {
      const encBytes = phase === 'downloading' || phase === 'partial' ? 29120534 : 0;
      const decDl = phase === 'downloading' ? 38000000 : 0;
      return {
        assetsDir: '/tmp/voice-assets',
        totalDiskBytes: encBytes + decDl,
        installedBytes: encBytes,
        stagingBytes: decDl,
        ortRuntime: {
          state: 'configured',
          ready: true,
          loaded: false,
          source: 'asset',
          managedAssetId: 'onnxruntime',
          detail: null,
        },
        localAsr: {
          modelId: 'whisper-base-int8',
          ready: false,
          assetsReady: false,
          ortReady: true,
          blockedReason: 'local_assets_not_installed',
          detail: null,
        },
        assets: [
          {
            id: 'whisper-base-int8-encoder',
            kind: 'asr_model',
            displayName: 'Encoder',
            version: '1',
            license: 'MIT',
            expectedBytes: 29120534,
            installedBytes: encBytes,
            downloadedBytes: encBytes,
            state: encBytes > 0 ? 'installed' : 'not_installed',
            verified: encBytes > 0,
            error: null,
          },
          {
            id: 'whisper-base-int8-decoder',
            kind: 'asr_model',
            displayName: 'Decoder',
            version: '1',
            license: 'MIT',
            expectedBytes: 130672026,
            installedBytes: 0,
            downloadedBytes: decDl,
            state: phase === 'downloading' ? 'downloading' : 'not_installed',
            verified: false,
            error: null,
          },
        ],
      };
    },
    async beginSetting() {
      phase = 'downloading';
      return {
        operationId: 'bg-install-1',
        async next() {
          return await new Promise((resolve) => {
            releaseDownload = resolve;
          });
        },
        cancel() {
          cancels.set(cancels() + 1);
          phase = 'partial';
          releaseDownload?.({
            kind: 'finished',
            reply: recordedReply({
              assetId: 'whisper-base-int8',
              status: 'cancelled',
              freedBytes: 0,
              message: 'Download cancelled',
            }),
            cleanupError: null,
          });
        },
      };
    },
    async settingsMutation() {
      removes.set(removes() + 1);
      phase = 'removed';
      return {
        reply: recordedReply({
          assetId: 'whisper-base-int8',
          status: 'removed',
          freedBytes: 29120534,
          message: null,
        }),
      };
    },
  };

  // Shared controller owned independently of the mount/unmount lifecycle of DictationPage.
  const sharedController = createVoiceAssetsController({
    host: voiceHost,
    signal,
    extractMutationValue: (reply) => settingsValue(reply) as VoiceAssetActionResult,
  });

  // Hub-level observer representing the outer Settings shell checking navigationBusy/busy.
  const shellOps = createSettingsOperations(makeHost());
  let activePageOps: ReturnType<typeof createSettingsOperations> | null = null;

  function DictationPage() {
    const pageOps = createSettingsOperations(makeHost());
    activePageOps = pageOps;
    const detach = sharedController.attach({
      operations: pageOps,
      onDownloadingChange: (active) => {
        pollingActive.set(active);
      },
    });
    cleanup(() => {
      detach();
      if (activePageOps === pageOps) activePageOps = null;
    });
    return (
      <View>
        <Text>dictation-page-mounted</Text>
        <Button
          accessibilityLabel="Start whisper download"
          onPress={() => {
            void (async () => {
              await pageOps.ready();
              step.set('downloading');
              void sharedController.install('whisper-base-int8');
            })();
          }}
        >
          <Text>Start whisper download</Text>
        </Button>
        <Button
          accessibilityLabel="Cancel whisper download"
          onPress={() => {
            void sharedController.cancel('whisper-base-int8');
          }}
        >
          <Text>Cancel whisper download</Text>
        </Button>
        <Button
          accessibilityLabel="Run subsequent writes"
          onPress={() => {
            void (async () => {
              await sharedController.remove('whisper-base-int8');
              await pageOps.run(async () => {
                policyWrites.set(policyWrites() + 1);
              });
              step.set('done');
            })();
          }}
        >
          <Text>Run subsequent writes</Text>
        </Button>
      </View>
    );
  }

  return (
    <View>
      <If when={showDictation()}>
        <DictationPage />
      </If>
      <Text>
        {() =>
          `bg-state:mounted=${showDictation()} busy=${shellOps.busy()} navBusy=${shellOps.navigationBusy()} installing=${sharedController.installingId() ?? 'none'} canCancel=${sharedController.canCancel('whisper-base-int8')} polling=${pollingActive()} cancels=${cancels()} blockedWrite=${conflictingWrites()} removes=${removes()} policyWrites=${policyWrites()} step=${step()}`
        }
      </Text>
      <Button
        accessibilityLabel="Leave settings mid-download"
        onPress={() => {
          if (shellOps.navigationBusy()) return;
          showDictation.set(false);
          // Attempting a conflicting Settings write while away must be rejected by busy fence.
          void shellOps.run(async () => {
            conflictingWrites.set(conflictingWrites() + 1);
          });
        }}
      >
        <Text>Leave settings mid-download</Text>
      </Button>
      <Button
        accessibilityLabel="Return to dictation settings"
        onPress={() => {
          showDictation.set(true);
        }}
      >
        <Text>Return to dictation settings</Text>
      </Button>
    </View>
  );
}

function Fixture() {
  installWorkbenchLocaleCatalog();
  const active = signal<'none' | 'broadcast' | 'leader' | 'probe' | 'voice' | 'voice-bg'>('none');
  return (
    <View>
      <Text>{() => `scenario:${active()}`}</Text>
      <Button accessibilityLabel="Open broadcast scenario" onPress={() => active.set('broadcast')}>
        <Text>Open broadcast scenario</Text>
      </Button>
      <Button accessibilityLabel="Open leader scenario" onPress={() => active.set('leader')}>
        <Text>Open leader scenario</Text>
      </Button>
      <Button accessibilityLabel="Open probe scenario" onPress={() => active.set('probe')}>
        <Text>Open probe scenario</Text>
      </Button>
      <Button accessibilityLabel="Open voice scenario" onPress={() => active.set('voice')}>
        <Text>Open voice scenario</Text>
      </Button>
      <Button accessibilityLabel="Open voice-bg scenario" onPress={() => active.set('voice-bg')}>
        <Text>Open voice-bg scenario</Text>
      </Button>
      <If when={active() === 'broadcast'}>
        <BroadcastScenario />
      </If>
      <If when={active() === 'leader'}>
        <LeaderScenario />
      </If>
      <If when={active() === 'probe'}>
        <InitialPendingScenario />
      </If>
      <If when={active() === 'voice'}>
        <VoiceAssetRecoveryScenario />
      </If>
      <If when={active() === 'voice-bg'}>
        <VoiceAssetBackgroundScenario />
      </If>
    </View>
  );
}

mount(() => <Fixture />);
