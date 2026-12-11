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

import { ErrorBoundary, View, type JSX } from 'nsh';
import { RegionEmptyError } from '../Feedback';
import { PaneSkeleton } from '../Loading';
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

function PluginError(props: { reason: unknown; retry(): void }) {
  return (
    <RegionEmptyError
      tone="danger"
      title={renderText(errorText(props.reason, 'Could not load this panel.'))}
      retry={props.retry}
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
    <ErrorBoundary fallback={(reason, reset) => <PluginError reason={reason} retry={reset} />}>
      <If when={entry.state().kind === 'failed'}>
        <PluginError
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
          if (implementation.kind === 'tool_renderer') {
            const tool = () => props.input.tool!;
            return implementation.render({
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
            });
          }
          if (implementation.kind === 'command') return null;
          if (implementation.kind === 'root') {
            return implementation.render({
              context,
              runtime: plugins.runtime,
            });
          }
          if (implementation.kind === 'view') {
            return implementation.render({
              context,
              runtime: plugins.runtime,
              get input() {
                return props.input.input;
              },
            });
          }
          if (implementation.kind === 'stage') {
            const stageProps = props.input.stage;
            if (!stageProps) throw new Error('Stage view props are missing.');
            return implementation.render({
              context,
              runtime: plugins.runtime,
              ...stageProps,
            });
          }
          return implementation.render({
            context,
            runtime: plugins.runtime,
            get sessionId() {
              return props.input.sessionId;
            },
            get input() {
              return props.input.input;
            },
          });
        }}
      </Each>
    </ErrorBoundary>
  );
}

export function renderContribution(
  plugins: Plugins,
  reference: UiContributionRef,
  input: UiContributionProps<JSX.Element>,
  options?: UiViewRenderOptions<JSX.Element>,
) {
  return (
    <ContributionView
      plugins={plugins}
      contribution={() => plugins.resolveContribution(reference)}
      input={input}
      options={options}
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
    <ErrorBoundary fallback={(reason, reset) => <PluginError reason={reason} retry={reset} />}>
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
