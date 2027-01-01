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

import { colorScheme, platform, Text, View } from 'nsh';
import {
  alphaHex,
  contrast,
  controlWellRadius,
  darkBackground,
  FONT_SIZES,
  FONT_WEIGHTS,
  lookChoice,
  lookElevation,
  lookRadius,
  lookShadow,
  PILL,
  resolveElevationShadow,
  resolveSansFont,
  resolveSegmentedThumbStyle,
  resolveTheme,
  stateOverlayAlpha,
  type Look,
  type ResolvedTheme,
  type StateOverlay,
} from '@maka-agent/ui';
import { Icon, type IconName } from './Icon';
import { tr } from './locale';

const SIDEBAR_SHEET_MIN_CONTRAST = 1.07;

function previewThemeFor(
  look: () => Look | null,
  dark?: () => boolean | undefined,
): () => ResolvedTheme {
  return () => {
    const current = look();
    const overrideDark = dark?.();
    const isDark = overrideDark ?? colorScheme() !== 'light';
    return resolveTheme({
      look: current,
      environment: {
        systemColorScheme: isDark ? 'dark' : 'light',
        os: platform.os,
        idiom: platform.idiom,
      },
      accessibility: {
        highContrast: Boolean(current && lookChoice(current, 'contrast') === 'high'),
      },
    });
  };
}

function previewHelpers(theme: () => ResolvedTheme) {
  const radius = (n: number) => (theme().terminal ? 0 : lookRadius(theme().look, n));
  const lineWidth = () => theme().geometry.lineWidth;
  const letterSpacing = () => theme().typography.letterSpacing;
  const controlShadow = () => {
    const t = theme();
    if (t.terminal) return {};
    const shadow = lookShadow(t.look, t.dark, 0.5);
    return shadow ? { boxShadow: shadow } : {};
  };
  const raisedShadow = () => {
    const t = theme();
    if (t.terminal) return {};
    const shadow = lookShadow(t.look, t.dark, 1);
    return shadow ? { boxShadow: shadow } : {};
  };
  const sheetElevation = () => {
    const t = theme();
    const shadow = resolveElevationShadow(
      1,
      t.terminal ? null : t.look,
      t.colors,
      t.dark,
      t.terminal,
    );
    return shadow ? { boxShadow: shadow } : {};
  };
  const floatingElevation = () => theme().surfaces.floating.boxShadow ?? undefined;
  const segmentedThumbStyle = () => resolveSegmentedThumbStyle(theme());
  const sidebarSelectedRowStyle = () => {
    const t = theme();
    if (t.terminal) return { backgroundColor: t.colors.raised };
    const darkInk = darkBackground(t.colors.background);
    const inked = (alpha: number) => `${t.colors.text}${alphaHex(alpha)}`;
    if (
      contrast(t.surfaces.sheet.background, t.surfaces.canvas.background) <
      SIDEBAR_SHEET_MIN_CONTRAST
    ) {
      return {
        backgroundColor: inked(stateOverlayAlpha('selected', darkInk, t.highContrast)),
        boxShadow: `inset 0 0 0 1px ${t.highContrast ? t.colors.line : inked(darkInk ? 0.06 : 0.055)}`,
      };
    }
    const ring = `inset 0 0 0 1px ${t.highContrast ? t.colors.line : inked(darkInk ? 0.09 : 0.05)}`;
    const own = controlShadow();
    const lit = lookElevation(t.look) === 'lifted';
    const boxShadow =
      'boxShadow' in own && own.boxShadow
        ? `${ring}, ${own.boxShadow}`
        : lit
          ? darkInk
            ? `inset 0 1px 0 ${t.colors.highlight}, ${ring}`
            : t.highContrast
              ? `${ring}, 0 1px 2px ${inked(0.06)}`
              : ring
          : ring;
    return { backgroundColor: t.surfaces.sheet.background, boxShadow };
  };
  const codeStyle = () => ({
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const secondaryStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 21,
  });
  return {
    radius,
    lineWidth,
    letterSpacing,
    controlShadow,
    raisedShadow,
    sheetElevation,
    floatingElevation,
    segmentedThumbStyle,
    sidebarSelectedRowStyle,
    codeStyle,
    secondaryStyle,
  };
}

