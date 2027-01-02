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
  nativeComponent,
  cleanup,
  effect,
  inputAction,
  keymap,
  platform,
  signal,
  Scroll,
  Text,
  View,
  type ViewRef,
} from 'nsh';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  Button,
  DisclosureChevron,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import type { SystemPermissionGrant } from '../../../../packages/plugin-sdk/src/generated/runtime';
import {
  createComputerPermissionSetup,
  nextPermission,
  type ComputerPermissionClient,
  type PermissionSetupState,
  type SystemPermissionRequest,
  type ComputerPermissionStatus,
} from './computerPermissionSetupState';
import { Icon } from './Icon';
import { LoadingIndicator, LoadingState } from './Loading';
import { tr } from './locale';
import { DialogFooter, DialogHeader } from './ModalDialog';
import { errorText, renderText } from './text';

// The native factory owns the trusted application URL; no path crosses from the UI.
const PermissionApplication = nativeComponent<
  {},
  {
    dragError: { message: string };
    dragStart: null;
  }
>('maka.permissionApplication', {
  props: [],
  events: ['dragError', 'dragStart'],
});
export type SystemPermissionDisplayGrant = SystemPermissionGrant | 'input_monitoring';

export const systemPermissionName = (grant: SystemPermissionDisplayGrant) => {
  switch (grant) {
    case 'accessibility':
      return tr('Accessibility');
    case 'input_monitoring':
      return tr('Input Monitoring');
    case 'screen_recording':
      return tr('Screen & System Audio Recording');
  }
};

function useInputTextStyle() {
  const theme = () => useResolvedTheme();
  const touch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
  return () => ({
    fontSize: touch() ? 16 : FONT_SIZES.body,
    lineHeight: theme().terminal ? 16 : touch() ? 22 : 20,
  });
}

export function PermissionDragRow(props: {
  application: string;
  onError(): void;
  onStart(): void;
}) {
  const theme = () => useResolvedTheme();
  const inputStyle = useInputTextStyle();
  const instruction = tr('permissionGuide.drag', { application: props.application });
  const toggle = tr('permissionGuide.listed');
  const cardSecondary = () =>
    resolveReadableToneForeground(
      theme().colors.secondary,
      theme().surfaces.group.background,
      theme(),
    );
  return (
    <View
      class="flex-row items-center gap-2"
      style={{
        minHeight: 72,
        paddingLeft: 68,
        paddingRight: 12,
        paddingVertical: 8,
        backgroundColor: theme().surfaces.group.background,
        borderRadius: resolveThemeNominalRadius(theme(), 10),
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.line,
      }}
      hoverStyle={{ borderColor: theme().colors.accent }}
    >
      <View class="flex-1 gap-1">
        <Text
          style={{
            ...inputStyle(),
            color: theme().colors.text,
            fontWeight: FONT_WEIGHTS.semibold,
          }}
        >
          {instruction}
        </Text>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: cardSecondary() }}>
          {toggle}
        </Text>
      </View>
      <Text style={{ color: cardSecondary(), fontSize: 20 }}>⠿</Text>
      <PermissionApplication
        style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0, cursor: 'grab' }}
        accessibilityLabel={instruction + ' ' + toggle}
        onDragStart={props.onStart}
        onDragError={({ message }) => {
          console.warn('Permission application drag failed:', message);
          props.onError();
        }}
      />
    </View>
  );
}

