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

import { ErrorBoundary, signal, untracked, View, type JSX, type Signal } from 'nsh';
import { MakaUiProvider, type UiRuntimeContract } from '@maka-agent/ui';
import { RegionEmptyError, type RegionFeedbackAction } from '../Feedback';
import { PaneSkeleton } from '../Loading';
import { tr } from '../locale';
import { errorText, renderText, UiError } from '../text';
import type { Contribution, Plugins } from './registry';
import type {
  UiContributionRef,
  UiContributionProps,
  UiViewRenderOptions,
} from '../../../../../packages/plugin-sdk/src/workbench.js';
import type { UiTarget } from '../../../../../packages/plugin-sdk/src/generated/runtime.js';

export function PluginInstances(props: { plugins: Plugins }) {
  return (
    <View style={{ display: 'none' }}>
      <Each of={props.plugins.entries()} key={(entry) => entry.key}>
        {(entry) => (
          <Each
            of={(() => {
              const state = entry().state();
              return state.kind === 'active' ||
                (state.kind === 'loaded' && !props.plugins.runtime.reloading())
                ? [state.module]
                : [];
            })()}
            key={(module) => module}
          >
            {(module) => (
              <ErrorBoundary
                fallback={(reason) => {
                  props.plugins.fail(entry(), reason);
                  return null;
                }}
              >
                <PluginActivation plugins={props.plugins} entry={entry()} module={module()} />
              </ErrorBoundary>
            )}
          </Each>
        )}
      </Each>
    </View>
  );
}

function PluginActivation(props: {
  plugins: Plugins;
  entry: import('./registry').PluginEntry;
  module: import('../../../../../packages/plugin-sdk/src/workbench.js').UiModule<
    import('nsh').JSX.Element
  >;
}) {
  props.plugins.activate(props.entry, props.module);
  return null;
}

type ViewProps = {
  plugins: Plugins;
  contribution: Contribution;
  input: UiContributionProps;
  options?: UiViewRenderOptions<JSX.Element>;
};

export interface PluginErrorEscapeHatch {
  readonly isRemote?: () => boolean;
  readonly switchToLocal?: () => void;
  readonly canOpenSettings?: () => boolean;
  readonly openSettings?: () => void;
}

export interface PluginErrorProps {
  readonly reason: unknown;
  readonly retry: () => void;
  readonly isRemote?: boolean | (() => boolean);
  readonly switchToLocal?: () => void;
  readonly openSettings?: () => void;
  readonly compact?: boolean;
}

// Bootstrap and App are built into separate JS bundles in one QuickJS isolate;
// share the shell recovery handle via Symbol.for so both local and remote
// RuntimeView instances expose active escape hatches.
const RECOVERY_STATE_KEY = Symbol.for('maka.workbench.pluginErrorRecovery');

type GlobalWithRecovery = typeof globalThis & {
  [RECOVERY_STATE_KEY]?: Signal<PluginErrorEscapeHatch | null>;
};

function recoverySignal(): Signal<PluginErrorEscapeHatch | null> {
  const host = globalThis as GlobalWithRecovery;
  let state = host[RECOVERY_STATE_KEY];
  if (!state) {
    state = signal<PluginErrorEscapeHatch | null>(null);
    host[RECOVERY_STATE_KEY] = state;
  }
  return state;
}

export function registerPluginErrorRecovery(recovery: PluginErrorEscapeHatch): () => void {
  const state = recoverySignal();
  state.set(recovery);
  return () => {
    if (untracked(state) === recovery) state.set(null);
  };
}

export function PluginError(props: PluginErrorProps) {
  const actions = (): RegionFeedbackAction[] => {
    const items: RegionFeedbackAction[] = [
      { label: tr('Retry'), onPress: props.retry, primary: true },
    ];
    const remote =
      typeof props.isRemote === 'function' ? props.isRemote() : Boolean(props.isRemote);
    if (remote && props.switchToLocal) {
      items.push({
        label: tr('Switch to this computer'),
        onPress: props.switchToLocal,
      });
    }
    if (props.openSettings) {
      items.push({
        label: tr('Open settings'),
        onPress: props.openSettings,
      });
    }
    return items;
  };
  return (
    <RegionEmptyError
      tone="danger"
      compact={props.compact}
      title={renderText(errorText(props.reason, 'Could not load this panel.'))}
      actions={actions()}
    />
  );
}

function ShellPluginError(props: { reason: unknown; retry(): void }) {
  const recovery = () => recoverySignal()();
  const openSettings = () => {
    const active = recovery();
    if (!active?.openSettings) return undefined;
    if (active.canOpenSettings && !active.canOpenSettings()) return undefined;
    return active.openSettings;
  };
  return (
    <PluginError
      reason={props.reason}
      retry={props.retry}
      isRemote={() => Boolean(recovery()?.isRemote?.())}
      switchToLocal={recovery()?.switchToLocal}
      openSettings={openSettings()}
    />
  );
}