/** A piece of a conversation in a look, in the appearance in effect or the one `dark` names, for
 * where the window in small (`MiniWindow`) does not fit: a bubble, a reply, code and the field,
 * every color but the warning and every part of the shape. */
type PreviewColors = ResolvedTheme['colors'] & {
  chrome: string;
  panel: string;
  card: string;
  sheet: string;
  floating: string;
};

function previewColors(theme: () => ResolvedTheme): PreviewColors {
  return new Proxy({} as PreviewColors, {
    get: (_, key) => {
      const t = theme();
      switch (key) {
        case 'chrome':
          return t.surfaces.canvas.background;
        case 'panel':
          return t.surfaces.panel.background;
        case 'card':
          return t.surfaces.group.background;
        case 'sheet':
          return t.surfaces.sheet.background;
        case 'floating':
          return t.surfaces.floating.background;
        default:
          return t.colors[key as keyof ResolvedTheme['colors']];
      }
    },
  });
}

export function Specimen(props: { look(): Look | null; dark?: boolean }) {
  const theme = previewThemeFor(props.look, () => props.dark);
  const C = previewColors(theme);
  const {
    radius,
    lineWidth,
    letterSpacing,
    controlShadow,
    raisedShadow,
    sheetElevation,
    codeStyle,
    secondaryStyle,
  } = previewHelpers(theme);
  const sampleTextStyle = () => ({
    ...secondaryStyle(),
    fontFamily: resolveSansFont(props.look(), platform.os, platform.idiom) ?? 'system-ui',
    letterSpacing: letterSpacing(),
  });
  const line = (text: string, color: string, extra: object = {}) => (
    <Text style={{ ...sampleTextStyle(), color, ...extra }}>{text}</Text>
  );
  return (
    <View style={{ padding: 12, gap: 10, backgroundColor: C.panel }}>
      <View
        style={{
          alignSelf: 'flex-end',
          maxWidth: '80%',
          paddingHorizontal: 12,
          paddingVertical: 8,
          borderRadius: radius(12),
          backgroundColor: C.surface,
          borderWidth: lineWidth(),
          borderColor: C.lineSoft,
          ...raisedShadow(),
        }}
      >
        {line(tr('Can you check this function?'), C.text)}
      </View>
      <Text style={{ ...sampleTextStyle(), color: C.text }}>
        {tr('It returns early when the list is empty.')}{' '}
        <Text style={{ color: C.accentText, textDecorationLine: 'underline' }}>
          {tr('See the notes.')}
        </Text>
      </Text>
      <View style={{ borderRadius: radius(6), padding: 8, backgroundColor: C.card, gap: 2 }}>
        <Text style={{ ...codeStyle(), color: C.text, backgroundColor: C.removed }}>
          {'- if (items.length == 0) return;'}
        </Text>
        <Text style={{ ...codeStyle(), color: C.text, backgroundColor: C.added }}>
          {'+ if (!items.length) return [];'}
        </Text>
      </View>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <View
          style={{
            flexGrow: 1,
            minHeight: 32,
            paddingHorizontal: 10,
            justifyContent: 'center',
            borderRadius: radius(8),
            borderWidth: lineWidth(),
            borderColor: C.line,
            backgroundColor: C.background,
            ...sheetElevation(),
          }}
        >
          {line(tr('Write a reply…'), C.muted)}
        </View>
        <View style={{ flexDirection: 'row', gap: 8 }}>
          <View
            style={{
              paddingHorizontal: 12,
              paddingVertical: 6,
              borderRadius: radius(PILL),
              backgroundColor: C.action,
              ...controlShadow(),
            }}
          >
            {line(tr('Send'), C.onAction, { fontWeight: FONT_WEIGHTS.medium })}
          </View>
        </View>
      </View>
    </View>
  );
}

/** The window in small, each part drawn as the window draws it from the look's own tokens: the
 * sidebar with a selected and a hovered row, a conversation with its tool steps, code and a diff,
 * the composer with a menu open over it, then a switch and a focused button. */
