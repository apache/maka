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

// Settings › General › Theme: a preset to start from, then each color, the shape and the
// font, seen on a sample of a conversation while a value is dragged, then on the whole window.
import {
  batch,
  cleanup,
  Clipboard,
  colorScheme,
  computed,
  effect,
  platform,
  signal,
  Text,
  View,
} from 'nsh';
import { ColorArea, ColorField, ColorPicker, ColorSlider, Popover, Slider } from 'nsh/base';
import { tr } from './locale';
import { appearance, colorThemes } from './appearance';
import {
  darkBackground,
  derivedColors,
  fixPickedColor,
  fontChoice,
  fontChoices,
  fontFamilies,
  lookChoice,
  lookElevation,
  lookIds,
  lookRadius,
  lookShadow,
  lookTokens,
  minimumContrast,
  mix,
  pickedColorContrast,
  pickedColors,
  presetLooks,
  readThemeBlock,
  sameLook,
  hardShadow,
  shapeLimits,
  shapeValue,
  unchanged,
  writeThemeBlock,
  type ButtonFill,
  type Contrast,
  type ControlShape,
  type Depth,
  type FontChoice,
  type Look,
  type LookColor,
  type LookId,
  type LookShape,
  type ThemeBlock,
  type ShapeKey,
} from './look';
import {
  SettingsBody,
  SettingsButton,
  SettingsInput,
  SettingsRow,
  SettingsSection,
  SettingsSelect,
  settingsColumnStyle,
  settingsContentWidth,
  settingsGutter,
  settingsWideColumnWidth,
  useSettingsWide,
} from './SettingsPage';
import { errorText, renderText } from './text';
import { SettingsPreset, SettingsPresetGrid } from './SettingsPreset';
import { MiniWindow, Specimen } from './ThemeSpecimen';
import {
  Button,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  FONT_SIZES,
  PILL,
  resolveTheme,
  useResolvedTheme,
} from '@maka-agent/ui';

const editorCaptionStyle = () => {
  const theme = useResolvedTheme();
  return { fontSize: FONT_SIZES.secondary, lineHeight: theme.terminal ? 16 : 20 };
};
const editorSecondaryStyle = () => {
  const theme = useResolvedTheme();
  return { fontSize: FONT_SIZES.secondary, lineHeight: theme.terminal ? 16 : 21 };
};
const editorCodeStyle = () => {
  const theme = useResolvedTheme();
  return {
    fontFamily: 'monospace' as const,
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme.terminal ? 16 : 20,
  };
};

export const lookLabel = (id: LookId) =>
  ({
    default: tr('Default'),
    mono: tr('Monochrome'),
    paper: tr('Rice paper'),
    morandi: tr('Morandi'),
    terminal: tr('Retro terminal'),
    blueprint: tr('Blueprint'),
    bauhaus: tr('Bauhaus'),
    brutalist: tr('Neo-brutalism'),
    contrast: tr('High contrast'),
  })[id];

const colorLabel = (key: LookColor) =>
  ({
    background: tr('Background'),
    foreground: tr('Text'),
    primary: tr('Accent'),
    card: tr('Sidebar'),
    border: tr('Lines'),
    'muted-foreground': tr('Secondary text'),
  })[key];

const fontLabel = (choice: FontChoice | 'other') =>
  ({
    system: tr('System'),
    serif: tr('Serif'),
    mono: tr('Monospace'),
    geometric: tr('Geometric sans'),
    other: tr('Other font…'),
  })[choice];

export const themeLabel = (theme: (typeof colorThemes)[number]) =>
  ({ system: tr('Match system'), light: tr('Light'), dark: tr('Dark') })[theme];

/** The appearance whose colors are edited: the one the window shows. */
const mode = () => (colorScheme() === 'light' ? 'light' : 'dark');

/** The shown look with `key` set to `value`, or derived again when `value` is undefined. */
function withColor(key: LookColor, value: string | undefined): Look {
  const look = appearance.shown();
  const colors = { ...look.cssVars[mode()] };
  if (value === undefined) delete colors[key];
  else colors[key] = value;
  return { ...look, cssVars: { ...look.cssVars, [mode()]: colors } };
}

