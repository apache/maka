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
  computed,
  effect,
  platform,
  safeAreaInsets,
  Scroll,
  type ScrollRef,
  signal,
  Text,
  untracked,
  View,
  token,
  type JSX,
} from 'nsh';
import { AlertDialog, Input, MenuButton, NavPage, Presence, Switch as BaseSwitch } from 'nsh/base';
import { Switch as NativeSwitch } from 'nsh-system-controls';
import { tr } from '../../locale';
import { ComputerTitle, OfflineComputer } from './ComputerContext';
import { hostById, isHostConnected } from '../../state/hostPool';
import { choiceMenuItems, type MenuOption } from '../../state/modelMenu';
import type { SettingsWork } from '../../state/settings/rpc';
import { motion, type } from '../../theme/tokens';
import { ActionButton, BannerNotice, GroupDivider, GroupRow, ScreenHeader } from '../../ui';

import { ListSkeleton } from '../../ui/Skeleton';

export interface SettingsPageProps {
  rootId: string;
  onBack: () => void;
  backLabel?: string;
  active?: () => boolean;
}

export function SettingsForm(
  props: SettingsPageProps & {
    title: string;
    work: SettingsWork;
    ready: boolean;
    initialList?: boolean;
    reload: () => void;
    refreshable?: boolean;
    stale?: boolean;
    dirty?: boolean;
    save?: () => void;
    saveDisabled?: boolean;
    children?: JSX.Element;
  },
) {
  const insets = safeAreaInsets();
  let scroll: ScrollRef | undefined;
  const online = () => isHostConnected(props.rootId);
  const saveDisabled = () =>
    !online() ||
    !props.ready ||
    props.work.busy() ||
    props.dirty === false ||
    props.stale === true ||
    props.saveDisabled === true;
  const displayedError = signal(untracked(() => props.work.error()));
  effect(() => {
    const next = props.work.error();
    if (next) displayedError.set(next);
    if (!online() || next || props.stale) scroll?.scrollTo({ y: 0, animated: false });
  });
  const back = async () => {
    if (!props.dirty) return props.onBack();
    const current = props.work.fence();
    const { action } = await AlertDialog.show({
      title: tr('Discard changes?'),
      actions: [
        { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        { id: 'discard', label: tr('Discard'), role: 'destructive' },
      ],
    });
    if (current() && action === 'discard') props.onBack();
  };
  const backLabel = () => props.backLabel ?? hostById(props.rootId)?.hostName ?? tr('Settings');
  const workingInBar = () =>
    platform.os === 'ios' && props.save !== undefined && props.ready && props.work.busy();
  return (
    <NavPage
      title={props.title}
      headerTitle={<ComputerTitle rootId={props.rootId} title={props.title} />}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      popOnBack={!props.dirty}
      onBackPress={() => {
        if (props.dirty) void back();
      }}
      ios={{
        headerRightItems: props.save
          ? [
              {
                key: 'save',
                ...(workingInBar()
                  ? { label: tr('Working…') }
                  : { systemItem: 'save', label: tr('Save') }),
                disabled: saveDisabled(),
                onPress: props.save,
              },
            ]
          : [],
      }}
      header={
        <ScreenHeader title={props.title} backLabel={backLabel()} onBack={() => void back()} />
      }
      style={{ flex: 1 }}
    >
      <Scroll
        ref={(ref) => (scroll = ref)}
        style={{ flex: 1, backgroundColor: token('grouped-bg') }}
        refreshing={props.refreshable && props.work.busy()}
        onRefresh={props.refreshable ? props.reload : undefined}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
        contentStyle={{
          paddingTop: 16,
          paddingBottom: Math.max(insets().bottom, 20) + 24,
        }}
      >
        <If when={online()} else={<OfflineComputer rootId={props.rootId} />}>
          <Presence
            when={Boolean(props.work.error())}
            onClose={() => {
              if (!props.work.error()) displayedError.set('');
            }}
            class={`transition-[opacity,transform] duration-${motion.indicatorIn} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`}
            startingClass="opacity-0 -translate-y-[4px]"
            endingClass={`opacity-0 duration-${motion.indicatorOut}`}
            style={{ pointerEvents: Boolean(props.work.error()) ? 'auto' : 'none' }}
          >
            <BannerNotice
              title={displayedError()}
              tone="destructive"
              actionLabel={
                !props.ready ? tr('Retry') : !props.dirty && !props.save ? tr('Refresh') : undefined
              }
              onAction={() => {
                if (props.work.error()) props.reload();
              }}
            />
          </Presence>
          <If when={!props.ready && !props.work.busy() && !props.work.error()}>
            <BannerNotice
              title={tr('Unavailable')}
              actionLabel={tr('Retry')}
              onAction={props.reload}
            />
          </If>
          <If when={props.work.busy() && !props.refreshable && !workingInBar()}>
            <If
              when={props.initialList && !props.ready}
              else={
                <View style={{ paddingHorizontal: 16, paddingBottom: 12 }}>
                  <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                    {props.ready ? tr('Working…') : tr('Loading…')}
                  </Text>
                </View>
              }
            >
              <ListSkeleton compact />
            </If>
          </If>
          <If when={props.ready}>
            <If when={props.stale}>
              <BannerNotice
                tone="warning"
                title={tr('These settings changed elsewhere. Reload before saving again.')}
                actionLabel={props.work.busy() ? undefined : tr('Refresh')}
                onAction={props.reload}
              />
            </If>
            {props.children}
            <If when={platform.os !== 'ios' && props.save}>
              <View style={{ paddingHorizontal: 16 }}>
                <ActionButton
                  title={tr('Save')}
                  disabled={saveDisabled()}
                  onPress={() => props.save?.()}
                />
              </View>
            </If>
          </If>
        </If>
      </Scroll>
    </NavPage>
  );
}

export function SettingField(props: {
  label: string;
  value: string;
  placeholder?: string;
  edit: (value: string) => void;
  multiline?: boolean;
  secret?: boolean;
  disabled?: boolean;
  keyboard?: 'number-pad' | 'url';
  divider?: boolean;
}) {
  return (
    <View>
      <View
        style={{
          paddingHorizontal: 16,
          paddingVertical: 10,
          gap: 6,
        }}
      >
        <Text style={{ ...type.footnote, color: token('muted-foreground') }}>{props.label}</Text>
        <Input
          accessibilityLabel={props.label}
          value={props.value}
          placeholder={props.placeholder}
          multiline={props.multiline}
          masked={props.secret}
          disabled={props.disabled}
          keyboardType={props.keyboard}
          onChange={({ value }) => props.edit(value)}
          style={{
            ...(props.multiline ? type.mono : type.body),
            minHeight: props.multiline ? 110 : 34,
            color: token('foreground'),
          }}
        />
      </View>
      <If when={props.divider}>
        <GroupDivider inset={16} />
      </If>
    </View>
  );
}

export function SettingSwitchControl(props: {
  accessibilityLabel: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <If
      when={platform.os === 'ios'}
      else={
        <BaseSwitch
          accessibilityLabel={props.accessibilityLabel}
          checked={props.checked}
          disabled={props.disabled}
          onChange={({ checked }) => props.onChange(checked)}
          hitSlop={6}
          style={{
            flexShrink: 0,
            borderRadius: 9999,
            alignItems: 'center',
            justifyContent: 'center',
            opacity: props.disabled ? 0.45 : 1,
          }}
          trackClass={`w-[44px] h-[26px] p-[2px] rounded-full flex-row items-center checked:justify-end transition-colors duration-${motion.release} motion-reduce:transition-none`}
          trackStyle={{
            backgroundColor: props.checked ? token('success') : token('surface-muted'),
          }}
          thumbClass={`size-[22px] rounded-full transition-transform duration-${motion.release} motion-reduce:transition-none`}
          thumbStyle={{ backgroundColor: token('primary-foreground') }}
        />
      }
    >
      <NativeSwitch
        accessibilityLabel={props.accessibilityLabel}
        checked={props.checked}
        disabled={props.disabled}
        onChange={({ checked }) => props.onChange(checked)}
        style={{ accentColor: token('success') }}
      />
    </If>
  );
}

export function SettingSwitch(props: {
  title: string;
  checked: boolean;
  disabled?: boolean;
  divider?: boolean;
  change: (checked: boolean) => void;
}) {
  return (
    <GroupRow
      title={props.title}
      disabled={props.disabled}
      divider={props.divider}
      accessible={false}
      trailing={
        <SettingSwitchControl
          accessibilityLabel={props.title}
          checked={props.checked}
          disabled={props.disabled}
          onChange={props.change}
        />
      }
    />
  );
}

export function SettingChoice<T extends string>(props: {
  title: string;
  value: T;
  options: readonly MenuOption<T>[];
  multiline?: boolean;
  disabled?: boolean;
  divider?: boolean;
  change: (value: T) => void;
}) {
  const label = computed(() => {
    const option = props.options.find((item) => item.id === props.value);
    if (option?.source) return `${option.source.label} · ${option.source.name}`;
    return option?.label ?? (props.value ? tr('Unavailable') : '');
  });
  return (
    <MenuButton
      title={props.title}
      accessibilityLabel={props.multiline && label() ? `${props.title}, ${label()}` : props.title}
      disabled={props.disabled}
      items={choiceMenuItems(props.options, props.value)}
      onSelect={({ id }) => {
        const option = props.options.find((item) => item.id === id);
        if (option) props.change(option.id);
      }}
    >
      <GroupRow
        title={props.title}
        multiline={props.multiline}
        subtitle={props.multiline ? label() : undefined}
        value={props.multiline ? undefined : label()}
        divider={props.divider}
        chevron
        disabled={props.disabled}
      />
    </MenuButton>
  );
}

export function SettingStatus(props: {
  label: string;
  tone: 'success' | 'warning' | 'destructive' | 'muted-foreground';
}) {
  return (
    <Text style={{ ...type.footnote, color: token(props.tone), flexShrink: 1, numberOfLines: 1 }}>
      {props.label}
    </Text>
  );
}

export async function confirmDeleteApiKey() {
  const { action } = await AlertDialog.show({
    title: tr('Delete API key'),
    actions: [
      { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      { id: 'delete', label: tr('Delete'), role: 'destructive' },
    ],
  });
  return action === 'delete';
}

export async function confirmSettingAction(
  title: string,
  label: string,
  destructive = true,
  description?: string,
) {
  const { action } = await AlertDialog.show({
    title,
    description,
    actions: [
      { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
      { id: 'accept', label, role: destructive ? 'destructive' : 'default' },
    ],
  });
  return action === 'accept';
}
