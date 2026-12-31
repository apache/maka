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
import {
  Button,
  createUiThemeAdapter,
  EmptyState,
  ListRow,
  MakaUiProvider,
  ModalDialog,
  presetLooks,
  resolveTheme,
  Section,
  SegmentedControl,
  Select,
  Switch,
  TextField,
  UiIcon,
  UI_RUNTIME_CONTRACT_VERSION,
  useResolvedTheme,
  useUiOverlays,
  useUiRuntime,
  useUiShared,
  type UiRuntimeContract,
} from '@maka-agent/ui';
import type { UiContext, UiHost, UiToolkit } from '@maka-agent/plugin-sdk';
import { BrowserToolCard } from '../../../../../plugins/application/stage-browser/ui/BrowserToolCard';

function makeRuntime(
  tag: string,
  dark: boolean,
  locale: string,
  onToast: (msg: string) => void,
  options?: { readonly rtl?: boolean; readonly reducedMotion?: boolean },
): UiToolkit<JSX.Element> {
  const rtl = Boolean(options?.rtl);
  const reducedMotion = Boolean(options?.reducedMotion);
  const resolved = () =>
    resolveTheme({
      look: dark ? presetLooks.paper : null,
      environment: { systemColorScheme: dark ? 'dark' : 'light', os: 'macos', idiom: 'desktop' },
      accessibility: { reducedMotion },
    });
  const toast: UiToolkit<JSX.Element>['toast'] = (input) => onToast(`${tag}:${input.message}`);
  return {
    contractVersion: UI_RUNTIME_CONTRACT_VERSION,
    theme: createUiThemeAdapter(resolved),
    icon(name) {
      return <Text testID={`icon-${tag}-${name}`}>{tag + ':' + name}</Text>;
    },
    toast,
    overlays: {
      toast,
      hasOpenModal: () => false,
      trackModalSurface: () => () => {},
      holdHoverSidebar: () => () => {},
    },
    shared: {
      locale: () => locale,
      isRtl: () => rtl,
      highContrast: () => false,
      reducedMotion: () => reducedMotion,
      uiScale: () => 1,
      isTouchIdiom: () => false,
    },
  };
}

// Type-level compile assertion: public UiToolkit<JSX.Element> is directly assignable to
// UiRuntimeContract<JSX.Element> with ZERO casts.
function assertDirectContractAssignability(
  ui: UiToolkit<JSX.Element>,
): UiRuntimeContract<JSX.Element> {
  return ui;
}

function NestedProbe(props: { testID: string; onToastLog(msg: string): void }) {
  // Hooks invoked synchronously during component setup MUST see the enclosing MakaUiProvider.
  const runtime = useUiRuntime();
  const overlays = useUiOverlays();
  const shared = useUiShared();
  const setupLocale = shared.locale();
  const setupAppearance = useResolvedTheme().appearance;
  const setupVersion = runtime.contractVersion ?? 0;

  return (
    <View testID={props.testID}>
      <Text testID={`${props.testID}-summary`}>
        {`${setupLocale}|${setupAppearance}|v${setupVersion}`}
      </Text>
      <UiIcon name="globe" size={14} />
      <Button
        testID={`${props.testID}-toast-btn`}
        emphasis="quiet"
        label="Fire toast"
        onPress={() => {
          overlays.toast({ message: 'ping' });
          props.onToastLog('clicked');
        }}
      />
    </View>
  );
}

function StandaloneConsumer(props: { id: string; onDispose?: () => void }) {
  if (props.onDispose) {
    cleanup(props.onDispose);
  }
  return (
    <Text testID={`standalone-${props.id}`}>
      {`standalone-${props.id}|${useResolvedTheme().appearance}|${useResolvedTheme().reducedMotion ? 'rm' : 'motion'}`}
    </Text>
  );
}