type ThemeValues = Look['cssVars']['theme'];
/** The shown look with `values` set in its theme; one undefined goes back to the default's. */
function withTheme(values: ThemeValues): Look {
  const look = appearance.shown();
  const theme: Record<string, unknown> = { ...look.cssVars.theme };
  for (const [key, value] of Object.entries(values)) {
    if (value === undefined) delete theme[key];
    else theme[key] = value;
  }
  return { ...look, cssVars: { ...look.cssVars, theme: theme as ThemeValues } };
}
const withFont = (family: string | null | undefined) => withTheme({ 'font-sans': family });

/** The color a key has in `look` for the appearance edited, picked or derived. */
function effective(look: Look, key: LookColor): string {
  const colors = look.cssVars[mode()];
  const picked = colors[key];
  if (picked !== undefined) return picked;
  const tokens = lookTokens(colors, look);
  return key === 'card' ? tokens.sidebar : key === 'border' ? tokens.line : tokens.muted;
}

/** A color picker's drag: the preview follows it at once, and the whole window takes the
 * look when it ends, so a drag does not restyle every view at each step. */
type Picking = {
  /** The look being dragged through, else the one shown. */
  look(): Look;
  /** Follows a drag through `look`; with `save`, the drag ends and the window takes it. */
  pick(look: Look, save: boolean): void;
};

export function ThemeEditor() {
  const dragged = signal<Look | null>(null);
  const picking: Picking = {
    look: () => dragged() ?? appearance.shown(),
    pick: (look, save) => {
      if (!save) return dragged.set(look);
      batch(() => {
        // A drag that ends where it began leaves the window's look as it is.
        if (!sameLook(look, appearance.shown())) appearance.changeLook(look, true);
        dragged.set(null);
      });
    },
  };
  const terminal = platform.idiom === 'terminal';
  const page = signal<PageSize | null>(null);
  const layout = computed<PreviewLayout>(
    () => (terminal ? { kind: 'inline' } : previewLayout(page())),
    { equals: samePreviewLayout },
  );
  const beside = () => {
    const current = layout();
    return current.kind === 'beside' ? current : null;
  };
  const setWide = useSettingsWide();
  effect(() => {
    setWide(beside() !== null);
  });
  cleanup(() => setWide(false));
  const previewLook = () => dragged() ?? appearance.look();
  const controls = (
    <SettingsBody constrained={beside() === null}>
      <ThemeStatus />
      <SettingsSection>
        <SettingsSelect
          label={tr('Appearance')}
          value={appearance.theme()}
          choices={colorThemes.map((theme) => ({ value: theme, title: themeLabel(theme) }))}
          change={(value) => appearance.chooseTheme(value as (typeof colorThemes)[number])}
        />
      </SettingsSection>
      <SettingsSection title={tr('Presets')}>
        <SettingsPresetGrid>
          <Each of={lookIds} key={(id) => id}>
            {(id) => <PresetCard id={id()} />}
          </Each>
        </SettingsPresetGrid>
      </SettingsSection>
      <If when={layout().kind === 'inline'}>
        <SettingsSection title={tr('Preview')}>
          <MiniWindow look={previewLook} />
        </SettingsSection>
      </If>
      <SettingsSection title={tr('Colors')}>
        <Each of={[...pickedColors, ...derivedColors]} key={(key) => key}>
          {(key) => <ColorRow color={key()} picking={picking} />}
        </Each>
        <SettingsSelect
          label={tr('Contrast')}
          value={lookChoice(appearance.shown(), 'contrast')}
          choices={[
            { value: 'standard', title: tr('Standard') },
            { value: 'high', title: tr('High') },
          ]}
          change={(value) =>
            appearance.changeLook(withTheme({ contrast: value as Contrast }), true)
          }
        />
        <SettingsSelect
          label={tr('Button color')}
          value={lookChoice(appearance.shown(), 'button-fill')}
          choices={[
            { value: 'ink', title: tr('Text') },
            { value: 'accent', title: tr('Accent') },
          ]}
          change={(value) =>
            appearance.changeLook(withTheme({ 'button-fill': value as ButtonFill }), true)
          }
        />
      </SettingsSection>
      <SettingsSection title={tr('Shape')}>
        <ShapeRows picking={picking} />
      </SettingsSection>
      <SettingsSection title={tr('Depth')}>
        <ShadowRows picking={picking} />
      </SettingsSection>
      <SettingsSection title={tr('Font')}>
        <FontRows picking={picking} />
      </SettingsSection>
    </SettingsBody>
  );
  if (terminal) return controls;
  return (
    <View
      style={{ flex: 1, minHeight: 0 }}
      onLayout={({ bounds: { size } }) => {
        const prev = page();
        if (!prev || prev.width !== size.width || prev.height !== size.height) {
          page.set({ width: size.width, height: size.height });
        }
      }}
    >
      <If when={layout().kind === 'above'}>
        <View
          style={{
            paddingTop: 12,
            paddingBottom: 12,
            borderBottomWidth: 1,
            borderBottomColor: useResolvedTheme().colors.lineSoft,
          }}
        >
          <View style={settingsColumnStyle()}>
            <View
              style={{
                borderRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, 12),
                overflow: 'hidden',
              }}
            >
              <Specimen look={previewLook} />
            </View>
          </View>
        </View>
      </If>
      <View
        style={{
          flex: 1,
          minHeight: 0,
          flexDirection: 'row',
          width: '100%',
          ...(beside() ? { maxWidth: settingsWideColumnWidth, alignSelf: 'center' as const } : {}),
        }}
      >
        {controls}
        <If when={beside()}>
          {(column) => (
            <View
              style={{
                width: column().width + settingsGutter,
                // SettingsBody already pads its right edge by settingsGutter.
                marginLeft: besideGap - settingsGutter,
                paddingTop: 12,
                paddingRight: settingsGutter,
              }}
            >
              <SettingsSection title={tr('Preview')}>
                <If when={column().compact} else={<MiniWindow look={previewLook} />}>
                  <Specimen look={previewLook} />
                </If>
              </SettingsSection>
            </View>
          )}
        </If>
      </View>
    </View>
  );
}

