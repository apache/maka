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
  Canvas,
  Image,
  LayoutAnimation,
  Path2D,
  reduceMotion,
  signal,
  untracked,
  type InputRef,
  Text,
  View,
  type JSX,
} from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  MOTION_TOKENS,
  PILL,
  darkBackground,
  resolveFocusRingStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadableToneForeground,
  resolveSecondaryTextStyle,
  resolveSectionHeaderStyle,
  resolveSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type { QuickIcon } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { Icon } from './Icon';

/** The height controls in the bar center on, however tall its input grows. */
export const QUICK_BAR_SLOT = 40;
/** Fixed, so the launcher can place the selection without measuring rows. */
export const QUICK_ROW_HEIGHT = 36;
export const QUICK_SECTION_HEIGHT = 28;

export const quickBarStyle = {
  flexDirection: 'row',
  alignItems: 'flex-start',
  gap: 8,
  minHeight: 56,
  paddingVertical: 8,
  paddingHorizontal: 16,
} as const;

export const quickRowStyle = () => {
  const theme = useResolvedTheme();
  return {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 8,
    paddingHorizontal: 8,
    borderRadius: resolveThemeNominalRadius(theme, 8),
  } as const;
};

export function QuickKeycap(props: { label: string }) {
  const theme = () => useResolvedTheme();
  return (
    <View
      style={{
        paddingHorizontal: 6,
        paddingVertical: 2,
        borderRadius: resolveThemeNominalRadius(theme(), 4),
        backgroundColor: theme().surfaces.group.background,
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
      }}
    >
      <Text
        style={{
          fontSize: FONT_SIZES.caption,
          lineHeight: 16,
          fontWeight: FONT_WEIGHTS.medium,
          color: resolveReadableToneForeground(
            theme().colors.secondary,
            theme().surfaces.group.background,
            theme(),
          ),
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function QuickSectionTitle(props: { title: string }) {
  const theme = () => useResolvedTheme();
  return (
    <Text
      style={{
        ...resolveSectionHeaderStyle(theme(), 'floating'),
        height: QUICK_SECTION_HEIGHT,
        lineHeight: QUICK_SECTION_HEIGHT,
        paddingHorizontal: 8,
        numberOfLines: 1,
        textOverflow: 'ellipsis',
      }}
    >
      {props.title}
    </Text>
  );
}

export function QuickRow(props: {
  label: string;
  title: string;
  pluginName?: string | undefined;
  detail?: string | undefined;
  trailing?: string | undefined;
  /** Lightweight text tag such as an explicit user alias or item status. */
  tag?: string | undefined;
  /** Keyboard shortcut shown in a keycap (e.g. Mod+1..9 or a bound command shortcut). */
  keycap?: string | undefined;
  icon: QuickIcon | 'maka';
  image?: string | undefined;
  previewRow?: boolean;
  pinned?: boolean | undefined;
  unread: boolean;
  selected: boolean;
  onPress(): void;
}) {
  const theme = () => useResolvedTheme();
  const rowTone = (role: 'muted' | 'accentText' | 'text') => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(t.surfaces.floating.states.hover, bg),
        resolveOpaqueLayer(t.surfaces.floating.states.press, bg),
        resolveOpaqueLayer(t.surfaces.floating.states.selected, bg),
      ],
      { dark: t.dark, highContrast: t.highContrast },
    );
  };
  const tagBg = () => (props.selected ? theme().surfaces.group.background : theme().colors.raised);
  const tagColor = () => {
    const t = theme();
    const bg = tagBg();
    return resolveReadableToneForeground(props.selected ? t.colors.secondary : t.colors.muted, bg, {
      dark: darkBackground(bg),
      highContrast: t.highContrast,
    });
  };
  return (
    <Button
      emphasis="quiet"
      accessibilityLabel={props.label}
      selected={props.selected}
      onPress={props.onPress}
      style={[
        quickRowStyle(),
        {
          height: QUICK_ROW_HEIGHT,
          minHeight: QUICK_ROW_HEIGHT,
          paddingVertical: 0,
          justifyContent: 'flex-start',
          ...(props.selected ? resolveSelectedRowStyle(theme(), 'floating') : {}),
        },
      ]}
      focusStyle={resolveFocusRingStyle(theme())}
    >
      <If
        when={props.image !== undefined}
        else={
          <If
            when={props.icon === 'maka'}
            else={
              <Icon
                name={props.icon as QuickIcon}
                color={props.selected ? rowTone('text') : rowTone('muted')}
                size={16}
                filled={props.selected}
              />
            }
          >
            <MakaMark />
          </If>
        }
      >
        <Image
          src={props.image!}
          style={[
            {
              width: 20,
              height: 20,
              marginHorizontal: -2,
              borderRadius: resolveThemeNominalRadius(theme(), 4),
              flexShrink: 0,
            },
            { objectFit: 'contain' },
          ]}
        />
      </If>
      <Text
        style={{
          fontSize: FONT_SIZES.body,
          lineHeight: theme().terminal ? 16 : 20,
          flexShrink: 1,
          minWidth: 0,
          maxWidth: props.pluginName ? '50%' : props.previewRow ? '86%' : '60%',
          fontWeight: props.selected ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
          color: rowTone('text'),
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {props.title}
      </Text>
      <If when={props.pluginName !== undefined}>
        <Text
          style={{
            fontSize: FONT_SIZES.small,
            lineHeight: 16,
            color: rowTone('muted'),
            maxWidth: '24%',
            flexShrink: 1,
            minWidth: 0,
            numberOfLines: 1,
            textOverflow: 'ellipsis',
          }}
        >
          {props.pluginName}
        </Text>
      </If>
      <Text
        style={{
          ...resolveSecondaryTextStyle(theme()),
          flex: 1,
          minWidth: 0,
          color: rowTone('muted'),
          numberOfLines: 1,
          textOverflow: 'ellipsis',
        }}
      >
        {props.detail ?? ''}
      </Text>
      <If when={props.pinned}>
        <Icon name="pin" size={12} color={rowTone('accentText')} />
      </If>
      <If when={props.unread}>
        <View
          style={{
            width: 6,
            height: 6,
            borderRadius: 3,
            flexShrink: 0,
            backgroundColor: theme().colors.accent,
          }}
        />
      </If>
      <If
        when={props.tag !== undefined || props.keycap !== undefined || props.trailing !== undefined}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            flexShrink: 0,
          }}
        >
          <If when={props.tag !== undefined}>
            <Text
              style={{
                fontSize: FONT_SIZES.caption,
                lineHeight: 16,
                color: tagColor(),
                paddingHorizontal: 5,
                paddingVertical: 1,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
                backgroundColor: tagBg(),
                flexShrink: 0,
              }}
            >
              {props.tag}
            </Text>
          </If>
          <If when={props.keycap !== undefined}>
            <QuickKeycap label={props.keycap!} />
          </If>
          <If when={props.trailing !== undefined}>
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                lineHeight: 16,
                flexShrink: 0,
                color: rowTone('muted'),
              }}
            >
              {props.trailing}
            </Text>
          </If>
        </View>
      </If>
    </Button>
  );
}