function RuntimeView(props: ViewProps) {
  const plugins = props.plugins;
  const contribution = props.contribution;
  const entry = contribution.entry;
  const load = () => void plugins.load(entry).catch((reason) => plugins.fail(entry, reason));
  void Promise.resolve().then(load);
  const retry = () => {
    plugins.retry(entry);
    load();
  };
  return (
    <ErrorBoundary fallback={(reason, reset) => <ShellPluginError reason={reason} retry={reset} />}>
      <If when={entry.state().kind === 'failed'}>
        <ShellPluginError
          reason={(() => {
            const state = entry.state();
            return state.kind === 'failed' ? state.reason : '';
          })()}
          retry={retry}
        />
      </If>
      <If
        when={
          props.options?.loading !== false &&
          (entry.state().kind === 'idle' ||
            entry.state().kind === 'loading' ||
            entry.state().kind === 'loaded')
        }
      >
        {typeof props.options?.loading === 'function' ? props.options.loading() : <PaneSkeleton />}
      </If>
      <Each
        of={(() => {
          const state = entry.state();
          return state.kind === 'active' ? [state.activation.exports[contribution.id]] : [];
        })()}
        key={(implementation) => implementation}
      >
        {(value) => {
          const implementation = value();
          const context = plugins.contextFor(entry);
          const wrapUi = (element: JSX.Element): JSX.Element =>
            context.ui ? (
              <MakaUiProvider runtime={context.ui as UiRuntimeContract<JSX.Element>}>
                {element}
              </MakaUiProvider>
            ) : (
              element
            );
          if (implementation.kind === 'tool_renderer') {
            const tool = () => props.input.tool!;
            return wrapUi(
              implementation.render({
                context,
                get field() {
                  return tool().field;
                },
                get value() {
                  return tool().value;
                },
                get sessionId() {
                  return tool().sessionId;
                },
                get through() {
                  return tool().through;
                },
                get tool() {
                  return tool().tool;
                },
                userScroll: () => tool().userScroll(),
              }),
            );
          }
          if (implementation.kind === 'command') return null;
          if (implementation.kind === 'root') {
            return wrapUi(
              implementation.render({
                context,
                runtime: plugins.runtime,
              }),
            );
          }
          if (implementation.kind === 'view') {
            return wrapUi(
              implementation.render({
                context,
                runtime: plugins.runtime,
                get input() {
                  return props.input.input;
                },
              }),
            );
          }
          if (implementation.kind === 'stage') {
            const stageProps = props.input.stage;
            if (!stageProps) throw new Error('Stage view props are missing.');
            return wrapUi(
              implementation.render({
                context,
                runtime: plugins.runtime,
                ...stageProps,
              }),
            );
          }
          return wrapUi(
            implementation.render({
              context,
              runtime: plugins.runtime,
              get sessionId() {
                return props.input.sessionId;
              },
              get input() {
                return props.input.input;
              },
            }),
          );
        }}
      </Each>
    </ErrorBoundary>
  );
}

export function renderContribution(
  plugins: Plugins,
  reference: UiContributionRef,
  input: UiContributionProps<JSX.Element>,
) {
  return (
    <ContributionView
      plugins={plugins}
      contribution={() => plugins.resolveContribution(reference)}
      input={input}
    />
  );
}

export function renderEmbeddedView(
  plugins: Plugins,
  target: UiTarget,
  contract: string,
  input: unknown,
  options?: UiViewRenderOptions<JSX.Element>,
) {
  return (
    <ContributionView
      plugins={plugins}
      contribution={() => plugins.resolveView(target, { id: contract })}
      input={{ sessionId: null, input }}
      options={options}
    />
  );
}

function ContributionView(props: {
  plugins: Plugins;
  contribution(): Contribution | undefined;
  input: UiContributionProps<JSX.Element>;
  options?: UiViewRenderOptions<JSX.Element>;
}) {
  return (
    <ErrorBoundary fallback={(reason, reset) => <ShellPluginError reason={reason} retry={reset} />}>
      <Each
        of={(() => {
          const contribution = props.contribution();
          return contribution ? [contribution] : [];
        })()}
        key={(contribution) => contribution.key}
      >
        {(contribution) => (
          <RuntimeView
            plugins={props.plugins}
            contribution={contribution()}
            input={props.input}
            options={props.options}
          />
        )}
      </Each>
    </ErrorBoundary>
  );
}