type PageSize = { width: number; height: number };

/** Where the preview stays in view while the controls scroll: beside them on a wide page,
 * above them on a narrow one tall enough for the compact preview, and among them otherwise. */
type PreviewLayout =
  | { kind: 'unmeasured' }
  | { kind: 'inline' }
  | { kind: 'above' }
  | { kind: 'beside'; width: number; compact: boolean };

const besideFrom = 1000;
const besideMinWidth = 360;
const besideMaxWidth = 440;
const besideGap = 32;
const besideMinHeight = 300;
const besideCompactBelow = 500;
// Compact preview plus its padding and divider is ~217 pt (~237 pt when the reply wraps);
// require enough height that it fits unclipped while leaving the controls most of the page.
const aboveFrom = 560;

function previewLayout(size: PageSize | null): PreviewLayout {
  if (!size) return { kind: 'unmeasured' };
  if (size.width >= besideFrom && size.height >= besideMinHeight) {
    const effective = Math.min(size.width, settingsWideColumnWidth);
    const available = effective - (2 * settingsGutter + besideGap + settingsContentWidth);
    return {
      kind: 'beside',
      width: Math.min(Math.max(available, besideMinWidth), besideMaxWidth),
      compact: size.height < besideCompactBelow,
    };
  }
  return { kind: size.height >= aboveFrom ? 'above' : 'inline' };
}

function samePreviewLayout(a: PreviewLayout, b: PreviewLayout): boolean {
  if (a.kind !== b.kind) return false;
  return (
    a.kind !== 'beside' || (b.kind === 'beside' && a.width === b.width && a.compact === b.compact)
  );
}

/** The look's name, undo and the way back to its preset, in the default colors: a look
 * whose text cannot be read still shows them. */
