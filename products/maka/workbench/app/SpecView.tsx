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
import { DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import {
  ActionButton,
  Button,
  C,
  captionTextStyle,
  PILL,
  quietFocusStyle,
  radius,
  actionActiveStyle,
  actionFocusStyle,
  actionHoverStyle,
  controlFocusStyle,
  controlHoverStyle,
  controlStyle,
  lineWidth,
  fontWeights,
} from './ui';
import { SpecRenderer, type SpecPresentation } from './spec/runtime.tsx';
import {
  createSpecRetryState,
  SpecSession,
  type SpecRetryControl,
  type SpecRetryTarget,
} from './spec/session.ts';
import { SpecProblem } from './spec/SpecProblem';

export const specPresentation: SpecPresentation = {
  problem: (reason, retry) => (
    <SpecProblem reason={reason} actions={<ActionButton label={tr('Retry')} onPress={retry} />} />
  ),
  confirm: (confirmation, accept, cancel) => (
    <ModalDialog size="alert" onCancel={cancel}>
      <DialogHeader title={confirmation().title} detail={confirmation().message} />
      <DialogFooter>
        <Button
          accessibilityLabel={confirmation().cancelLabel ?? tr('Cancel')}
          onPress={cancel}
          style={{ ...controlStyle(), borderWidth: lineWidth(), borderColor: C.line }}
          focusStyle={controlFocusStyle()}
        >
          <Text style={{ ...captionTextStyle, color: C.text }}>
            {confirmation().cancelLabel ?? tr('Cancel')}
          </Text>
        </Button>
        <Button
          accessibilityLabel={confirmation().confirmLabel ?? tr('Confirm')}
          onPress={accept}
          style={{
            ...controlStyle(),
            backgroundColor: confirmation().variant === 'danger' ? C.danger : C.action,
          }}
          hoverStyle={confirmation().variant === 'danger' ? { opacity: 0.9 } : actionHoverStyle()}
          activeStyle={confirmation().variant === 'danger' ? { opacity: 0.8 } : actionActiveStyle()}
          focusStyle={
            confirmation().variant === 'danger' ? controlFocusStyle() : actionFocusStyle()
          }
        >
          <Text
            style={{
              ...captionTextStyle,
              color: confirmation().variant === 'danger' ? C.background : C.onAction,
              fontWeight: fontWeights.medium,
            }}
          >
            {confirmation().confirmLabel ?? tr('Confirm')}
          </Text>
        </Button>
      </DialogFooter>
    </ModalDialog>
  ),
};

export const specExtensions = [{ name: 'spec', language: 'spec' }];
export const markdownExtensions = [...mermaidExtensions, ...specExtensions, ...themeExtensions];

function SpecSource(props: { source(): string }) {
  return (
    <TextView
      document={{ blocks: [{ type: 'codeBlock', language: 'json', code: props.source() }] }}
      selectable
      renderCodeBlockAction={(action) => <CodeBlockAction action={action} />}
      codeBlockActions={codeBlockActions()}
      styles={codeBlockStyles(C.text, 12)}
    />
  );
}

function SpecSourceToggle(props: { source(): string }) {
  const shown = signal(false);
  const label = () => (shown() ? tr('Hide spec source') : tr('Show spec source'));
  return (
    <>
      <View style={{ flexDirection: 'row', justifyContent: 'flex-end' }}>
        <Button
          accessibilityLabel={label()}
          style={{ padding: 4, borderRadius: radius(PILL) }}
          focusStyle={quietFocusStyle()}
          onPress={() => shown.set(!shown())}
        >
          <Text style={{ ...captionTextStyle, color: C.muted }}>{label()}</Text>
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
          <ActionButton
            label={tr('Ask Agent to regenerate')}
            tone="default"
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
}) {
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
        />
        <SpecSourceToggle source={props.source} />
      </If>
      <If when={frame().kind === 'loading'}>
        <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Rendering interface…')}</Text>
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