export function QuickFooter(props: {
  action: string;
  title: string;
  menu?: JSX.Element | undefined;
  menuOpen?: boolean;
  onAction?: (() => void) | undefined;
}) {
  const theme = () => useResolvedTheme();
  // Read when drawn: the theme can change while the launcher is open.
  const footerTone = (role: 'muted' | 'secondary') => {
    const t = theme();
    const bg = t.surfaces.group.background;
    const raw = t.surfaces.group.foregrounds[role];
    return resolveReadableToneAcross(
      raw,
      [
        bg,
        resolveOpaqueLayer(t.surfaces.group.states.hover, bg),
        resolveOpaqueLayer(t.surfaces.group.states.press, bg),
      ],
      { dark: darkBackground(bg), highContrast: t.highContrast },
    );
  };
  const hint = () => ({ fontSize: FONT_SIZES.small, lineHeight: 16, color: footerTone('muted') });
  return (
    <View
      desktop={{ windowDrag: true }}
      style={{
        flexDirection: 'row',
        justifyContent: 'flex-end',
        alignItems: 'center',
        gap: 8,
        height: 36,
        paddingLeft: 16,
        paddingRight: props.menuOpen ? 0 : 16,
        backgroundColor: theme().surfaces.group.background,
        borderTopWidth: theme().geometry.lineWidth,
        borderTopColor: theme().colors.lineSoft,
      }}
    >
      <Text style={{ ...hint(), flex: 1, minWidth: 0, numberOfLines: 1, textOverflow: 'ellipsis' }}>
        {props.title === props.action ? '' : props.title}
      </Text>
      <If when={props.action !== ''}>
        <If
          when={props.onAction}
          else={
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
              <Text style={hint()}>{props.action}</Text>
              <QuickKeycap label="↵" />
            </View>
          }
        >
          <Button
            emphasis="quiet"
            accessibilityLabel={props.action}
            onPress={() => props.onAction?.()}
            style={{
              height: 28,
              minHeight: 28,
              paddingHorizontal: 8,
              paddingVertical: 0,
              borderRadius: resolveThemeNominalRadius(theme(), PILL),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <Text
              style={{
                ...hint(),
                fontWeight: FONT_WEIGHTS.medium,
                color: footerTone('secondary'),
              }}
            >
              {props.action}
            </Text>
            <QuickKeycap label="↵" />
          </Button>
        </If>
        <If when={Boolean(props.menu)}>
          <View style={{ width: 1, height: 12, backgroundColor: theme().colors.lineSoft }} />
        </If>
      </If>
      {props.menu}
    </View>
  );
}

export const quickInputStyle = () => {
  const theme = useResolvedTheme();
  return {
    fontSize: FONT_SIZES.title,
    lineHeight: 24,
    padding: 0,
    color: theme.colors.text,
    placeholderColor: theme.colors.muted,
    backgroundColor: 'transparent',
  } as const;
};

const mark = new Path2D('M6.1 1.3h3.8 M1.35 14.35 8 3.55l6.65 10.8 M4.95 8.5 8 13.6l3.05-5.1');

export function MakaMark(props: { size?: number }) {
  const theme = () => useResolvedTheme();
  const size = () => props.size ?? 16;
  return (
    <Canvas
      accessibilityElementsHidden
      style={[{ width: size(), height: size(), flexShrink: 0 }, { pointerEvents: 'none' }]}
      draw={(context) => {
        context.scale(size() / 16, size() / 16);
        context.strokeStyle = theme().colors.brand;
        context.lineWidth = 1.45;
        context.lineCap = 'round';
        context.lineJoin = 'round';
        context.stroke(mark);
      }}
    />
  );
}

/** The mark a new conversation leads with: Maka's strokes in ink, fading toward the greeting
 * under it so the words lead. */
export function HeroMark(props: { size: number; testID?: string }) {
  const theme = () => useResolvedTheme();
  return (
    <Canvas
      testID={props.testID}
      accessibilityElementsHidden
      style={[{ width: props.size, height: props.size, flexShrink: 0 }, { pointerEvents: 'none' }]}
      draw={(context) => {
        context.scale(props.size / 16, props.size / 16);
        const fade = context.createLinearGradient(0, 1, 0, 15);
        fade.addColorStop(0, withAlpha(theme().colors.muted, 0.9));
        fade.addColorStop(1, withAlpha(theme().colors.muted, 0));
        context.strokeStyle = fade;
        context.lineWidth = 1.6;
        context.lineCap = 'round';
        context.lineJoin = 'round';
        context.stroke(mark);
      }}
    />
  );
}

/** Size short launcher chats to their rows. Long histories keep their virtual scrolling window. */
export function compactTranscriptSize() {
  const measured = signal<ReadonlyMap<string, number>>(new Map());
  return {
    height(count: number, keyAt: (index: number) => string) {
      if (!count) return 0;
      if (count > 16) return 400;
      let height = 32; // The list has 16 pt of padding at each end.
      for (let index = 0; index < count; index++) {
        height += measured().get(keyAt(index)) ?? 96;
      }
      return Math.min(height, 400);
    },
    measure(key: string, height: number) {
      const current = untracked(measured);
      if (current.get(key) === height) return;
      const next = new Map(current);
      next.delete(key);
      next.set(key, height);
      if (next.size > 32) next.delete(next.keys().next().value!);
      measured.set(next);
    },
  };
}

/** Shared input and trailing actions for a conversation inside the launcher. */
export function CompactInputBar(props: {
  attach?(node: InputRef): void;
  label: string;
  placeholder: string;
  value: string;
  readonly?: boolean;
  change(value: string): void;
  submit(): void;
  extra?: JSX.Element;
  actions: JSX.Element;
}) {
  const theme = () => useResolvedTheme();
  const height = signal<number>(24);
  return (
    <View desktop={{ windowDrag: true }} style={quickBarStyle}>
      <View style={{ height: QUICK_BAR_SLOT, justifyContent: 'center' }}>
        <MakaMark />
      </View>
      <View style={{ flex: 1, minWidth: 0, gap: 8, paddingVertical: 8 }}>
        <Input
          ref={props.attach}
          autoFocus
          multiline
          submitBehavior="submit"
          accessibilityLabel={props.label}
          placeholder={props.placeholder}
          value={props.value}
          readonly={props.readonly ?? false}
          onChange={({ value }) => props.change(value)}
          onSubmit={props.submit}
          onContentSizeChange={({ size }) => {
            const next = Math.min(size.height, 96);
            if (next === height()) return;
            if (!theme().terminal && !reduceMotion()) {
              LayoutAnimation.configureNext({
                duration: MOTION_TOKENS.collapse,
                update: { type: 'bezier', bezier: [...MOTION_TOKENS.easeCurve] },
              });
            }
            height.set(next);
          }}
          style={{ ...quickInputStyle(), height: height() }}
        />
        {props.extra}
      </View>
      <View style={{ height: QUICK_BAR_SLOT, flexDirection: 'row', alignItems: 'center', gap: 4 }}>
        {props.actions}
      </View>
    </View>
  );
}