function ThemeStatus() {
  const fixed = () =>
    resolveTheme({
      look: null,
      environment: {
        systemColorScheme: colorScheme() !== 'light' ? 'dark' : 'light',
        os: platform.os,
        idiom: platform.idiom,
      },
    }).colors;
  const look = () => appearance.shown();
  const modified = () => !unchanged(look());
  // What the last copy or paste came to, shown in place of the look's name for a moment.
  const outcome = signal<string | null>(null);
  let outcomeTimer: ReturnType<typeof setTimeout> | undefined;
  const report = (text: string) => {
    clearTimeout(outcomeTimer);
    outcome.set(text);
    outcomeTimer = setTimeout(() => outcome.set(null), 2000);
  };
  cleanup(() => clearTimeout(outcomeTimer));
  const copy = () =>
    void Clipboard.writeText(writeThemeBlock(look())).then(
      (result) =>
        report(result === 'failed' ? tr('Could not copy to the clipboard.') : tr('Copied')),
      (reason) => report(renderText(errorText(reason, 'Could not copy to the clipboard.'))),
    );
  const paste = async () => {
    let block: ThemeBlock | null;
    try {
      block = readThemeBlock(JSON.parse(await Clipboard.readText()));
    } catch {
      return report(tr('The clipboard holds no theme.'));
    }
    if (!block) return report(tr('The clipboard holds no theme.'));
    appearance.changeLook(block.look, true);
    report(tr('Applied'));
  };
  const action = (label: string, onPress: () => void, disabled: () => boolean) => (
    <Button
      emphasis="bare"
      accessibilityLabel={label}
      disabled={disabled()}
      onPress={onPress}
      style={{
        flexShrink: 0,
        paddingHorizontal: 10,
        paddingVertical: 4,
        borderRadius: 6,
        borderWidth: 1,
        borderColor: fixed().line,
        backgroundColor: fixed().background,
        opacity: disabled() ? 0.5 : 1,
      }}
      hoverStyle={{ backgroundColor: fixed().raised }}
      activeStyle={{ backgroundColor: fixed().pressed }}
    >
      <Text style={{ ...editorCaptionStyle(), color: fixed().text }}>{label}</Text>
    </Button>
  );
  return (
    <View
      style={{
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        gap: 8,
        paddingHorizontal: 12,
        paddingVertical: 8,
        borderRadius: 8,
        backgroundColor: fixed().surface,
        borderWidth: 1,
        borderColor: fixed().line,
      }}
    >
      <Text style={{ ...editorSecondaryStyle(), flexGrow: 1, flexShrink: 1, color: fixed().text }}>
        {outcome() ??
          (modified()
            ? tr('Based on {preset} · Modified', { preset: lookLabel(look().base) })
            : lookLabel(look().base))}
      </Text>
      {action(tr('Copy theme'), copy, () => false)}
      {action(
        tr('Paste theme'),
        () => void paste(),
        () => false,
      )}
      {action(tr('Undo'), appearance.undo, () => !appearance.canUndo())}
      {action(
        tr('Restore preset'),
        () => appearance.choosePreset(look().base),
        () => !modified(),
      )}
    </View>
  );
}

function PresetCard(props: { id: LookId }) {
  const preset = presetLooks[props.id];
  const colors = () => preset.cssVars[mode()];
  const tokens = () => lookTokens(colors(), preset);
  const corner = (n: number) => lookRadius(preset, n);
  const selected = () => appearance.shown().base === props.id;
  return (
    <SettingsPreset
      label={lookLabel(props.id)}
      selected={selected()}
      onPress={() => appearance.choosePreset(props.id)}
    >
      <View style={{ flex: 1, flexDirection: 'row', backgroundColor: colors().background }}>
        <View style={{ width: 28, backgroundColor: tokens().sidebar }} />
        <View style={{ flex: 1, padding: 8, gap: 5, backgroundColor: colors().background }}>
          <View
            style={{ height: 5, width: '80%', borderRadius: 2, backgroundColor: tokens().text }}
          />
          <View
            style={{ height: 5, width: '60%', borderRadius: 2, backgroundColor: tokens().muted }}
          />
          <View style={{ flexDirection: 'row', gap: 4 }}>
            <View
              style={{
                height: 12,
                width: 32,
                borderRadius: corner(PILL),
                backgroundColor: tokens().accent,
                ...(() => {
                  const shadow = lookShadow(preset, mode() === 'dark', 0.5);
                  return shadow ? { boxShadow: shadow } : {};
                })(),
              }}
            />
            <View
              style={{
                height: 12,
                width: 20,
                borderRadius: corner(PILL),
                borderWidth: shapeValue(preset, 'border-width'),
                borderColor: tokens().line,
              }}
            />
          </View>
        </View>
      </View>
    </SettingsPreset>
  );
}

