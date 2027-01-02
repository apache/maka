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

import type { Spec } from '@json-render/core';
import { computed, signal, Text, View } from 'nsh';
import { TextView } from 'nsh/base';
import { tr } from './locale';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from './codeBlockLook';
import { mermaidExtensions } from './MermaidView';
import { themeExtensions } from './ThemeCard';
import { specComponentRegistry } from './spec/components.tsx';
import {
  Button,
  FONT_SIZES,
  ModalDialog,
  ModalFooter,
  ModalHeader,
  PILL,
  resolveFocusRingStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { SpecRenderer, type SpecPresentation } from './spec/runtime.tsx';
import {
  createSpecRetryState,
  SpecSession,
  type SpecRetryControl,
  type SpecRetryTarget,
} from './spec/session.ts';
import { SpecProblem } from './spec/SpecProblem';
import {
  renderToolSourceOverlay,
  useSpecSourceActions,
  type SpecSourceActions,
} from './spec/sourceRef.tsx';

export const specPresentation: SpecPresentation = {
  problem: (reason, retry) => (
    <SpecProblem
      reason={reason}
      actions={<Button size="sm" emphasis="default" label={tr('Retry')} onPress={retry} />}
    />
  ),
  confirm: (confirmation, accept, cancel) => (
    <ModalDialog size="sm" role="alertdialog" onCancel={cancel}>
      <ModalHeader title={confirmation().title} description={confirmation().message} />
      <ModalFooter>
        <Button
          size="sm"
          emphasis="default"
          label={confirmation().cancelLabel ?? tr('Cancel')}
          onPress={cancel}
        />
        <Button
          size="sm"
          emphasis="primary"
          tone={confirmation().variant === 'danger' ? 'danger' : 'neutral'}
          label={confirmation().confirmLabel ?? tr('Confirm')}
          onPress={accept}
        />
      </ModalFooter>
    </ModalDialog>
  ),
};

export const specExtensions = [{ name: 'spec', language: 'spec' }];
export const markdownExtensions = [...mermaidExtensions, ...specExtensions, ...themeExtensions];

function SpecSource(props: { source(): string }) {
  const theme = () => useResolvedTheme();
  return (
    <TextView
      document={{ blocks: [{ type: 'codeBlock', language: 'json', code: props.source() }] }}
      selectable
      renderCodeBlockAction={(action) => <CodeBlockAction action={action} />}
      codeBlockActions={codeBlockActions()}
      styles={codeBlockStyles(theme().colors.text, 12)}
    />
  );
}

function SpecSourceToggle(props: { source(): string }) {
  const theme = () => useResolvedTheme();
  const shown = signal(false);
  const label = () => (shown() ? tr('Hide spec source') : tr('Show spec source'));
  return (
    <>
      <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
        <Button
          emphasis="quiet"
          accessibilityLabel={label()}
          style={{
            minHeight: 24,
            paddingHorizontal: 6,
            paddingVertical: 4,
            borderRadius: resolveThemeNominalRadius(theme(), PILL),
          }}
          focusStyle={resolveFocusRingStyle(theme())}
          onPress={() => shown.set(!shown())}
        >
          <Text
            style={{
              fontSize: FONT_SIZES.secondary,
              lineHeight: theme().terminal ? 16 : 20,
              color: theme().colors.muted,
            }}
          >
            {label()}
          </Text>
        </Button>
      </View>
      <If when={shown()}>
        <SpecSource source={props.source} />
      </If>
    </>
  );
}

function FailedSpec(props: {
  source(): string;
  reason(): string;
  card?(): SpecRetryTarget | undefined;
  retrySpec?: SpecRetryControl;
}) {
  const submitting = signal(false);
  const retry = createSpecRetryState({
    reason: props.reason,
    target: props.card,
    retrySpec: props.retrySpec,
    format: (summary, target) => {
      if (target) {
        return summary
          ? tr(
              'Interface #{index} of {count} failed to render ({reason}). Please regenerate interface #{index} as a valid `spec` block.',
              { index: target.index, count: target.count, reason: summary },
            )
          : tr(
              'Interface #{index} of {count} failed to render. Please regenerate interface #{index} as a valid `spec` block.',
              { index: target.index, count: target.count },
            );
      }
      return summary
        ? tr(
            'The previous interface failed to render ({reason}). Please regenerate it as a valid `spec` block.',
            { reason: summary },
          )
        : tr(
            'The previous interface failed to render. Please regenerate it as a valid `spec` block.',
          );
    },
    onSubmittingChange: (next) => submitting.set(next),
  });
  const busy = () => submitting() || retry.busy();

  return (
    <SpecProblem
      reason={props.reason()}
      source={() => (
        <If when={props.source().trim().length > 0}>
          <SpecSource source={props.source} />
        </If>
      )}
      actions={
        <If when={retry.canRetry()}>
          <Button
            size="sm"
            label={tr('Ask Agent to regenerate')}
            emphasis="default"
            icon="refresh"
            disabled={busy()}
            onPress={() => void retry.trigger()}
          />
        </If>
      }
    />
  );
}

export function SpecView(props: {
  source(): string;
  streaming?(): boolean;
  sessionId?: string;
  card?(): SpecRetryTarget | undefined;
  retrySpec?: SpecRetryControl;
  openLink?(target: string, restoreFocus: () => boolean): Promise<void>;
  openFile?: SpecSourceActions['openFile'];
  openDiff?: SpecSourceActions['openDiff'];
  openBesideSession?: SpecSourceActions['openBesideSession'];
  openOverlay?: SpecSourceActions['openOverlay'];
}) {
  const theme = () => useResolvedTheme();
  const inheritedActions = useSpecSourceActions();
  const sourceActions = (): SpecSourceActions => {
    const base = inheritedActions();
    return {
      openFile: props.openFile ?? base?.openFile,
      openDiff: props.openDiff ?? base?.openDiff,
      openBesideSession: props.openBesideSession ?? base?.openBesideSession,
      openOverlay: props.openOverlay ?? base?.openOverlay,
      openLink: props.openLink ?? base?.openLink,
    };
  };
  const session = new SpecSession();
  const frame = computed(() => session.ingest(props.source(), props.streaming?.() ?? false));
  const readySpec = (): Spec | null => {
    const current = frame();
    return current.kind === 'ready' ? current.spec : null;
  };
  const reason = () => {
    const current = frame();
    return current.kind === 'error' ? current.reason : '';
  };

  return (
    <View style={{ width: '100%', minWidth: 0, gap: 8 }}>
      <If when={readySpec() !== null}>
        <SpecRenderer
          presentation={specPresentation}
          spec={() => readySpec()!}
          session={session}
          registry={specComponentRegistry}
          sessionId={props.sessionId}
          openLink={props.openLink}
          sourceActions={sourceActions()}
          renderToolOverlay={renderToolSourceOverlay}
        />
        <SpecSourceToggle source={props.source} />
      </If>
      <If when={frame().kind === 'loading'}>
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            lineHeight: theme().terminal ? 16 : 20,
            color: theme().colors.muted,
          }}
        >
          {tr('Rendering interface…')}
        </Text>
      </If>
      <If when={frame().kind === 'error'}>
        <FailedSpec
          source={props.source}
          reason={reason}
          card={props.card}
          retrySpec={props.retrySpec}
        />
      </If>
    </View>
  );
}