mount(() => {
  const standaloneFirstMounted = signal(false);
  const standaloneFirstDisposed = signal(false);
  const standalonePersistentMounted = signal(false);
  const standaloneSecondMounted = signal(false);
  const lastToast = signal('none');
  const switchChecked = signal(false);
  const rtlSwitchChecked = signal(false);
  const ltrThumbX = signal('unset');
  const rtlThumbX = signal('unset');
  const selectedChoice = signal<string | null>('alpha');
  const segment = signal<'a' | 'b'>('a');
  const fieldText = signal('hello');
  const clearEvents = signal(0);
  const modalOpen = signal(false);
  const modalClosed = signal(0);

  const outerUi = assertDirectContractAssignability(
    makeRuntime('OUTER', false, 'en', (msg) => lastToast.set(msg)),
  );
  const innerUi = assertDirectContractAssignability(
    makeRuntime('INNER', true, 'zh-CN', (msg) => lastToast.set(msg)),
  );
  const rtlReducedUi = assertDirectContractAssignability(
    makeRuntime('RTL', false, 'ar', (msg) => lastToast.set(msg), {
      rtl: true,
      reducedMotion: true,
    }),
  );

  const wrapLazy = (ui: UiToolkit<JSX.Element>, render: () => JSX.Element): JSX.Element => (
    <MakaUiProvider runtime={ui}>{render()}</MakaUiProvider>
  );

  const fakeContext = {
    ui: innerUi,
  } as unknown as UiContext<UiHost, JSX.Element>;

  return (
    <View style={{ flexDirection: 'row', alignItems: 'flex-start' }}>
      <MakaUiProvider runtime={outerUi}>
        <View style={{ width: 520, padding: 12, gap: 10 }}>
          <Text testID="last-toast">{lastToast()}</Text>
          <NestedProbe testID="outer-probe" onToastLog={() => {}} />
          {wrapLazy(innerUi, () => (
            <NestedProbe testID="inner-probe" onToastLog={() => {}} />
          ))}
          <BrowserToolCard
            context={fakeContext}
            uiContext={fakeContext}
            field="result"
            value={{ ok: true, url: 'https://example.com', title: 'Example Page' }}
            sessionId="s1"
            through={1}
            tool={{
              toolUseId: 'c1',
              call: null,
              result: null,
            }}
            userScroll={() => false}
            t={Object.assign((key: string) => key, { keywords: () => [] })}
            openInBrowser={() => {}}
          />
          <Switch
            testID="test-switch"
            checked={switchChecked()}
            onChange={(v) => switchChecked.set(v)}
            label="Toggle me"
            description="Click label to toggle"
            thumb={
              <View
                testID="switch-thumb-marker"
                style={{ width: 10, height: 10 }}
                onPress={(e) => ltrThumbX.set(`ltrX:${Math.round(e.pagePosition.x)}`)}
              />
            }
          />
          <Text testID="switch-state">{switchChecked() ? 'on' : 'off'}</Text>
          <Text testID="ltr-thumb-x">{ltrThumbX()}</Text>
          {wrapLazy(rtlReducedUi, () => (
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Switch
                testID="rtl-switch"
                checked={rtlSwitchChecked()}
                onChange={(v) => rtlSwitchChecked.set(v)}
                label="RTL toggle"
                thumb={
                  <View
                    testID="rtl-switch-thumb-marker"
                    style={{ width: 10, height: 10 }}
                    onPress={(e) => rtlThumbX.set(`rtlX:${Math.round(e.pagePosition.x)}`)}
                  />
                }
              />
              <Text testID="rtl-thumb-x">{rtlThumbX()}</Text>
            </View>
          ))}
          <Select
            testID="test-select"
            options={[
              { value: 'alpha', label: 'Alpha' },
              { value: 'beta', label: 'Beta' },
            ]}
            value={selectedChoice()}
            onChange={(v) => selectedChoice.set(v)}
          />
          <SegmentedControl
            options={[
              { value: 'a', label: 'Tab A', count: 3 },
              { value: 'b', label: 'Tab B', count: 12 },
            ]}
            value={segment()}
            onChange={(v) => segment.set(v)}
          />
          <Section title="Rows">
            <ListRow title="Row 1" onPress={() => {}} divider />
            <ListRow title="Delete" tone="danger" onPress={() => {}} />
          </Section>
          <TextField
            label="Query"
            value={fieldText()}
            clearable
            clearLabel="Clear query"
            onChange={(v) => fieldText.set(v)}
            onChangeEvent={() => clearEvents.set(clearEvents() + 1)}
          />
          <Text testID="field-state">{`${fieldText()}|${clearEvents()}`}</Text>
          <EmptyState
            surface="canvas"
            title="Nothing here"
            description="Sidebar empty"
            actions={[
              { label: 'Open modal', emphasis: 'quiet', onPress: () => modalOpen.set(true) },
            ]}
          />
          <Text testID="modal-closed">{`closed:${modalClosed()}`}</Text>
          <ModalDialog
            open={modalOpen()}
            title="Confirm"
            backdropTestID="test-modal-scrim"
            onClose={() => modalClosed.set(modalClosed() + 1)}
            onCancel={() => modalOpen.set(false)}
          >
            <Text>Dialog body</Text>
          </ModalDialog>
        </View>
      </MakaUiProvider>
      <View
        testID="standalone-fallback-harness"
        style={{ flexDirection: 'column', gap: 6, padding: 12 }}
      >
        <View
          testID="standalone-mount-first"
          onPress={() => {
            standaloneFirstMounted.set(true);
            standalonePersistentMounted.set(true);
          }}
        >
          <Text>MountFirst</Text>
        </View>
        <View testID="standalone-unmount-first" onPress={() => standaloneFirstMounted.set(false)}>
          <Text>UnmountFirst</Text>
        </View>
        <View testID="standalone-mount-second" onPress={() => standaloneSecondMounted.set(true)}>
          <Text>MountSecond</Text>
        </View>
        <Text testID="standalone-first-disposed">
          {standaloneFirstDisposed() ? 'first-disposed|yes' : 'first-disposed|no'}
        </Text>
        {standaloneFirstMounted() ? (
          <StandaloneConsumer id="first" onDispose={() => standaloneFirstDisposed.set(true)} />
        ) : null}
        {standalonePersistentMounted() ? <StandaloneConsumer id="persistent" /> : null}
        {standaloneSecondMounted() ? <StandaloneConsumer id="second" /> : null}
      </View>
    </View>
  );
});
