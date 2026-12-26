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

import { Canvas, platform, Scroll, signal, Text, View } from 'nsh';
import { Popover } from 'nsh/base';
import type { ComposerBackend } from '../../../../packages/plugin-sdk/src/composer-view.js';
import { composerToolbar, useToolbarCompact } from './composerToolbar';
import { summarizeComposerUsage, type ComposerUsageSummary } from './composerUsageSummary';
import { tr } from './locale';
import { formatDecimal } from './numberFormat';
import {
  Button,
  C,
  captionTextStyle,
  composerToolbarControlStyle,
  dropdownMotionProps,
  floatingStyle,
  menuDetailTextStyle,
  stateLayer,
  textTooltip,
  fontSizes,
  fontWeights,
} from './ui';
import {
  usageLabel,
  UsageLimitsList,
  usageToneColor,
  useUsageLimits,
  type UsageLimit,
} from './UsageLimits';
import { isExternalUsageRuntime, type UsageTarget } from './usageLimitsReading';

function targetForBackend(backend: ComposerBackend): UsageTarget | null {
  if (!backend) return null;
  if (backend.kind === 'model') {
    return {
      kind: 'connection',
      connectionId: backend.connectionId,
    };
  }
  const runtime = backend.selection.settings.runtime;
  if (isExternalUsageRuntime(runtime)) {
    return { kind: 'external', runtime };
  }
  return null;
}

function usageTooltip(source: string, summary: ComposerUsageSummary | null): string {
  if (!summary) return '';
  if (summary.kind === 'balance') {
    return [source, `${usageLabel(summary.limit)} ${summary.text}`].filter(Boolean).join(' · ');
  }
  const remaining = tr('{percent}% remaining', {
    percent: formatDecimal(summary.remainingPercent, 2),
  });
  return [source, `${usageLabel(summary.limit)} · ${remaining}`].filter(Boolean).join(' · ');
}

function ComposerUsagePopover(props: {
  sourceName: () => string;
  refreshFailed: () => boolean;
  limits: () => UsageLimit[];
  summary: () => ComposerUsageSummary | null;
}) {
  const open = signal(false);
  const availableHeight = signal<number | undefined>(undefined);
  const windowSummary = () => {
    const current = props.summary();
    return current?.kind === 'window' ? current : null;
  };
  const balanceSummary = () => {
    const current = props.summary();
    return current?.kind === 'balance' ? current : null;
  };
  const toneColor = () => usageToneColor(windowSummary()?.tone);
  const windowWideText = () => {
    const current = windowSummary();
    if (!current) return '';
    return current.shortWindow
      ? `${current.shortWindow} ${current.remainingPercent}%`
      : `${current.remainingPercent}%`;
  };
  const tooltipText = () => usageTooltip(props.sourceName(), props.summary());

  return (
    <Popover
      open={open()}
      onOpenChange={({ open: next }) => {
        if (!next) availableHeight.set(undefined);
        open.set(next);
      }}
      onPosition={({ available }) => availableHeight.set(available.height)}
      closeOnEscape
      closeOnPressOutside
      placement="top"
      align="end"
      offset={8}
      {...dropdownMotionProps('top', 'end')}
      margin={8}
      popupStyle={{
        ...floatingStyle(),
        width: 304,
        maxHeight: availableHeight(),
        padding: 12,
        gap: 10,
      }}
      trigger={
        <Button
          accessibilityLabel={tooltipText()}
          tooltip={textTooltip(() => (open() ? undefined : tooltipText()))}
          style={{
            ...composerToolbarControlStyle(),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            flexShrink: 0,
          }}
          hoverStyle={{ backgroundColor: stateLayer('hover') }}
          activeStyle={{ backgroundColor: stateLayer('press') }}
        >
          <If when={balanceSummary() !== null}>
            <Text
              style={[
                { ...captionTextStyle, color: C.secondary, fontVariant: ['tabular-nums'] },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {(useToolbarCompact() ? balanceSummary()?.compactText : balanceSummary()?.text) ?? ''}
            </Text>
          </If>
          <If when={windowSummary() !== null && useToolbarCompact()}>
            <Canvas
              accessibilityElementsHidden
              style={[{ width: 14, height: 14 }, { pointerEvents: 'none' }]}
              draw={(cx) => {
                const current = windowSummary();
                if (!current) return;
                cx.lineWidth = 1.5;
                cx.lineCap = 'round';
                cx.strokeStyle = C.pressed;
                cx.beginPath();
                cx.arc(7, 7, 5.5, 0, Math.PI * 2);
                cx.stroke();
                const start = -Math.PI / 2;
                const share = Math.max(0.04, current.remainingPercent / 100);
                cx.strokeStyle = toneColor();
                cx.beginPath();
                cx.arc(7, 7, 5.5, start, start + share * Math.PI * 2);
                cx.stroke();
              }}
            />
            <Text
              style={[
                { ...menuDetailTextStyle, color: toneColor(), fontVariant: ['tabular-nums'] },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {`${windowSummary()?.remainingPercent ?? 0}%`}
            </Text>
          </If>
          <If when={windowSummary() !== null && !useToolbarCompact()}>
            <View
              accessibilityElementsHidden
              style={{
                width: 24,
                height: 4,
                borderRadius: 2,
                backgroundColor: C.pressed,
                overflow: 'hidden',
              }}
            >
              <View
                style={{
                  width: `${windowSummary()?.remainingPercent ?? 0}%`,
                  height: 4,
                  borderRadius: 2,
                  backgroundColor: toneColor(),
                }}
              />
            </View>
            <Text
              style={[
                { ...menuDetailTextStyle, color: toneColor(), fontVariant: ['tabular-nums'] },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {windowWideText()}
            </Text>
          </If>
        </Button>
      }
    >
      <If when={props.sourceName()}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 8,
            flexShrink: 0,
          }}
        >
          <Text style={{ ...menuDetailTextStyle, fontWeight: fontWeights.medium, color: C.text }}>
            {props.sourceName()}
          </Text>
          <If when={props.refreshFailed()}>
            <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
              {tr('Last usage refresh failed')}
            </Text>
          </If>
        </View>
      </If>
      <Scroll style={{ minHeight: 0, flexShrink: 1 }}>
        <UsageLimitsList limits={props.limits} layout="compact" />
      </Scroll>
    </Popover>
  );
}

export function ComposerUsageLimits(props: {
  backend: () => ComposerBackend;
  model: () => string | null;
}) {
  const observation = useUsageLimits(() =>
    platform.idiom === 'terminal' || !composerToolbar.usageLimits()
      ? null
      : targetForBackend(props.backend()),
  );

  const limits = () => {
    const result = observation()?.reading.result;
    return result?.kind === 'ready' ? result.limits : [];
  };
  const summary = () =>
    summarizeComposerUsage(limits(), (value) => formatDecimal(value, 2), props.model());

  return (
    <If when={composerToolbar.usageLimits() && summary() !== null}>
      <ComposerUsagePopover
        sourceName={() => observation()?.sourceName ?? ''}
        refreshFailed={() => observation()?.reading.refreshFailed ?? false}
        limits={limits}
        summary={summary}
      />
    </If>
  );
}