function ColorRow(props: { color: LookColor; picking: Picking }) {
  const key = props.color;
  const { look, pick } = props.picking;
  const derived = derivedColors.includes(key);
  // Each is made once a step, and what reads it runs again only when it changes.
  const value = computed(() => effective(look(), key));
  const automatic = computed(() => derived && !look().cssVars[mode()][key]);
  const minimum = minimumContrast[key];
  const ratio = () => pickedColorContrast(look(), mode(), key).ratio;
  // Derived colors are made readable; only a picked one can be too faint.
  const low = computed(() => minimum !== undefined && !automatic() && ratio() < minimum);
  const change = (color: string, save: boolean) => {
    const shown = appearance.shown();
    // Let go on the color it derives, an automatic color stays automatic.
    const kept = save && derived && !shown.cssVars[mode()][key] && color === effective(shown, key);
    pick(kept ? shown : withColor(key, color), save);
  };
  return (
    <>
      <SettingsRow
        label={colorLabel(key)}
        description={automatic() ? tr('Automatic') : undefined}
        trailing={
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
            <If when={derived && !automatic()}>
              <SettingsButton
                label={tr('Automatic')}
                tone="quiet"
                onPress={() => appearance.changeLook(withColor(key, undefined), true)}
              />
            </If>
            <ColorWell name={colorLabel(key)} value={value()} change={change} />
          </View>
        }
      />
      <If when={low()}>
        <SettingsRow
          label={tr('Contrast {ratio}:1, hard to read', { ratio: ratio().toFixed(1) })}
          tone="danger"
          trailing={
            <SettingsButton
              label={tr('Fix')}
              onPress={() =>
                appearance.changeLook(
                  withColor(key, fixPickedColor(appearance.shown(), mode(), key, minimum!)),
                  true,
                )
              }
            />
          }
        />
      </If>
    </>
  );
}