/** The same task surface is hosted in a desktop utility window or inline on terminal/non-window clients. */
export function ComputerPermissionSetup(props: {
  client: ComputerPermissionClient;
  request: SystemPermissionRequest;
  presentation: 'window' | 'inline';
  nativeApplicationDrag?: boolean;
  remote?: boolean;
  remoteComputer?: string;
  onClose?: () => Promise<void> | void;
  onOutcome?: (outcome: NonNullable<ComputerPermissionStatus['outcome']>) => void;
}) {
  const theme = () => useResolvedTheme();
  const inputStyle = useInputTextStyle();
  const model = signal<PermissionSetupState>({
    status: null,
    actions: [],
    operation: 'loading',
    active: null,
    attempted: [],
    error: null,
  });
  const help = signal(false);
  const closeError = signal<unknown | null>(null);
  const dragFailed = signal(false);
  let alive = true;
  let primary: ViewRef | undefined;
  let lastFocus: SystemPermissionGrant | null = null;
  const controller = createComputerPermissionSetup(props.client, (state) => {
    model.set(state);
    if (state.status?.outcome) props.onOutcome?.(state.status.outcome);
  });
  cleanup(() => {
    alive = false;
    controller.dispose();
  });
  effect(() => {
    void Promise.resolve().then(() => controller.refresh());
  });
  const status = () => model().status;
  const inWindow = props.presentation === 'window';
  if (inWindow && desktopAvailable) {
    cleanup(
      currentWindow().on('focusChange', ({ focused }) => {
        if (focused) void controller.refresh();
      }),
    );
  }
  const hostBg = () =>
    inWindow ? theme().surfaces.floating.background : theme().surfaces.sheet.background;
  const hostTone = (role: 'secondary' | 'muted' | 'danger' | 'success') => {
    const t = theme();
    const bg = hostBg();
    return resolveReadableToneForeground(t.colors[role], bg, t);
  };
  const helpLabelColor = () => {
    const t = theme();
    const bg = hostBg();
    return resolveReadableToneAcross(
      t.colors.secondary,
      [bg, resolveOpaqueLayer(t.states.hover, bg), resolveOpaqueLayer(t.states.press, bg)],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const request = () => props.request;
  const canRequest = () => !props.remote && status()?.requestable === true;
  const settled = () => !!status()?.outcome;
  const granted = () => status()?.outcome?.kind === 'system_permission_granted';
  const grants = () => request().grants;
  const ready = (grant: SystemPermissionGrant) =>
    status()?.grants.some((entry) => entry.grant === grant && entry.effective) ?? false;
  const next = () => nextPermission(status());
  const busy = () => model().operation !== 'idle';
  const awaitingSwitch = () => {
    const active = model().active;
    return (
      canRequest() &&
      !settled() &&
      active !== null &&
      active === next() &&
      model().attempted.includes(active)
    );
  };
  const showApplicationDrag = () => props.nativeApplicationDrag === true && awaitingSwitch();
  const close = async () => {
    closeError.set(null);
    try {
      await props.onClose?.();
    } catch (error) {
      if (alive) closeError.set(error);
    }
  };
  // This dedicated surface owns Escape even when a disabled primary releases focus.
  // NSH's keymap is local to its window, not an OS-wide shortcut.
  if (inWindow) keymap.bind('escape', () => void close(), { when: 'always' });
  effect(() => {
    // Focus once per real step, not on each poll. Return activates the focused semantic Button.
    const target = canRequest() ? next() : null;
    if (target && target !== lastFocus && !busy()) {
      lastFocus = target;
      dragFailed.set(false);
      help.set(false);
      primary?.focus();
    }
  });
  const content = (
    <View class="gap-4">
      <If when={!status() && !model().error}>
        <LoadingState label={tr('permissionSetup.loading')} />
      </If>
      <If when={status()}>
        <If when={awaitingSwitch() && !showApplicationDrag()}>
          <Text style={{ ...inputStyle(), color: hostTone('secondary') }}>
            {tr('permissionSetup.turnOn', { application: request().application })}
          </Text>
        </If>
        <If when={showApplicationDrag()}>
          <View class="gap-2">
            <PermissionDragRow
              application={request().application}
              onStart={() => dragFailed.set(false)}
              onError={() => {
                dragFailed.set(true);
                help.set(true);
              }}
            />
            <If when={dragFailed()}>
              <Text
                role="alert"
                style={{ ...resolveSecondaryTextStyle(theme()), color: hostTone('danger') }}
              >
                {tr('permissionSetup.dragFailed')}
              </Text>
            </If>
          </View>
        </If>
        <View
          style={{
            backgroundColor: theme().surfaces.group.background,
            borderRadius: resolveThemeNominalRadius(theme(), 8),
            paddingHorizontal: 12,
          }}
        >
          <Each of={grants()} key={(grant) => grant}>
            {(grant, index) => (
              <PermissionRow
                name={systemPermissionName(grant())}
                purpose={
                  grant() === 'accessibility'
                    ? tr('permissionSetup.accessibilityPurpose')
                    : tr('permissionSetup.screenPurpose')
                }
                index={index()}
                ready={ready(grant())}
                active={next() === grant()}
                busy={
                  !settled() &&
                  model().active === grant() &&
                  ['requesting', 'opening'].includes(model().operation)
                }
              />
            )}
          </Each>
        </View>
        <If when={!settled()}>
          <If when={props.remote || status()?.requestable === false}>
            <Text style={{ ...inputStyle(), color: hostTone('secondary') }}>
              {props.remote
                ? props.remoteComputer
                  ? tr('Grant access to {application} in System Settings on {computer}.', {
                      application: request().application,
                      computer: props.remoteComputer,
                    })
                  : tr('Grant access to {application} in System Settings on the remote computer.', {
                      application: request().application,
                    })
                : tr('permissionSetup.unavailable')}
            </Text>
          </If>
          <If when={!next()}>
            <View class="flex-row items-center gap-2">
              <Icon name="check" color={hostTone('success')} />
              <Text style={{ ...inputStyle(), color: hostTone('secondary'), flex: 1 }}>
                {tr('permissionSetup.verifying')}
              </Text>
            </View>
          </If>
          <If when={awaitingSwitch()}>
            <View class="gap-2">
              <Button
                emphasis="quiet"
                expanded={help()}
                accessibilityLabel={tr('permissionSetup.help')}
                onPress={() => help.set(!help())}
                style={{
                  alignSelf: 'flex-start',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  minHeight: 28,
                  paddingHorizontal: 4,
                  paddingVertical: 2,
                  borderRadius: resolveThemeNominalRadius(theme(), 6),
                }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <DisclosureChevron open={help()} size={12} />
                <Text style={{ ...inputStyle(), color: helpLabelColor() }}>
                  {tr('permissionSetup.help')}
                </Text>
              </Button>
              <If when={help()}>
                <If when={model().actions.includes('reveal_application')}>
                  <Text style={{ ...inputStyle(), color: hostTone('secondary') }}>
                    {tr('permissionSetup.helpBody')}
                  </Text>
                  <Button
                    emphasis="default"
                    label={tr('permissionSetup.finder')}
                    style={{ alignSelf: 'flex-start' }}
                    disabled={busy()}
                    onPress={() => void controller.open('reveal_application')}
                  />
                </If>
                <Text style={{ ...inputStyle(), color: hostTone('secondary') }}>
                  {tr('permissionSetup.restartHint')}
                </Text>
              </If>
            </View>
          </If>
        </If>
      </If>
      <If when={model().error || closeError()}>
        <View class="gap-2">
          <Text role="alert" style={{ ...inputStyle(), color: hostTone('danger') }}>
            {renderText(
              errorText(
                closeError() ?? model().error,
                'Could not update the computer permission request.',
              ),
            )}
          </Text>
          <If when={!status()}>
            <Button
              emphasis="default"
              label={tr('Retry')}
              style={{ alignSelf: 'flex-start' }}
              disabled={busy()}
              onPress={() => void controller.refresh()}
            />
          </If>
        </View>
      </If>
    </View>
  );
  return (
    <View
      class={inWindow ? 'flex-1 min-h-0 gap-4 p-4' : 'gap-4'}
      style={inWindow ? { backgroundColor: theme().surfaces.floating.background } : undefined}
    >
      <View class="flex-row items-start gap-2" style={{ flexShrink: 0 }}>
        <View class="flex-1 min-w-0">
          <DialogHeader
            wrapTitle
            title={
              settled()
                ? granted()
                  ? tr('permissionSetup.complete')
                  : tr('permissionSetup.closed')
                : tr('permissionSetup.title')
            }
            detail={
              settled()
                ? granted()
                  ? tr('permissionSetup.resumed')
                  : tr('permissionSetup.closedBody')
                : tr('permissionSetup.subtitle', { application: request().application })
            }
          />
        </View>
        <If when={!settled() && props.onClose}>
          <IconButton
            size="sm"
            icon="close"
            label={tr('permissionSetup.close')}
            onPress={() => void close()}
          />
        </If>
      </View>
      {inWindow ? <Scroll class="flex-1 min-h-0">{content}</Scroll> : content}
      <View class="gap-2" style={{ flexShrink: 0 }}>
        <If when={!settled() && inWindow}>
          <Text style={{ ...resolveSecondaryTextStyle(theme()), color: hostTone('muted') }}>
            {tr('permissionSetup.closeHint')}
          </Text>
        </If>
        <DialogFooter>
          <If when={!settled()}>
            <Button
              emphasis="quiet"
              label={
                model().operation === 'cancelling'
                  ? tr('permissionSetup.cancelling')
                  : tr('permissionSetup.cancel')
              }
              disabled={model().operation === 'cancelling'}
              onPress={() => void controller.cancel()}
            />
          </If>
          <If when={!settled() && canRequest() && next()}>
            <Button
              ref={(node) => {
                primary = node;
              }}
              emphasis="primary"
              label={tr(
                model().attempted.includes(next()!)
                  ? 'permissionSetup.openSettings'
                  : 'permissionSetup.enable',
                { permission: systemPermissionName(next()!) },
              )}
              style={{ maxWidth: '100%' }}
              disabled={
                busy() ||
                (model().attempted.includes(next()!) && !model().actions.includes(next()!))
              }
              onPress={inputAction(
                (grant: SystemPermissionGrant) => void controller.enable(grant),
                next()!,
              )}
            />
          </If>
          <If when={settled() && props.onClose}>
            <Button
              autoFocus
              emphasis="primary"
              label={tr('permissionSetup.done')}
              onPress={() => void close()}
            />
          </If>
        </DialogFooter>
      </View>
    </View>
  );
}

function PermissionRow(props: {
  name: string;
  purpose: string;
  index: number;
  ready: boolean;
  active: boolean;
  busy: boolean;
}) {
  const theme = () => useResolvedTheme();
  const inputStyle = useInputTextStyle();
  const cardTone = (role: 'muted' | 'secondary' | 'success') =>
    resolveReadableToneForeground(theme().colors[role], theme().surfaces.group.background, theme());
  return (
    <View
      class="flex-row gap-3 py-2"
      style={
        props.index > 0
          ? { borderTopWidth: theme().geometry.lineWidth, borderTopColor: theme().colors.lineSoft }
          : undefined
      }
    >
      <View class="w-4 h-5 items-center justify-center" accessibilityElementsHidden>
        <If
          when={props.ready}
          else={
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: cardTone('muted'),
                fontVariant: ['tabular-nums'],
              }}
            >
              {props.index + 1}
            </Text>
          }
        >
          <Icon name="check" color={cardTone('success')} />
        </If>
      </View>
      <View class="flex-1 min-w-0 gap-1">
        <Text
          style={{
            ...inputStyle(),
            color: theme().colors.text,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {props.name}
        </Text>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: cardTone('secondary') }}>
          {props.purpose}
        </Text>
        <View class="flex-row items-center gap-2">
          <If when={props.busy}>
            <LoadingIndicator />
          </If>
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: props.ready ? cardTone('success') : cardTone('muted'),
            }}
          >
            {props.ready
              ? tr('permissionSetup.ready')
              : props.busy
                ? tr('permissionSetup.waitingForMac')
                : props.active
                  ? tr('permissionSetup.notEnabled')
                  : tr('permissionSetup.next')}
          </Text>
        </View>
      </View>
    </View>
  );
}