export function MiniWindow(props: { look(): Look | null; dark?: boolean }) {
  const theme = previewThemeFor(props.look, () => props.dark);
  const C = previewColors(theme);
  const {
    radius,
    lineWidth,
    letterSpacing,
    controlShadow,
    raisedShadow,
    sheetElevation,
    floatingElevation,
    segmentedThumbStyle,
    sidebarSelectedRowStyle,
    codeStyle,
    secondaryStyle,
  } = previewHelpers(theme);
  const high = () => theme().highContrast;
  const ink = (alpha: number) => `${C.text}${alphaHex(alpha)}`;
  const layer = (state: StateOverlay) =>
    ink(stateOverlayAlpha(state, darkBackground(C.panel), high()));
  const font = () => ({
    fontFamily: resolveSansFont(props.look(), platform.os, platform.idiom) ?? 'system-ui',
    letterSpacing: letterSpacing(),
  });
  const label = (value: string, color: string, extra: object = {}) => (
    <Text
      style={{
        fontSize: FONT_SIZES.small,
        lineHeight: 16,
        ...font(),
        color,
        numberOfLines: 1,
        textOverflow: 'ellipsis',
        flexShrink: 1,
        ...extra,
      }}
    >
      {value}
    </Text>
  );
  const row = (title: string, fill: object) => (
    <View style={{ paddingHorizontal: 8, paddingVertical: 5, borderRadius: radius(8), ...fill }}>
      {label(title, C.text)}
    </View>
  );
  const step = (icon: IconName, title: string) => (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
      <Icon name={icon} size={12} color={C.muted} />
      {label(title, C.muted)}
      <Icon name="right" size={10} color={C.muted} />
    </View>
  );
  const menuRow = (icon: IconName, title: string, color: string, hovered = false) => (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 6,
        paddingHorizontal: 6,
        paddingVertical: 4,
        borderRadius: radius(8),
        ...(hovered ? { backgroundColor: layer('hover') } : {}),
      }}
    >
      <Icon name={icon} size={12} color={color} />
      {label(title, color)}
    </View>
  );
  const code = (value: string, fill?: string) => (
    <Text
      style={{
        ...codeStyle(),
        fontSize: FONT_SIZES.caption,
        lineHeight: 16,
        paddingHorizontal: 8,
        color: C.text,
        ...(fill ? { backgroundColor: fill } : {}),
      }}
    >
      {value}
    </Text>
  );
  return (
    <View style={{ backgroundColor: C.panel }}>
      <View style={{ flexDirection: 'row', height: 330, backgroundColor: C.chrome }}>
        <View style={{ width: '34%', padding: 8, gap: 6 }}>
          <View
            style={{
              flexDirection: 'row',
              padding: 2,
              borderRadius: controlWellRadius(radius(PILL), 2),
              backgroundColor: layer('hover'),
            }}
          >
            <View
              style={{
                flex: 1,
                alignItems: 'center',
                paddingVertical: 2,
                borderRadius: radius(PILL),
                ...segmentedThumbStyle(),
              }}
            >
              {label(tr('Chat'), C.text)}
            </View>
            <View style={{ flex: 1, alignItems: 'center', paddingVertical: 2 }}>
              {label(tr('Rooms'), C.muted)}
            </View>
          </View>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              paddingHorizontal: 8,
              paddingVertical: 5,
              borderRadius: radius(8),
              backgroundColor: 'transparent',
            }}
          >
            <Icon name="edit" size={12} color={C.text} />
            {label(tr('New conversation'), C.text)}
          </View>
          <View style={{ paddingHorizontal: 8, paddingTop: 6 }}>
            {label(tr('Today'), C.muted, { fontSize: FONT_SIZES.caption })}
          </View>
          {row(tr('Can you check this function?'), sidebarSelectedRowStyle())}
          {row(tr('Weekly report'), { backgroundColor: layer('quiet') })}
          {row(tr('Trip plan'), {})}
        </View>
        <View
          style={{
            flex: 1,
            marginVertical: 6,
            marginRight: 6,
            padding: 10,
            gap: 8,
            borderRadius: radius(12),
            borderWidth: lineWidth(),
            borderColor: C.lineSoft,
            backgroundColor: C.panel,
            overflow: 'hidden',
          }}
        >
          <View
            style={{
              alignSelf: 'flex-end',
              maxWidth: '85%',
              paddingHorizontal: 10,
              paddingVertical: 5,
              borderRadius: radius(12),
              backgroundColor: C.surface,
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              ...raisedShadow(),
            }}
          >
            {label(tr('Can you check this function?'), C.text)}
          </View>
          <Text style={{ ...secondaryStyle(), ...font(), color: C.text }}>
            {tr('It returns early when the list is empty.')}{' '}
            <Text style={{ color: C.accentText, textDecorationLine: 'underline' }}>
              {tr('See the notes.')}
            </Text>
          </Text>
          <View style={{ gap: 4 }}>
            {step('file', tr('Read file'))}
            {step('terminal', tr('Ran the tests · 12 passed'))}
          </View>
          <View
            style={{
              borderRadius: radius(8),
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              backgroundColor: C.card,
              paddingBottom: 6,
              overflow: 'hidden',
            }}
          >
            <View style={{ paddingHorizontal: 8, paddingVertical: 4 }}>
              {label('ts', C.muted, { fontSize: FONT_SIZES.caption })}
            </View>
            {code('- if (items.length == 0) return;', C.removed)}
            {code('+ if (!items.length) return [];', C.added)}
            {code('  return items.map(render);')}
          </View>
          {label(tr('Something needs your attention.'), C.warning)}
          <View style={{ flexGrow: 1 }} />
          <View
            style={{
              gap: 8,
              padding: 8,
              borderRadius: radius(14),
              backgroundColor: C.sheet,
              borderWidth: lineWidth(),
              borderColor: C.line,
              ...sheetElevation(),
            }}
          >
            {label(tr('Write a reply…'), C.muted)}
            <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
              <Icon name="plus" size={12} color={C.secondary} />
              <View
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 3,
                  paddingHorizontal: 6,
                  paddingVertical: 2,
                  borderRadius: radius(PILL),
                  backgroundColor: layer('press'),
                }}
              >
                {label(tr('Model'), C.text)}
                <Icon name="down" size={10} color={C.secondary} />
              </View>
              <View style={{ flexGrow: 1 }} />
              <View
                style={{
                  width: 22,
                  height: 22,
                  alignItems: 'center',
                  justifyContent: 'center',
                  borderRadius: radius(PILL),
                  backgroundColor: C.action,
                }}
              >
                <Icon name="send" size={12} color={C.onAction} />
              </View>
            </View>
          </View>
          <View
            style={{
              position: 'absolute',
              left: 30,
              bottom: 74,
              width: 132,
              padding: 4,
              gap: 1,
              borderRadius: radius(12),
              borderWidth: lineWidth(),
              borderColor: C.lineSoft,
              backgroundColor: C.floating,
              boxShadow: floatingElevation(),
            }}
          >
            {menuRow('edit', tr('Rename'), C.text, true)}
            {menuRow('pin', tr('Pin'), C.text)}
            <View
              style={{ height: 1, marginVertical: 3, marginHorizontal: 6, backgroundColor: C.line }}
            />
            {menuRow('trash', tr('Delete'), C.danger)}
          </View>
        </View>
      </View>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 10,
          padding: 12,
          borderTopWidth: lineWidth(),
          borderTopColor: C.lineSoft,
        }}
      >
        {label(tr('Sound'), C.text)}
        <View
          style={{
            width: 32,
            height: 16,
            padding: 3,
            alignItems: 'flex-end',
            borderRadius: radius(PILL),
            backgroundColor: C.accent,
          }}
        >
          <View
            style={{
              width: 10,
              height: 10,
              borderRadius: Math.max(0, radius(PILL) - 3),
              backgroundColor: C.onAccent,
            }}
          />
        </View>
        <View style={{ flexGrow: 1 }} />
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 5,
            borderRadius: radius(PILL),
            borderWidth: lineWidth(),
            borderColor: C.line,
          }}
        >
          {label(tr('Cancel'), C.text)}
        </View>
        <View
          style={{
            paddingHorizontal: 12,
            paddingVertical: 5,
            borderRadius: radius(PILL),
            backgroundColor: C.action,
            ...controlShadow(),
            outlineStyle: 'solid',
            outlineWidth: 2,
            outlineOffset: 2,
            outlineColor: `${C.accent.slice(0, 7)}${high() ? 'ff' : '8c'}`,
          }}
        >
          {label(tr('Send'), C.onAction, { fontWeight: FONT_WEIGHTS.medium })}
        </View>
      </View>
    </View>
  );
}