/** A color's swatch and value; pressed, a picker for it. */
function ColorWell(props: {
  name: string;
  value: string;
  change(color: string, save: boolean): void;
}) {
  const open = signal(false);
  const color = (value: string) => value.slice(0, 7).toLowerCase();
  const thumb = {
    width: 16,
    height: 16,
    borderRadius: 8,
    borderWidth: 2,
    borderColor: '#ffffff',
  };
  return (
    <ColorPicker
      value={props.value}
      format="hex"
      onChange={({ formatted }) => {
        // Steps finer than a hex digit report the color already shown.
        const next = color(formatted);
        if (next !== props.value) props.change(next, false);
      }}
      onChangeEnd={({ formatted }) => props.change(color(formatted), true)}
    >
      <Popover
        open={open()}
        onOpenChange={({ open: next }) => open.set(next)}
        placement="bottom"
        align="end"
        offset={4}
        margin={8}
        popupStartingStyle={
          dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end').popupStartingStyle
        }
        popupEndingStyle={
          dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end').popupEndingStyle
        }
        popupStyle={{
          ...floatingSurfaceStyle(useResolvedTheme(), { padding: 12 }),
          ...dropdownMotionConfig(useResolvedTheme(), 'bottom', 'end').popupTransitionStyle,
          width: 248,
          gap: 10,
        }}
        trigger={
          <Button
            emphasis="bare"
            accessibilityLabel={tr('Pick {name}', { name: props.name })}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 4,
              borderRadius: useResolvedTheme().terminal
                ? 0
                : lookRadius(useResolvedTheme().look, PILL),
              borderWidth: useResolvedTheme().geometry.lineWidth,
              borderColor: useResolvedTheme().colors.line,
            }}
          >
            <Text
              style={{
                ...editorCaptionStyle(),
                ...editorCodeStyle(),
                color: useResolvedTheme().surfaces.group.foregrounds.secondary,
              }}
            >
              {props.value}
            </Text>
            <View
              style={{
                width: 18,
                height: 18,
                borderRadius: useResolvedTheme().terminal
                  ? 0
                  : lookRadius(useResolvedTheme().look, 4),
                borderWidth: useResolvedTheme().geometry.lineWidth,
                borderColor: useResolvedTheme().colors.line,
                backgroundColor: props.value,
              }}
            />
          </Button>
        }
      >
        <ColorArea
          accessibilityLabel={tr('{name} saturation and brightness', { name: props.name })}
          style={{ height: 140 }}
          panelStyle={{
            borderRadius: useResolvedTheme().terminal ? 0 : lookRadius(useResolvedTheme().look, 6),
          }}
          thumbStyle={thumb}
          fillThumb
        />
        <ColorSlider
          colorSpace="hsb"
          channel="hue"
          accessibilityLabel={tr('{name} hue', { name: props.name })}
          style={{ height: 16, justifyContent: 'center', paddingHorizontal: 8 }}
          trackStyle={{ height: 8, borderRadius: 4 }}
          thumbStyle={thumb}
          fillThumb
        />
        <ColorField
          format="hex"
          accessibilityLabel={tr('{name} hex value', { name: props.name })}
          class={`font-mono text-[13px] text-[${useResolvedTheme().surfaces.floating.foregrounds.text}]`}
          style={{
            minHeight: 28,
            paddingHorizontal: 8,
            borderRadius: useResolvedTheme().terminal ? 0 : lookRadius(useResolvedTheme().look, 6),
            borderWidth: useResolvedTheme().geometry.lineWidth,
            borderColor: useResolvedTheme().colors.line,
          }}
        />
      </Popover>
    </ColorPicker>
  );
}

function FontRows(props: { picking: Picking }) {
  const hasPlatformDefault = platform.os === 'windows' && platform.idiom !== 'terminal';
  const family = () => appearance.shown().cssVars.theme['font-sans'];
  const choice = (): 'default' | FontChoice | 'other' => {
    const current = family();
    if (hasPlatformDefault && current === undefined) return 'default';
    return fontChoice(current) ?? 'other';
  };
  const systemFontFor = (look: Look): null | undefined =>
    hasPlatformDefault || presetLooks[look.base].cssVars.theme['font-sans'] !== undefined
      ? null
      : undefined;
  const clearedCustomFontFor = (look: Look): null | undefined =>
    hasPlatformDefault ? undefined : systemFontFor(look);
  // The look Other was chosen on with no name typed yet; any other look shows its own font.
  const naming = signal<Look | null>(null);
  const shownChoice = () => (naming() === appearance.shown() ? 'other' : choice());
  // A name is shown as it is typed and saved once it is submitted or left, unless
  // the look changed under it meanwhile (an undo, a preset). An empty name clears it.
  let draft: { name: string; on: Look } | null = null;
  const options = hasPlatformDefault
    ? (['default', ...fontChoices, 'other'] as const)
    : ([...fontChoices, 'other'] as const);
  return (
    <>
      <SettingsSelect
        label={tr('Font')}
        value={shownChoice()}
        choices={options.map((value) => ({
          value,
          title: value === 'default' ? tr('Default') : fontLabel(value),
        }))}
        change={(value) => {
          if (value === 'other') return naming.set(appearance.shown());
          naming.set(null);
          if (value === 'default') {
            appearance.changeLook(withFont(undefined), true);
            return;
          }
          const picked = value as FontChoice;
          appearance.changeLook(
            withFont(
              picked === 'system' ? systemFontFor(appearance.shown()) : fontFamilies[picked],
            ),
            true,
          );
        }}
      />
      <If when={shownChoice() === 'other'}>
        <SettingsInput
          label={tr('Font name')}
          value={choice() === 'other' ? (family() ?? '') : ''}
          placeholder="Avenir Next"
          change={(value) => {
            const name = value.trim();
            const current = appearance.shown();
            // Update look and naming together so clearing does not unmount and blur the input.
            batch(() => {
              appearance.changeLook(withFont(name || clearedCustomFontFor(current)), false);
              naming.set(name ? null : appearance.shown());
            });
            draft = { name, on: appearance.shown() };
          }}
          commit={() => {
            const pending = draft;
            draft = null;
            if (pending?.on !== appearance.shown()) return;
            batch(() => {
              if (!pending.name) naming.set(null);
              appearance.changeLook(
                withFont(pending.name || clearedCustomFontFor(pending.on)),
                true,
              );
            });
          }}
        />
      </If>
      <ShapeSlider
        label={tr('Letter spacing')}
        shape="letter-spacing"
        step={0.1}
        picking={props.picking}
      />
    </>
  );
}

const lineWidths = [1, 1.5, 2, 3];
const points = (value: number) => tr('{value} pt', { value: String(value) });

/** A shape value on a slider, shown as it changes and saved when let go. */
function ShapeSlider(props: {
  label: string;
  shape: ShapeKey;
  step: number;
  percent?: boolean;
  picking: Picking;
}) {
  const [min, max] = shapeLimits[props.shape];
  const value = () => shapeValue(props.picking.look(), props.shape);
  // Steps of a tenth are kept as tenths, not as their sums' binary fractions.
  const change = (next: number, save: boolean) =>
    props.picking.pick(withTheme({ [props.shape]: Math.round(next * 100) / 100 }), save);
  const number = (raw: number | [number, number]) => (Array.isArray(raw) ? raw[0] : raw);
  return (
    <SettingsRow
      label={props.label}
      trailing={
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
          <Slider
            accessibilityLabel={props.label}
            value={value()}
            min={min}
            max={max}
            step={props.step}
            onChange={({ value: next }) => change(number(next), false)}
            onChangeEnd={({ value: next }) => change(number(next), true)}
            style={{ width: 160 }}
            trackStyle={{ height: 22, justifyContent: 'center' }}
            indicatorStyle={{
              height: 6,
              borderRadius: 3,
              backgroundColor: useResolvedTheme().surfaces.inline.background,
            }}
            rangeStyle={{ borderRadius: 3, backgroundColor: useResolvedTheme().colors.accentText }}
            thumbStyle={{
              width: 16,
              height: 16,
              borderRadius: 8,
              backgroundColor: useResolvedTheme().colors.accentText,
              borderWidth: 2,
              borderColor: useResolvedTheme().colors.background,
            }}
          />
          <Text
            style={{
              ...editorCaptionStyle(),
              width: 44,
              textAlign: 'right',
              color: useResolvedTheme().surfaces.group.foregrounds.secondary,
              fontVariant: ['tabular-nums'],
            }}
          >
            {props.percent ? `${Math.round(value() * 100)}%` : points(value())}
          </Text>
        </View>
      }
    />
  );
}

function ShapeRows(props: { picking: Picking }) {
  return (
    <>
      <ShapeSlider label={tr('Corners')} shape="radius" step={1} picking={props.picking} />
      <SettingsSelect
        label={tr('Buttons')}
        value={lookChoice(appearance.shown(), 'control-shape')}
        choices={[
          { value: 'pill', title: tr('Pill') },
          { value: 'rounded', title: tr('Rounded rectangle') },
        ]}
        change={(value) =>
          appearance.changeLook(withTheme({ 'control-shape': value as ControlShape }), true)
        }
      />
      <SettingsSelect
        label={tr('Line width')}
        value={String(shapeValue(appearance.shown(), 'border-width'))}
        choices={lineWidths.map((width) => ({ value: String(width), title: points(width) }))}
        change={(value) =>
          appearance.changeLook(withTheme({ 'border-width': Number(value) }), true)
        }
      />
    </>
  );
}

type ShadowChoice = Depth | 'hard' | 'custom';
const shadowKeys: ShapeKey[] = [
  'shadow-x',
  'shadow-y',
  'shadow-blur',
  'shadow-spread',
  'shadow-opacity',
];
const shadowLabel = (choice: ShadowChoice) =>
  ({ flat: tr('Flat'), lifted: tr('Lifted'), hard: tr('Hard'), custom: tr('Custom') })[choice];
/** How a look sets things apart: flat or lifted without a shadow of its own, else the starting
 * point its shadow is, or custom once changed from it. */
function shadowChoice(look: Look): ShadowChoice {
  const elevation = lookElevation(look);
  if (elevation !== 'own') return elevation;
  const hard: LookShape = hardShadow;
  return shadowKeys.every((key) => shapeValue(look, key) === (hard[key] ?? 0)) ? 'hard' : 'custom';
}
/** The shown look with its shadow started over: none, flat or lifted, or a hard one in the text's
 * color (a dark gray on a dark background). */
function withShadow(choice: Exclude<ShadowChoice, 'custom'>): Look {
  const cleared = Object.fromEntries(shadowKeys.map((key) => [key, undefined]));
  const look = withTheme(
    choice === 'hard' ? { ...cleared, ...hardShadow } : { ...cleared, depth: choice },
  );
  const color = (colors: Look['cssVars']['light']) => {
    const { 'shadow-color': _, ...rest } = colors;
    if (choice !== 'hard') return rest;
    // A light shadow on a dark background reads as a glow, so there it is a dark gray.
    const shadow = darkBackground(colors.background)
      ? mix(colors.background, colors.foreground, 0.28)
      : colors.foreground;
    return { ...rest, 'shadow-color': shadow };
  };
  return {
    ...look,
    cssVars: { ...look.cssVars, light: color(look.cssVars.light), dark: color(look.cssVars.dark) },
  };
}
function withShadowColor(value: string): Look {
  const look = appearance.shown();
  return {
    ...look,
    cssVars: { ...look.cssVars, [mode()]: { ...look.cssVars[mode()], 'shadow-color': value } },
  };
}

function ShadowRows(props: { picking: Picking }) {
  const choice = () => shadowChoice(appearance.shown());
  const choices = (): ShadowChoice[] =>
    choice() === 'custom' ? ['flat', 'lifted', 'hard', 'custom'] : ['flat', 'lifted', 'hard'];
  return (
    <>
      <SettingsSelect
        label={tr('Depth')}
        value={choice()}
        choices={choices().map((value) => ({ value, title: shadowLabel(value) }))}
        change={(value) => {
          if (value !== 'custom')
            appearance.changeLook(withShadow(value as Exclude<ShadowChoice, 'custom'>), true);
        }}
      />
      <If when={choice() === 'hard' || choice() === 'custom'}>
        <ShapeSlider
          label={tr('Horizontal offset')}
          shape="shadow-x"
          step={1}
          picking={props.picking}
        />
        <ShapeSlider
          label={tr('Vertical offset')}
          shape="shadow-y"
          step={1}
          picking={props.picking}
        />
        <ShapeSlider label={tr('Blur')} shape="shadow-blur" step={1} picking={props.picking} />
        <ShapeSlider label={tr('Spread')} shape="shadow-spread" step={1} picking={props.picking} />
        <ShapeSlider
          label={tr('Opacity')}
          shape="shadow-opacity"
          step={0.01}
          percent
          picking={props.picking}
        />
        <SettingsRow
          label={tr('Shadow color')}
          trailing={
            <ColorWell
              name={tr('Shadow color')}
              value={props.picking.look().cssVars[mode()]['shadow-color'] ?? '#000000'}
              change={(color, save) => props.picking.pick(withShadowColor(color), save)}
            />
          }
        />
      </If>
    </>
  );
}
