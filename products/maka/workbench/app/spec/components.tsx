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
  cleanup,
  context,
  createAnimatedValue,
  effect,
  platform,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
  type ViewRef,
} from 'nsh';
import { Popover, Select, Slider, TextView } from 'nsh/base';
import { WorkbenchInput as Input } from '../WorkbenchInput';
import { ChoiceIndicator } from '../ChoiceIndicator';
import { Icon } from '../Icon';
import { CodeBlockAction, codeBlockActions, codeBlockStyles } from '../codeBlockLook';
import { LinkContextMenu, MessageTextView } from '../LinkContextMenu';
import { tr } from '../locale';
import { MarkdownImageView } from '../MarkdownImage';
import { SettingsSwitchControl } from '../SettingsPage';
import {
  Button,
  DisclosureChevron,
  FONT_SIZES,
  FONT_WEIGHTS,
  ModalDialog,
  ModalFooter,
  ModalHeader,
  PILL,
  Pill,
  Tooltip,
  actionPressColorOf,
  capsuleRadius,
  concentricRadius,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  layeredColor,
  proportionalLineHeight,
  resolveActionFocusStyle,
  resolveChartSeriesColors,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFocusRingStyle,
  resolveInputBorderRadius,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveSecondaryTextStyle,
  resolveSegmentedRecipe,
  resolveSegmentedThumbShadow,
  resolveSheetStyle,
  resolveThemeCornerRadius,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
  type PillTone,
  type ResolvedTheme,
} from '@maka-agent/ui';
const theme = () => useResolvedTheme();
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
import {
  SINGLE_LINE_ELLIPSIS,
  SPEC_SPRING,
  SourceRefChip,
  SpecReveal,
  SpecSurfaceScope,
  TABULAR_NUMS,
  continuousCorner,
  resolveSpecContainerStyle,
  resolveSpecSurface,
  resolveSpecTone,
  specTransition,
  useSpecSurfaceDepth,
} from './surface.tsx';

const bodyStyleOf = (t: ResolvedTheme) => ({
  fontSize: t.typography.fontSizes.body,
  lineHeight: proportionalLineHeight(t.typography.fontSizes.body, t.terminal),
});
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: t.typography.fontSizes.secondary,
  lineHeight: proportionalLineHeight(t.typography.fontSizes.secondary, t.terminal),
});
const inputStyleOf = (t: ResolvedTheme) => ({
  fontSize: isTouchIdiom() ? 16 : t.typography.fontSizes.body,
  lineHeight: proportionalLineHeight(isTouchIdiom() ? 16 : t.typography.fontSizes.body, t.terminal),
});
const codeStyleOf = (t: ResolvedTheme) => ({
  fontFamily: 'monospace' as const,
  fontSize: t.typography.fontSizes.small,
  lineHeight: proportionalLineHeight(t.typography.fontSizes.small, t.terminal),
});

function looksNumericCell(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed) return false;
  return /^[+-]?[$€£¥]?\d[\d,.]*(\s*(%|ms|s|us|µs|ns|KB|MB|GB|TB|k|M|B|x|×))?$/i.test(trimmed);
}
const actionPressBg = (t: ResolvedTheme) =>
  t.terminal
    ? t.colors.pressed
    : actionPressColorOf(t.colors.actionHover, t.colors.onAction, t.dark);
import {
  MiniSparkline,
  renderAreaChart,
  renderBarChart,
  renderHeatmap,
  renderLineChart,
  renderPieChart,
  renderScatterChart,
  renderSparkline,
  type ChartTheme,
} from './charts.tsx';
import {
  renderBeforeAfter,
  renderExecutionSteps,
  renderFlowDiagram,
  renderSequenceTrace,
  renderWaterfallSpans,
} from './engineering.tsx';
import {
  useBoundField,
  useSpecRuntime,
  type SpecComponentRegistry,
  type SpecElementRenderContext,
} from './runtime.tsx';
import { compareTableCells } from './sort.ts';

const chartColorsView: ChartTheme['colors'] = {
  get accent() {
    return theme().colors.accent;
  },
  get success() {
    return theme().colors.success;
  },
  get warning() {
    return theme().colors.warning;
  },
  get danger() {
    return theme().colors.danger;
  },
  get muted() {
    return theme().colors.muted;
  },
  get secondary() {
    return theme().colors.secondary;
  },
  get text() {
    return theme().colors.text;
  },
  get line() {
    return theme().colors.line;
  },
  get cardRaised() {
    return theme().colors.raised;
  },
};

const chartTheme: ChartTheme = {
  colors: chartColorsView,
  palette: () => [...resolveChartSeriesColors(theme(), 'sheet')],
  frameStyle: () =>
    theme().terminal
      ? {
          backgroundColor: theme().surfaces.group.background,
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          borderRadius: 0,
        }
      : resolveSheetStyle(theme(), { radius: 10 }),
  get captionTextStyle() {
    return captionStyleOf(theme());
  },
  get secondaryTextStyle() {
    return resolveSecondaryTextStyle(theme());
  },
  captionSize: FONT_SIZES.caption,
  titleWeight: FONT_WEIGHTS.medium,
  tr,
};

/** Depth-aware container: single-bordered lifted sheet at root, soft tinted concentric surface when nested. */
function specContainer(
  corner: number,
  options: {
    readonly inset?: number;
    readonly hairlineWhenNested?: boolean;
    readonly lifted?: boolean;
  } = {},
) {
  const surface = useSpecSurfaceDepth();
  return resolveSpecContainerStyle(theme(), surface, {
    radius: corner,
    inset: options.inset,
    lifted: options.lifted,
  });
}

const specSheet = (
  corner: number,
  options?: {
    readonly inset?: number;
    readonly hairlineWhenNested?: boolean;
    readonly lifted?: boolean;
  },
) => specContainer(corner, options).style;
/** Hover and keyboard focus on a control with a fill of its own: the layer over that fill. */
const filledHoverStyle = (fill: string) => ({
  backgroundColor: layeredColor(
    fill,
    theme().colors.text,
    'hover',
    theme().dark,
    theme().highContrast,
  ),
});
const filledFocusStyle = (fill: string) => ({
  backgroundColor: layeredColor(
    fill,
    theme().colors.text,
    'hover',
    theme().dark,
    theme().highContrast,
  ),
  borderColor: theme().colors.accent,
});

const ActiveTabCtx = context<(() => string) | null>(null);

function resolveGap(raw: unknown, fallback = 12): number {
  if (typeof raw === 'number' && Number.isFinite(raw)) return Math.max(0, raw);
  switch (raw) {
    case 'none':
      return 0;
    case 'xs':
      return 4;
    case 'sm':
      return 8;
    case 'md':
      return 12;
    case 'lg':
      return 20;
    default:
      return fallback;
  }
}

function resolvePadding(raw: unknown, fallback = 16): number {
  if (typeof raw === 'number' && Number.isFinite(raw)) return Math.max(0, raw);
  switch (raw) {
    case 'none':
      return 0;
    case 'sm':
      return theme().terminal ? 6 : 12;
    case 'md':
      return theme().terminal ? 8 : 16;
    case 'lg':
      return theme().terminal ? 12 : 20;
    default:
      return theme().terminal ? 8 : fallback;
  }
}

type NormalizedOption = {
  label: string;
  value: string;
  description?: string;
  disabled?: boolean;
};

function normalizeOptions(raw: unknown): NormalizedOption[] {
  if (!Array.isArray(raw)) return [];
  const out: NormalizedOption[] = [];
  for (const entry of raw) {
    if (typeof entry === 'string') {
      out.push({ label: entry, value: entry });
    } else if (entry && typeof entry === 'object') {
      const obj = entry as Record<string, unknown>;
      const value = String(obj.value ?? obj.label ?? '');
      const label = String(obj.label ?? value);
      out.push({
        label,
        value,
        description: typeof obj.description === 'string' ? obj.description : undefined,
        disabled: Boolean(obj.disabled),
      });
    }
  }
  return out;
}

function FieldMessages(props: { helper?: () => string; errors: () => string[] }) {
  return (
    <>
      <If when={props.errors().length > 0}>
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.danger }}>
          {props.errors()[0]}
        </Text>
      </If>
      <If when={props.errors().length === 0 && Boolean(props.helper?.())}>
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
          {props.helper?.()}
        </Text>
      </If>
    </>
  );
}

function renderCard(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const title = () => {
    const raw = p().title;
    return typeof raw === 'string' ? raw : '';
  };
  const description = () => {
    if (typeof p().description === 'string' && p().description) return p().description as string;
    if (typeof p().subtitle === 'string' && p().subtitle) return p().subtitle as string;
    return '';
  };
  const pad = () => resolvePadding(p().padding, 16);
  const container = () => specContainer(16, { inset: 4, lifted: true });

  return (
    <View
      style={{
        width: '100%',
        minWidth: 0,
        padding: pad(),
        gap: 12,
        ...container().style,
        overflow: 'hidden',
      }}
    >
      <If when={Boolean(title() || description() || ctx.hasSlot('header') || ctx.sourceRef())}>
        <View style={{ gap: 4 }}>
          <If when={Boolean(title() || ctx.sourceRef())}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <If when={Boolean(title())}>
                <Text
                  style={{
                    ...bodyStyleOf(theme()),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: theme().colors.text,
                    flex: 1,
                    minWidth: 0,
                    ...SINGLE_LINE_ELLIPSIS,
                  }}
                >
                  {title()}
                </Text>
              </If>
              <SourceRefChip
                sourceRef={ctx.sourceRef}
                canOpen={() => ctx.canOpenSourceRef()}
                onOpen={(ref) => void ctx.openSourceRef(ref)}
                compact
              />
            </View>
          </If>
          <If when={Boolean(description())}>
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
              {description()}
            </Text>
          </If>
          <If when={ctx.hasSlot('header')}>{ctx.renderSlot('header')}</If>
        </View>
      </If>
      <SpecSurfaceScope
        inset={Math.min(8, Math.max(4, Math.round(pad() / 2)))}
        radius={container().radius}
      >
        {ctx.children()}
        <If when={ctx.hasSlot('footer')}>
          <View
            style={{
              paddingTop: 12,
              borderTopWidth: 1,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            {ctx.renderSlot('footer')}
          </View>
        </If>
      </SpecSurfaceScope>
    </View>
  );
}

function renderStack(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const horizontal = () => p().direction === 'horizontal';
  const align = () => {
    switch (p().align) {
      case 'start':
        return 'flex-start' as const;
      case 'center':
        return 'center' as const;
      case 'end':
        return 'flex-end' as const;
      case 'baseline':
        return 'baseline' as const;
      default:
        return 'stretch' as const;
    }
  };
  const justify = () => {
    switch (p().justify) {
      case 'center':
        return 'center' as const;
      case 'end':
        return 'flex-end' as const;
      case 'between':
        return 'space-between' as const;
      case 'around':
        return 'space-around' as const;
      default:
        return 'flex-start' as const;
    }
  };

  return (
    <View
      style={{
        width: horizontal() ? undefined : '100%',
        minWidth: 0,
        flexDirection: horizontal() ? 'row' : 'column',
        gap: resolveGap(p().gap, 10),
        alignItems: align(),
        justifyContent: justify(),
        flexWrap: p().wrap ? 'wrap' : 'nowrap',
      }}
    >
      {ctx.children()}
    </View>
  );
}

function renderGrid(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const measuredWidth = signal(0);
  const gap = () => resolveGap(p().gap, 12);
  const cols = () => {
    const raw = typeof p().columns === 'number' ? Math.round(p().columns as number) : 2;
    const requested = Math.max(1, Math.min(6, raw));
    const width = measuredWidth() > 0 ? measuredWidth() : windowSize().width;
    if (theme().terminal) {
      if (width < 680) return 1;
      if (width < 960) return Math.min(requested, 2);
      return requested;
    }
    const minColWidth =
      typeof p().minColumnWidth === 'number' && Number.isFinite(p().minColumnWidth)
        ? Math.max(110, Math.round(p().minColumnWidth as number))
        : platform.idiom === 'phone'
          ? 148
          : 176;
    const fitting = Math.max(1, Math.floor((width + gap()) / (minColWidth + gap())));
    return Math.max(1, Math.min(requested, fitting));
  };

  return (
    <View
      onLayout={({ bounds }) => {
        const w = Math.round(bounds.size.width);
        if (w > 0 && Math.abs(w - measuredWidth()) >= 4) measuredWidth.set(w);
      }}
      style={{
        width: '100%',
        minWidth: 0,
        display: 'grid',
        gridTemplateColumns: `repeat(${cols()}, minmax(0, 1fr))`,
        gap: gap(),
      }}
    >
      {ctx.children()}
    </View>
  );
}

function renderBox(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  return (
    <View
      style={{
        minWidth: 0,
        flexDirection: p().direction === 'row' ? 'row' : 'column',
        gap: typeof p().gap === 'number' ? (p().gap as number) : 8,
        padding: typeof p().padding === 'number' ? (p().padding as number) : undefined,
        paddingHorizontal: typeof p().paddingX === 'number' ? (p().paddingX as number) : undefined,
        paddingVertical: typeof p().paddingY === 'number' ? (p().paddingY as number) : undefined,
        alignItems:
          (p().alignItems as 'flex-start' | 'center' | 'flex-end' | 'stretch') ?? 'stretch',
        justifyContent:
          (p().justifyContent as
            | 'flex-start'
            | 'center'
            | 'flex-end'
            | 'space-between'
            | 'space-around') ?? 'flex-start',
        flexGrow: typeof p().grow === 'number' ? (p().grow as number) : undefined,
        ...(p().bordered ? specSheet(10, { inset: 4 }) : {}),
      }}
    >
      <If when={Boolean(p().bordered)} else={ctx.children()}>
        <SpecSurfaceScope inset={4}>{ctx.children()}</SpecSurfaceScope>
      </If>
    </View>
  );
}

function renderSpacer(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const size = () => (typeof p().size === 'number' ? Math.max(0, p().size as number) : 12);
  return (
    <View
      style={
        p().flex
          ? { flex: 1, minWidth: 4, minHeight: 4 }
          : { width: size(), height: size(), flexShrink: 0 }
      }
    />
  );
}

function renderNewline(ctx: SpecElementRenderContext): JSX.Element {
  const count = () => {
    const raw = ctx.props().count;
    return typeof raw === 'number' && Number.isFinite(raw) ? Math.max(1, Math.round(raw)) : 1;
  };
  return <View style={{ height: count() * (theme().terminal ? 14 : 12), width: '100%' }} />;
}

function renderSeparator(ctx: SpecElementRenderContext): JSX.Element {
  const vertical = () => ctx.props().orientation === 'vertical';
  return (
    <View
      style={
        vertical()
          ? { width: 1, alignSelf: 'stretch', backgroundColor: theme().colors.lineSoft }
          : { width: '100%', height: 1, backgroundColor: theme().colors.lineSoft }
      }
    />
  );
}

function renderDivider(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const title = () => {
    const raw = p().title;
    return typeof raw === 'string' ? raw : '';
  };
  return (
    <If when={title()} else={renderSeparator(ctx)}>
      <View style={{ width: '100%', flexDirection: 'row', alignItems: 'center', gap: 8 }}>
        <View style={{ flex: 1, height: 1, backgroundColor: theme().colors.lineSoft }} />
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>{title()}</Text>
        <View style={{ flex: 1, height: 1, backgroundColor: theme().colors.lineSoft }} />
      </View>
    </If>
  );
}

function renderHeading(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const level = () => String(p().level ?? 'h2');
  const size = () => {
    if (theme().terminal) return 14;
    switch (level()) {
      case 'h1':
        return FONT_SIZES.heading;
      case 'h2':
        return FONT_SIZES.title;
      case 'h3':
        return FONT_SIZES.subtitle;
      default:
        return FONT_SIZES.body;
    }
  };
  return (
    <Text
      role="header"
      style={{
        fontSize: size(),
        lineHeight: proportionalLineHeight(size(), theme().terminal),
        fontWeight: FONT_WEIGHTS.semibold,
        color: theme().colors.text,
      }}
    >
      {String(p().text ?? '')}
    </Text>
  );
}

function renderText(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const color = () => {
    switch (p().color) {
      case 'secondary':
        return theme().colors.secondary;
      case 'muted':
        return theme().colors.muted;
      case 'accent':
        return theme().colors.accentText;
      case 'success':
        return theme().colors.success;
      case 'warning':
        return theme().colors.warning;
      case 'danger':
        return theme().colors.danger;
      default:
        return p().variant === 'muted' || p().variant === 'caption'
          ? theme().colors.muted
          : theme().colors.text;
    }
  };
  const base = () => {
    switch (p().variant) {
      case 'caption':
      case 'muted':
        return captionStyleOf(theme());
      case 'code':
        return codeStyleOf(theme());
      case 'lead':
        return bodyStyleOf(theme());
      default:
        return resolveSecondaryTextStyle(theme());
    }
  };

  return (
    <Text
      style={[
        {
          ...base(),
          color: color(),
          fontWeight: p().bold ? FONT_WEIGHTS.semibold : undefined,
          fontStyle: p().italic ? 'italic' : undefined,
          textAlign: (p().align as 'left' | 'center' | 'right') ?? undefined,
          ...(p().variant === 'code'
            ? {
                backgroundColor: theme().colors.raised,
                paddingHorizontal: 4,
                borderRadius: resolveThemeNominalRadius(theme(), 4),
              }
            : {}),
        },
        p().truncate ? { numberOfLines: 1, textOverflow: 'ellipsis' } : {},
      ]}
    >
      {String(p().text ?? '')}
    </Text>
  );
}

function renderMarkdown(ctx: SpecElementRenderContext): JSX.Element {
  const runtime = useSpecRuntime();
  const content = () => String(ctx.props().content ?? '');
  return (
    <MessageTextView
      markdown={content()}
      selectable
      options={{ preserveLineBreaks: true }}
      sessionId={runtime.sessionId}
      canOpen={Boolean(runtime.openLink)}
      onLinkPress={(e) => {
        const target = e.target;
        if (runtime.openLink && (!target || target.isLive())) {
          void runtime.openLink(e.url, () => (target ? target.focus() : false));
        }
      }}
      renderImage={(image, context) =>
        runtime.sessionId ? (
          <MarkdownImageView
            image={() => image}
            sessionId={runtime.sessionId}
            linked={context.link != null}
            flow={context.flow}
            lineHeight={context.lineHeight}
          />
        ) : (
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
            {image.alt || image.src}
          </Text>
        )
      }
      styles={{
        root: { ...resolveSecondaryTextStyle(theme()), color: theme().colors.text },
        paragraph: resolveSecondaryTextStyle(theme()),
        link: { color: theme().colors.accentText },
        code: {
          color: theme().colors.text,
          backgroundColor: theme().colors.raised,
          borderRadius: resolveThemeNominalRadius(theme(), 4),
        },
      }}
    />
  );
}

function renderCodeBlock(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  return (
    <TextView
      document={{
        blocks: [
          {
            type: 'codeBlock',
            language: typeof p().language === 'string' ? (p().language as string) : undefined,
            code: String(p().code ?? ''),
          },
        ],
      }}
      selectable
      renderCodeBlockAction={(action) => <CodeBlockAction action={action} />}
      codeBlockActions={codeBlockActions()}
      styles={{
        ...codeBlockStyles(theme().colors.text, theme().terminal ? 0 : 8),
        codeBlock: {
          backgroundColor: theme().colors.background,
          borderColor: theme().colors.line,
          borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 8),
        },
      }}
    />
  );
}

function renderBadge(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const pillTone = (): PillTone => {
    switch (p().variant) {
      case 'success':
        return 'success';
      case 'warning':
        return 'warning';
      case 'danger':
      case 'destructive':
        return 'danger';
      case 'info':
        return 'accent';
      default:
        return 'neutral';
    }
  };
  return <Pill tone={pillTone()} label={String(p().text ?? '')} surface="sheet" />;
}

function renderStatusLine(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const iconInfo = () => {
    switch (p().status) {
      case 'success':
        return { icon: 'statusSuccess' as const, color: theme().colors.success };
      case 'warning':
        return { icon: 'statusStopped' as const, color: theme().colors.warning };
      case 'error':
        return { icon: 'statusError' as const, color: theme().colors.danger };
      case 'pending':
        return { icon: 'statusPending' as const, color: theme().colors.muted };
      default:
        return { icon: 'statusRecorded' as const, color: theme().colors.accentText };
    }
  };

  const hasDetail = () => {
    const detail = p().detail;
    return typeof detail === 'string' && detail.length > 0;
  };

  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'flex-start',
        gap: 8,
        minWidth: 0,
        maxWidth: '100%',
        flexShrink: 1,
      }}
    >
      <View
        style={{
          height: resolveSecondaryTextStyle(theme()).lineHeight,
          justifyContent: 'center',
          flexShrink: 0,
        }}
      >
        <Icon name={iconInfo().icon} color={iconInfo().color} />
      </View>
      <View
        style={{
          flex: 1,
          minWidth: 0,
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          justifyContent: 'space-between',
          columnGap: 8,
          rowGap: 2,
        }}
      >
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: theme().colors.text,
            flexShrink: 1,
            minWidth: 0,
            maxWidth: '100%',
          }}
        >
          {String(p().label ?? '')}
        </Text>
        <If when={hasDetail()}>
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: theme().colors.muted,
              flexShrink: 1,
              minWidth: 0,
              maxWidth: '100%',
            }}
          >
            {String(p().detail)}
          </Text>
        </If>
      </View>
    </View>
  );
}

function renderAlert(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const accentColor = () => {
    switch (p().type) {
      case 'success':
        return theme().colors.success;
      case 'warning':
        return theme().colors.warning;
      case 'error':
      case 'destructive':
        return theme().colors.danger;
      default:
        return theme().colors.accent;
    }
  };

  return (
    <View
      style={{
        width: '100%',
        padding: theme().terminal ? 8 : 12,
        gap: 4,
        backgroundColor: theme().terminal
          ? theme().surfaces.group.background
          : theme().surfaces.sheet.background,
        borderWidth: theme().geometry.lineWidth,
        borderColor: accentColor(),
        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 10),
      }}
    >
      <Text
        style={{
          ...resolveSecondaryTextStyle(theme()),
          fontWeight: FONT_WEIGHTS.medium,
          color: accentColor(),
        }}
      >
        {String(p().title ?? '')}
      </Text>
      <If when={typeof p().description === 'string' && p().description}>
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
          {String(p().description)}
        </Text>
      </If>
    </View>
  );
}

function renderCallout(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const stripe = () => {
    switch (p().type) {
      case 'tip':
        return theme().colors.success;
      case 'warning':
        return theme().colors.warning;
      case 'caution':
        return theme().colors.danger;
      default:
        return theme().colors.accent;
    }
  };

  return (
    <View
      style={{
        width: '100%',
        paddingLeft: 12,
        paddingRight: 12,
        paddingVertical: 8,
        gap: 4,
        backgroundColor: theme().surfaces.group.background,
        borderLeftWidth: 3,
        borderLeftColor: stripe(),
        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 6),
      }}
    >
      <If when={typeof p().title === 'string' && p().title}>
        <Text
          style={{ ...captionStyleOf(theme()), fontWeight: FONT_WEIGHTS.medium, color: stripe() }}
        >
          {String(p().title)}
        </Text>
      </If>
      <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.secondary }}>
        {String(p().content ?? '')}
      </Text>
    </View>
  );
}

function renderMetric(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const surface = useSpecSurfaceDepth();
  const tile = () =>
    resolveSpecSurface(theme(), surface, surface.depth === 0 ? 'card' : 'tile', { inset: 4 });
  const trendStatus = () => {
    switch (p().trend) {
      case 'up':
        return 'success';
      case 'down':
        return 'danger';
      default:
        return 'neutral';
    }
  };
  const tone = () => resolveSpecTone(trendStatus(), theme(), tile().backgroundHex);
  const spark = () =>
    Array.isArray(p().sparkline)
      ? (p().sparkline as unknown[]).map(Number).filter(Number.isFinite)
      : [];
  const sharp = () => theme().terminal || resolveThemeCornerRadius(theme(), { kind: 'sheet' }) <= 0;

  return (
    <View
      style={{
        padding: theme().terminal ? 8 : 16,
        gap: 8,
        ...tile().style,
        minWidth: 0,
        ...specTransition(theme(), 'border-color, box-shadow', theme().motion.hoverIn),
      }}
      hoverStyle={
        theme().terminal || theme().highContrast
          ? undefined
          : {
              borderColor: withAlpha(theme().colors.line, theme().dark ? 0.82 : 0.96),
            }
      }
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
        }}
      >
        <Text
          style={{
            fontSize: theme().typography.fontSizes.caption,
            lineHeight: proportionalLineHeight(
              theme().typography.fontSizes.caption,
              theme().terminal,
            ),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.muted,
            flex: 1,
            minWidth: 0,
            ...SINGLE_LINE_ELLIPSIS,
          }}
        >
          {String(p().label ?? '')}
        </Text>
        <SourceRefChip
          sourceRef={ctx.sourceRef}
          canOpen={() => ctx.canOpenSourceRef()}
          onOpen={(ref) => void ctx.openSourceRef(ref)}
          compact
        />
      </View>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'flex-end',
          justifyContent: 'space-between',
          gap: 12,
        }}
      >
        <View style={{ gap: 4, minWidth: 0, flex: 1 }}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8, flexWrap: 'wrap' }}>
            <Text
              style={{
                fontSize: theme().terminal ? 14 : 26,
                lineHeight: theme().terminal ? 18 : 30,
                letterSpacing: theme().terminal ? 0 : -0.6,
                fontWeight: FONT_WEIGHTS.bold,
                color: theme().colors.text,
                ...TABULAR_NUMS,
              }}
            >
              {String(p().value ?? '')}
            </Text>
            <If when={typeof p().change === 'string' && p().change}>
              <View
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 2,
                  backgroundColor: tone().fill,
                  borderWidth: 1,
                  borderColor: tone().border,
                  ...continuousCorner(theme(), sharp() ? 0 : capsuleRadius(20)),
                }}
              >
                <Text
                  style={{
                    fontSize: theme().typography.fontSizes.caption,
                    lineHeight: proportionalLineHeight(
                      theme().typography.fontSizes.caption,
                      theme().terminal,
                    ),
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: tone().ink,
                    ...TABULAR_NUMS,
                  }}
                >
                  {String(p().change)}
                </Text>
              </View>
            </If>
          </View>
          <If when={typeof p().caption === 'string' && p().caption}>
            <Text
              style={{
                fontSize: theme().typography.fontSizes.caption,
                lineHeight: proportionalLineHeight(
                  theme().typography.fontSizes.caption,
                  theme().terminal,
                ),
                color: theme().colors.muted,
                ...SINGLE_LINE_ELLIPSIS,
              }}
            >
              {String(p().caption)}
            </Text>
          </If>
        </View>
        <If when={spark().length > 1}>
          <MiniSparkline theme={chartTheme} values={spark} color={() => tone().solid} />
        </If>
      </View>
    </View>
  );
}

function renderKeyValue(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const rows = () => {
    if (Array.isArray(p().items)) {
      return (p().items as unknown[])
        .filter((r): r is Record<string, unknown> => Boolean(r) && typeof r === 'object')
        .map((r) => ({ key: String(r.key ?? ''), value: String(r.value ?? '') }));
    }
    if (p().label !== undefined) {
      return [{ key: String(p().label ?? ''), value: String(p().value ?? '') }];
    }
    return [];
  };

  return (
    <View style={{ width: '100%', gap: 2 }}>
      <Each of={rows()} key={(r) => r.key}>
        {(r, index) => (
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'baseline',
              justifyContent: 'space-between',
              gap: 12,
              paddingVertical: 4,
              paddingHorizontal: p().striped ? 8 : 0,
              backgroundColor: p().striped && index() % 2 === 1 ? theme().colors.raised : undefined,
              borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 4),
            }}
          >
            <Text
              style={{ ...captionStyleOf(theme()), color: theme().colors.muted, flexShrink: 0 }}
            >
              {r().key}
            </Text>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.text,
                textAlign: 'right',
                flexShrink: 1,
              }}
            >
              {r().value}
            </Text>
          </View>
        )}
      </Each>
    </View>
  );
}

type TableCol = {
  key: string;
  header: string;
  align?: 'left' | 'center' | 'right';
  width?: number;
  sortable?: boolean;
};

function renderTable(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const sortCol = signal<number | null>(null);
  const sortAsc = signal(true);

  const columns = (): TableCol[] => {
    const raw = Array.isArray(p().columns) ? (p().columns as unknown[]) : [];
    return raw.map((col, idx) => {
      if (typeof col === 'string') return { key: String(idx), header: col };
      if (col && typeof col === 'object') {
        const obj = col as Record<string, unknown>;
        return {
          key: String(obj.key ?? idx),
          header: String(obj.header ?? obj.label ?? obj.key ?? ''),
          align: (obj.align as 'left' | 'center' | 'right') ?? undefined,
          width: typeof obj.width === 'number' ? (obj.width as number) : undefined,
          sortable: typeof obj.sortable === 'boolean' ? obj.sortable : undefined,
        };
      }
      return { key: String(idx), header: '' };
    });
  };

  const isColumnSortable = (col: TableCol | undefined): boolean =>
    Boolean(col && (col.sortable ?? Boolean(p().sortable)));

  const normalizedRows = (): string[][] => {
    const cols = columns();
    const rawSource = p().rows ?? p().data;
    const rawRows = Array.isArray(rawSource) ? (rawSource as unknown[]) : [];
    const base = rawRows.map((row) => {
      if (Array.isArray(row)) {
        return cols.map((_, idx) => String(row[idx] ?? ''));
      }
      if (row && typeof row === 'object') {
        const obj = row as Record<string, unknown>;
        return cols.map((c) => String(obj[c.key] ?? ''));
      }
      return cols.map(() => '');
    });

    const idx = sortCol();
    if (idx === null || idx < 0 || idx >= cols.length || !isColumnSortable(cols[idx])) {
      return base;
    }
    const asc = sortAsc();
    return [...base].sort((a, b) => compareTableCells(a[idx] ?? '', b[idx] ?? '', asc));
  };

  const surface = useSpecSurfaceDepth();
  const tableBox = () =>
    resolveSpecSurface(theme(), surface, surface.depth === 0 ? 'card' : 'well', { inset: 4 });
  const cellInk = (val: string): string => {
    const trimmed = val.trim();
    if (/^-[0-9]/.test(trimmed) && /(%|ms|s|px|MB|KB|pass)/i.test(trimmed)) {
      return resolveSpecTone('success', theme(), tableBox().backgroundHex).ink;
    }
    if (/^\+[0-9]/.test(trimmed) && /(%|ms|s|px|MB|KB|pass)/i.test(trimmed)) {
      return resolveSpecTone('danger', theme(), tableBox().backgroundHex).ink;
    }
    return theme().colors.text;
  };

  return (
    <View style={{ width: '100%', gap: 8 }}>
      <View
        style={{
          width: '100%',
          ...tableBox().style,
          overflow: 'hidden',
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            backgroundColor: 'transparent',
            borderBottomWidth: 1,
            borderBottomColor: theme().colors.line,
          }}
        >
          <Each of={columns()} key={(c) => `${c.key}:${c.header}`}>
            {(col, idx) => {
              const colSortable = () => isColumnSortable(col());
              const cellStyle = () => ({
                ...(col().width
                  ? { width: col().width, flexShrink: 0 }
                  : { flex: idx() === 0 ? 1.65 : 1, minWidth: 0 }),
                paddingHorizontal: theme().terminal ? 8 : 12,
                paddingVertical: theme().terminal ? 4 : 8,
                flexDirection: 'row' as const,
                alignItems: 'center' as const,
                justifyContent:
                  col().align === 'right'
                    ? ('flex-end' as const)
                    : col().align === 'center'
                      ? ('center' as const)
                      : ('flex-start' as const),
                gap: 4,
              });
              return (
                <If
                  when={colSortable()}
                  else={
                    <View style={cellStyle()}>
                      <Text
                        style={{
                          fontSize: theme().typography.fontSizes.caption,
                          lineHeight: proportionalLineHeight(
                            theme().typography.fontSizes.caption,
                            theme().terminal,
                          ),
                          fontWeight: FONT_WEIGHTS.medium,
                          color: theme().colors.muted,
                        }}
                      >
                        {col().header}
                      </Text>
                    </View>
                  }
                >
                  <Button
                    emphasis="quiet"
                    accessibilityLabel={col().header}
                    onPress={() => {
                      const current = sortCol();
                      if (current === idx()) {
                        sortAsc.set(!sortAsc());
                      } else {
                        sortCol.set(idx());
                        sortAsc.set(true);
                      }
                    }}
                    style={cellStyle()}
                    focusStyle={resolveFocusRingStyle(theme())}
                  >
                    <Text
                      style={{
                        fontSize: theme().typography.fontSizes.caption,
                        lineHeight: proportionalLineHeight(
                          theme().typography.fontSizes.caption,
                          theme().terminal,
                        ),
                        fontWeight: FONT_WEIGHTS.medium,
                        color: sortCol() === idx() ? theme().colors.text : theme().colors.muted,
                      }}
                    >
                      {col().header}
                    </Text>
                    <If when={sortCol() === idx()}>
                      <Text
                        style={{
                          fontSize: theme().typography.fontSizes.caption,
                          color: theme().colors.accentText,
                        }}
                      >
                        {sortAsc() ? '↑' : '↓'}
                      </Text>
                    </If>
                  </Button>
                </If>
              );
            }}
          </Each>
        </View>
        <Each of={normalizedRows()} key={(row, idx) => `${idx}:${row.join('|')}`}>
          {(row, rIdx) => (
            <View
              style={{
                flexDirection: 'row',
                borderTopWidth: rIdx() > 0 ? 1 : 0,
                borderTopColor: withAlpha(theme().colors.line, theme().dark ? 0.42 : 0.55),
                backgroundColor:
                  p().striped && rIdx() % 2 === 1
                    ? withAlpha(theme().colors.text, theme().dark ? 0.025 : 0.02)
                    : 'transparent',
                ...specTransition(theme(), 'background-color', theme().motion.hoverIn),
              }}
              hoverStyle={
                theme().terminal
                  ? undefined
                  : {
                      backgroundColor: withAlpha(theme().colors.text, theme().dark ? 0.045 : 0.03),
                    }
              }
            >
              <Each of={columns()} key={(c) => c.key}>
                {(col, cIdx) => {
                  const textVal = () => row()[cIdx()] ?? '';
                  const numeric = () => col().align === 'right' || looksNumericCell(textVal());
                  return (
                    <View
                      style={{
                        ...(col().width
                          ? { width: col().width, flexShrink: 0 }
                          : { flex: cIdx() === 0 ? 1.65 : 1, minWidth: 0 }),
                        paddingHorizontal: theme().terminal ? 8 : 12,
                        paddingVertical: theme().terminal ? 4 : 8,
                      }}
                    >
                      <Text
                        style={{
                          ...resolveSecondaryTextStyle(theme()),
                          color: cellInk(textVal()),
                          fontWeight:
                            cIdx() === 0
                              ? FONT_WEIGHTS.medium
                              : cellInk(textVal()) !== theme().colors.text
                                ? FONT_WEIGHTS.semibold
                                : FONT_WEIGHTS.regular,
                          textAlign: col().align ?? 'left',
                          ...SINGLE_LINE_ELLIPSIS,
                          ...(numeric() ? TABULAR_NUMS : {}),
                        }}
                      >
                        {textVal()}
                      </Text>
                    </View>
                  );
                }}
              </Each>
            </View>
          )}
        </Each>
      </View>
      <If when={typeof p().caption === 'string' && p().caption}>
        <Text
          style={{
            fontSize: theme().typography.fontSizes.caption,
            lineHeight: proportionalLineHeight(
              theme().typography.fontSizes.caption,
              theme().terminal,
            ),
            color: theme().colors.muted,
          }}
        >
          {String(p().caption)}
        </Text>
      </If>
    </View>
  );
}

function renderList(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const items = () =>
    Array.isArray(p().items) ? (p().items as unknown[]).map((i) => String(i ?? '')) : [];
  const ordered = () => Boolean(p().ordered);

  return (
    <View style={{ width: '100%', gap: p().divided ? 0 : 6 }}>
      <Each of={items()} key={(item, idx) => `${idx}:${item}`}>
        {(item, idx) => (
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'flex-start',
              gap: 8,
              paddingVertical: p().divided ? 6 : 0,
              borderTopWidth: p().divided && idx() > 0 ? 1 : 0,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                color: theme().colors.muted,
                flexShrink: 0,
              }}
            >
              {ordered() ? `${idx() + 1}.` : '•'}
            </Text>
            <Text
              style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text, flex: 1 }}
            >
              {item()}
            </Text>
          </View>
        )}
      </Each>
      {ctx.children()}
    </View>
  );
}

function renderListItem(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const hasPress = () => Boolean(ctx.element().on && 'press' in ctx.element().on!);
  const body = () => (
    <>
      <If when={typeof p().leading === 'string' && p().leading}>
        <Text
          style={{ ...captionStyleOf(theme()), color: theme().colors.accentText, flexShrink: 0 }}
        >
          {String(p().leading)}
        </Text>
      </If>
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: theme().colors.text,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {String(p().title ?? '')}
        </Text>
        <If when={typeof p().subtitle === 'string' && p().subtitle}>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {String(p().subtitle)}
          </Text>
        </If>
      </View>
      <If when={typeof p().trailing === 'string' && p().trailing}>
        <Text
          style={{ ...captionStyleOf(theme()), color: theme().colors.secondary, flexShrink: 0 }}
        >
          {String(p().trailing)}
        </Text>
      </If>
    </>
  );

  return hasPress() ? (
    <Button
      emphasis="quiet"
      accessibilityLabel={String(p().title ?? '')}
      onPress={() => ctx.emit('press')}
      style={{
        width: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
        paddingVertical: 6,
        paddingHorizontal: 8,
        borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), 8),
      }}
      hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
      activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
      focusStyle={resolveFocusRingStyle(theme())}
    >
      {body()}
    </Button>
  ) : (
    <View
      style={{
        width: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        gap: 10,
        paddingVertical: 4,
      }}
    >
      {body()}
    </View>
  );
}

function renderTimeline(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const items = () => {
    const raw = Array.isArray(p().items) ? (p().items as unknown[]) : [];
    return raw
      .filter((r): r is Record<string, unknown> => Boolean(r) && typeof r === 'object')
      .map((r) => ({
        title: String(r.title ?? ''),
        description: typeof r.description === 'string' ? r.description : '',
        time: typeof r.time === 'string' ? r.time : '',
        status: String(r.status ?? 'completed'),
      }));
  };

  return (
    <View style={{ width: '100%', gap: 10 }}>
      <Each of={items()} key={(it, idx) => `${idx}:${it.title}`}>
        {(it) => {
          const dotColor = () => {
            switch (it().status) {
              case 'completed':
                return theme().colors.success;
              case 'active':
                return theme().colors.accent;
              case 'error':
                return theme().colors.danger;
              default:
                return theme().colors.muted;
            }
          };
          return (
            <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 10 }}>
              <View
                style={{
                  width: 10,
                  height: 10,
                  marginTop: 5,
                  borderRadius: 5,
                  backgroundColor: dotColor(),
                  flexShrink: 0,
                }}
              />
              <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      fontWeight: FONT_WEIGHTS.medium,
                      color: theme().colors.text,
                    }}
                  >
                    {it().title}
                  </Text>
                  <If when={it().time}>
                    <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                      {it().time}
                    </Text>
                  </If>
                </View>
                <If when={it().description}>
                  <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
                    {it().description}
                  </Text>
                </If>
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function ProgressRow(props: {
  ratio: () => number;
  label: () => string;
  showValue: () => boolean;
  color: () => string;
}) {
  const clamped = () => Math.max(0, Math.min(1, props.ratio()));
  const pct = () => Math.round(clamped() * 100);
  const terminalBar = () => {
    const slots = 20;
    const filled = Math.round(clamped() * slots);
    return `${'█'.repeat(filled)}${'░'.repeat(slots - filled)}`;
  };

  return (
    <View style={{ width: '100%', gap: 4 }}>
      <If when={props.label() || props.showValue()}>
        <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
            {props.label()}
          </Text>
          <If when={props.showValue()}>
            <Text
              style={{
                ...captionStyleOf(theme()),
                color: theme().colors.muted,
                ...TABULAR_NUMS,
              }}
            >{`${pct()}%`}</Text>
          </If>
        </View>
      </If>
      <If
        when={!theme().terminal}
        else={
          <Text style={{ ...codeStyleOf(theme()), color: props.color() }}>{terminalBar()}</Text>
        }
      >
        {(() => {
          const fillScale = createAnimatedValue(Math.max(0.001, pct() / 100));
          effect(() => {
            const target = Math.max(0.001, Math.min(1, pct() / 100));
            if (theme().reducedMotion) {
              fillScale.set(target);
            } else {
              void fillScale.spring(target, SPEC_SPRING);
            }
          });
          cleanup(() => fillScale.stop());
          const sharp = () => resolveThemeCornerRadius(theme(), { kind: 'sheet' }) <= 0;
          const barRadius = () => (sharp() ? 0 : capsuleRadius(8));
          return (
            <View
              style={{
                width: '100%',
                height: 8,
                ...continuousCorner(theme(), barRadius()),
                backgroundColor: withAlpha(theme().colors.text, theme().dark ? 0.1 : 0.08),
                overflow: 'hidden',
              }}
            >
              <View
                style={{
                  width: '100%',
                  height: '100%',
                  transformOrigin: 'left center',
                  transform: [{ scaleX: fillScale }],
                  ...continuousCorner(theme(), barRadius()),
                  backgroundColor: props.color(),
                }}
              />
            </View>
          );
        })()}
      </If>
    </View>
  );
}

function resolveBarColor(raw: unknown): string {
  switch (raw) {
    case 'success':
      return theme().colors.success;
    case 'warning':
      return theme().colors.warning;
    case 'danger':
      return theme().colors.danger;
    default:
      return theme().colors.accent;
  }
}

function renderProgress(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const max = () => {
    const m = Number(p().max ?? 100);
    return Number.isFinite(m) && m > 0 ? m : 100;
  };
  const ratio = () => (Number(p().value ?? 0) || 0) / max();
  return (
    <ProgressRow
      ratio={ratio}
      label={() => (typeof p().label === 'string' ? (p().label as string) : '')}
      showValue={() => p().showValue !== false}
      color={() => resolveBarColor(p().color)}
    />
  );
}

function renderProgressBar(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const ratio = () => {
    const prog = Number(p().progress ?? 0) || 0;
    const tot = p().total !== undefined && p().total !== null ? Number(p().total) : undefined;
    if (tot !== undefined && Number.isFinite(tot) && tot > 0) return prog / tot;
    return prog <= 1 ? prog : prog / 100;
  };
  return (
    <ProgressRow
      ratio={ratio}
      label={() => (typeof p().label === 'string' ? (p().label as string) : '')}
      showValue={() => true}
      color={() => resolveBarColor(p().color)}
    />
  );
}

function renderTabs(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => undefined);
  const tabs = () => {
    const raw = Array.isArray(p().tabs) ? (p().tabs as unknown[]) : [];
    return raw
      .filter((t): t is Record<string, unknown> => Boolean(t) && typeof t === 'object')
      .map((t) => ({
        label: String(t.label ?? t.value ?? ''),
        value: String(t.value ?? ''),
        content: typeof t.content === 'string' ? t.content : undefined,
      }));
  };
  const own = signal<string | null>(null);
  const active = () => {
    if (p().value !== undefined && p().value !== null) return String(p().value);
    if (own() !== null) return own()!;
    if (typeof p().defaultValue === 'string' && p().defaultValue) return p().defaultValue as string;
    return tabs()[0]?.value ?? '';
  };

  const inlineContent = () => tabs().find((t) => t.value === active())?.content;

  const tabBounds = signal<ReadonlyMap<string, { x: number; width: number }>>(new Map());
  const scrollWidth = signal(0);
  const trackWidth = signal(0);
  const activeRect = () => tabBounds().get(active()) ?? null;
  const thumbX = createAnimatedValue(0);
  const thumbW = createAnimatedValue(0);
  let hasInitialThumb = false;

  effect(() => {
    const rect = activeRect();
    if (!rect || rect.width <= 0) return;
    if (!hasInitialThumb || theme().terminal || theme().reducedMotion) {
      hasInitialThumb = true;
      thumbX.set(rect.x);
      thumbW.set(rect.width);
      return;
    }
    void thumbX.spring(rect.x, SPEC_SPRING);
    void thumbW.spring(rect.width, SPEC_SPRING);
  });
  cleanup(() => {
    thumbX.stop();
    thumbW.stop();
  });

  const segmented = () => resolveSegmentedRecipe(theme());
  const trackRadius = () => {
    const r = resolveThemeCornerRadius(theme(), { kind: 'control' });
    return theme().terminal || r <= 0 ? 0 : Math.min(12, r + 2);
  };
  const thumbRadius = () => concentricRadius(trackRadius(), 4);
  const overflows = () => scrollWidth() > 0 && trackWidth() > scrollWidth() + 4;

  return (
    <ActiveTabCtx.Provider value={active}>
      <View style={{ width: '100%', minWidth: 0, gap: 12 }}>
        <View
          onLayout={({ bounds }) => scrollWidth.set(Math.round(bounds.size.width))}
          style={{
            maxWidth: '100%',
            alignSelf: 'flex-start',
            ...(overflows() && !theme().terminal
              ? {
                  maskImage: 'linear-gradient(90deg, black 0%, black 90%, transparent 100%)',
                }
              : {}),
          }}
        >
          <Scroll horizontal style={{ maxWidth: '100%' }}>
            <View
              onLayout={({ bounds }) => trackWidth.set(Math.round(bounds.size.width))}
              style={{
                position: 'relative',
                flexDirection: 'row',
                flexWrap: 'nowrap',
                alignItems: 'center',
                gap: 4,
                padding: 4,
                backgroundColor: segmented().wellBackgroundColor,
                borderWidth: 1,
                borderColor:
                  segmented().wellBorderColor ??
                  withAlpha(theme().colors.line, theme().dark ? 0.24 : 0.28),
                ...(!theme().terminal && !theme().highContrast
                  ? {
                      boxShadow: theme().dark
                        ? 'inset 0 1px 2px rgba(0,0,0,0.3)'
                        : 'inset 0 1px 2px rgba(15,23,42,0.05)',
                    }
                  : {}),
                ...continuousCorner(theme(), trackRadius()),
                alignSelf: 'flex-start',
              }}
            >
              <If when={!theme().terminal && activeRect() !== null}>
                <Canvas
                  accessibilityElementsHidden
                  style={[
                    {
                      position: 'absolute',
                      top: 0,
                      left: 0,
                      right: 0,
                      bottom: 0,
                    },
                    { pointerEvents: 'none' },
                  ]}
                  draw={(cx, { height }) => {
                    const t = theme();
                    const seg = segmented();
                    const r = thumbRadius();
                    const pad = 4;
                    const h = Math.max(4, height - pad * 2);
                    cx.fillStyle = seg.selectedBackgroundColor;
                    cx.beginPath();
                    cx.roundRect(thumbX, pad, thumbW, h, r);
                    cx.fill();
                    cx.strokeStyle = t.highContrast
                      ? t.colors.text
                      : withAlpha(t.colors.line, t.dark ? 0.65 : 0.72);
                    cx.lineWidth = t.highContrast ? 1.5 : 1;
                    cx.stroke();
                    if (!t.highContrast && r > 0) {
                      cx.strokeStyle = t.dark ? 'rgba(255,255,255,0.08)' : 'rgba(255,255,255,0.9)';
                      cx.lineWidth = 1;
                      cx.beginPath();
                      cx.moveTo(thumbX.add(r), pad + 0.5);
                      cx.lineTo(thumbX.add(thumbW).sub(r), pad + 0.5);
                      cx.stroke();
                    }
                  }}
                />
              </If>
              <Each of={tabs()} key={(t) => t.value}>
                {(tab) => {
                  const selected = () => active() === tab().value;
                  return (
                    <Button
                      role="tab"
                      accessibilityLabel={tab().label}
                      selected={selected()}
                      onLayout={({ bounds }) => {
                        const key = tab().value;
                        const x = Math.round(bounds.origin.x);
                        const width = Math.round(bounds.size.width);
                        const prev = tabBounds().get(key);
                        if (
                          !prev ||
                          Math.abs(prev.x - x) >= 1 ||
                          Math.abs(prev.width - width) >= 1
                        ) {
                          const next = new Map(tabBounds());
                          next.set(key, { x, width });
                          tabBounds.set(next);
                        }
                      }}
                      onPress={() => {
                        own.set(tab().value);
                        bound.write(tab().value);
                        ctx.emit('change');
                      }}
                      style={{
                        minHeight: isTouchIdiom() ? 36 : 28,
                        height: isTouchIdiom() ? 36 : 28,
                        paddingHorizontal: 12,
                        paddingVertical: 0,
                        flexShrink: 0,
                        borderWidth: 1,
                        borderColor: 'transparent',
                        ...continuousCorner(theme(), thumbRadius()),
                        justifyContent: 'center',
                        backgroundColor:
                          theme().terminal && selected()
                            ? segmented().selectedBackgroundColor
                            : 'transparent',
                      }}
                      hoverStyle={
                        selected()
                          ? undefined
                          : { backgroundColor: segmented().hoverBackgroundColor }
                      }
                      activeStyle={{ backgroundColor: segmented().hoverBackgroundColor }}
                      emphasis="bare"
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Text
                        style={{
                          ...captionStyleOf(theme()),
                          color: selected()
                            ? segmented().selectedForegroundColor
                            : segmented().unselectedForegroundColor,
                          fontWeight: FONT_WEIGHTS.medium,
                          ...SINGLE_LINE_ELLIPSIS,
                        }}
                      >
                        {tab().label}
                      </Text>
                    </Button>
                  );
                }}
              </Each>
            </View>
          </Scroll>
        </View>
        <If when={Boolean(inlineContent())}>
          <SpecReveal index={0}>
            <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}>
              {inlineContent()}
            </Text>
          </SpecReveal>
        </If>
        <Each
          of={active() !== 'default' && ctx.hasSlot(active()) ? [active()] : []}
          key={(slotName) => slotName}
        >
          {(slotName) => <SpecReveal index={0}>{ctx.renderSlot(slotName())}</SpecReveal>}
        </Each>
        {ctx.children()}
      </View>
    </ActiveTabCtx.Provider>
  );
}

function renderTabContent(ctx: SpecElementRenderContext): JSX.Element {
  const activeTab = ActiveTabCtx();
  const visible = () => {
    const explicit = ctx.props().activeValue;
    if (typeof explicit === 'string') {
      return explicit === String(ctx.props().value ?? '');
    }
    return !activeTab || activeTab() === String(ctx.props().value ?? '');
  };
  return (
    <If when={visible()}>
      <SpecReveal index={0}>{ctx.children()}</SpecReveal>
    </If>
  );
}

function renderAccordion(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const initial = Array.isArray(p().defaultOpen)
    ? new Set((p().defaultOpen as unknown[]).map(Number).filter(Number.isInteger))
    : new Set<number>([0]);
  const openSet = signal<Set<number>>(initial);

  const items = () => {
    const raw = Array.isArray(p().items) ? (p().items as unknown[]) : [];
    return raw
      .filter((r): r is Record<string, unknown> => Boolean(r) && typeof r === 'object')
      .map((r) => ({
        title: String(r.title ?? ''),
        content: String(r.content ?? ''),
      }));
  };

  const surface = useSpecSurfaceDepth();
  const box = () =>
    resolveSpecSurface(theme(), surface, surface.depth === 0 ? 'card' : 'well', { inset: 4 });

  return (
    <View
      style={{
        width: '100%',
        ...box().style,
        overflow: 'hidden',
      }}
    >
      <Each of={items()} key={(item, idx) => `${idx}:${item.title}`}>
        {(item, idx) => {
          const isOpen = () => openSet().has(idx());
          return (
            <View
              style={{
                borderTopWidth: idx() > 0 ? 1 : 0,
                borderTopColor: withAlpha(theme().colors.line, theme().dark ? 0.45 : 0.55),
              }}
            >
              <Button
                emphasis="quiet"
                accessibilityLabel={item().title}
                selected={isOpen()}
                onPress={() => {
                  const next = new Set(openSet());
                  if (next.has(idx())) {
                    next.delete(idx());
                  } else {
                    if (p().type !== 'multiple') next.clear();
                    next.add(idx());
                  }
                  openSet.set(next);
                }}
                style={{
                  width: '100%',
                  paddingHorizontal: 16,
                  paddingVertical: 12,
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  gap: 8,
                }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <Text
                  style={{
                    ...resolveSecondaryTextStyle(theme()),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: theme().colors.text,
                    flex: 1,
                    minWidth: 0,
                    ...SINGLE_LINE_ELLIPSIS,
                  }}
                >
                  {item().title}
                </Text>
                <DisclosureChevron open={isOpen()} size={14} surface="group" />
              </Button>
              <If when={isOpen()}>
                <SpecReveal index={0} style={{ paddingHorizontal: 16, paddingBottom: 12 }}>
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(theme()),
                      color: theme().colors.secondary,
                    }}
                  >
                    {item().content}
                  </Text>
                </SpecReveal>
              </If>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function renderCollapsible(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'open', () => undefined);
  const own = signal(Boolean(p().defaultOpen));
  const open = () => (typeof p().open === 'boolean' ? (p().open as boolean) : own());

  const surface = useSpecSurfaceDepth();
  const container = () =>
    resolveSpecSurface(theme(), surface, surface.depth === 0 ? 'card' : 'well', { inset: 4 });

  return (
    <View
      style={{
        width: '100%',
        ...container().style,
        overflow: 'hidden',
      }}
    >
      <Button
        emphasis="quiet"
        accessibilityLabel={String(p().title ?? '')}
        selected={open()}
        onPress={() => {
          const next = !open();
          own.set(next);
          bound.write(next);
          ctx.emit('change');
        }}
        style={{
          width: '100%',
          paddingHorizontal: 16,
          paddingVertical: 12,
          flexDirection: 'row',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 8,
        }}
        focusStyle={resolveFocusRingStyle(theme())}
      >
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.text,
            flex: 1,
            minWidth: 0,
            ...SINGLE_LINE_ELLIPSIS,
          }}
        >
          {String(p().title ?? '')}
        </Text>
        <DisclosureChevron open={open()} size={14} surface="group" />
      </Button>
      <If when={open()}>
        <SpecReveal index={0} style={{ paddingHorizontal: 16, paddingBottom: 12, gap: 8 }}>
          <SpecSurfaceScope inset={4} radius={container().radius}>
            {ctx.children()}
          </SpecSurfaceScope>
        </SpecReveal>
      </If>
    </View>
  );
}

function renderOverlaySheet(ctx: SpecElementRenderContext, size: 'form' | 'editor'): JSX.Element {
  const runtime = useSpecRuntime();
  const p = ctx.props;
  const openPath = () => (typeof p().openPath === 'string' ? (p().openPath as string) : '');
  const isOpen = () => {
    const path = openPath();
    return path ? Boolean(runtime.get(path)) : false;
  };
  const close = () => {
    const path = openPath();
    if (path) runtime.set(path, false);
  };

  return (
    <ModalDialog open={isOpen()} size={size === 'editor' ? 'lg' : 'md'} onCancel={close}>
      <ModalHeader
        title={String(p().title ?? '')}
        description={typeof p().description === 'string' ? (p().description as string) : undefined}
      />
      <Scroll style={{ maxHeight: 420 }}>
        <View style={{ gap: 12 }}>{ctx.children()}</View>
      </Scroll>
      <ModalFooter>
        <Button size="sm" emphasis="default" label={tr('Close')} onPress={close} />
      </ModalFooter>
    </ModalDialog>
  );
}

function renderPopover(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  return (
    <Popover
      offset={6}
      margin={8}
      popupStartingStyle={dropdownMotionConfig(theme()).popupStartingStyle}
      popupEndingStyle={dropdownMotionConfig(theme()).popupEndingStyle}
      popupStyle={{
        ...floatingSurfaceStyle(theme()),
        ...dropdownMotionConfig(theme()).popupTransitionStyle,
        padding: 12,
        maxWidth: 320,
      }}
      trigger={
        <Button
          accessibilityLabel={String(p().trigger ?? '')}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            alignSelf: 'flex-start',
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.line,
            backgroundColor: theme().surfaces.group.background,
          }}
          emphasis="default"
          fill={theme().surfaces.group.background}
          focusStyle={filledFocusStyle(theme().surfaces.group.background)}
        >
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
            {String(p().trigger ?? '')}
          </Text>
        </Button>
      }
    >
      <View style={{ gap: 8 }}>
        <If when={typeof p().content === 'string' && p().content}>
          <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}>
            {String(p().content)}
          </Text>
        </If>
        {ctx.children()}
      </View>
    </Popover>
  );
}

function renderTooltip(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const tipText = () => String(p().content ?? '');
  const label = () => (typeof p().text === 'string' ? (p().text as string) : '');
  return (
    <View
      focusable
      tooltip={tipText() ? <Tooltip content={tipText()} /> : undefined}
      style={{ alignSelf: 'flex-start', flexDirection: 'row', alignItems: 'center', gap: 4 }}
    >
      <If when={label()}>
        <Text
          style={{
            ...resolveSecondaryTextStyle(theme()),
            color: theme().colors.text,
            textDecorationLine: 'underline',
          }}
        >
          {label()}
        </Text>
      </If>
      {ctx.children()}
    </View>
  );
}

function renderCarousel(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const idx = signal(0);
  const items = () => {
    const raw = Array.isArray(p().items) ? (p().items as unknown[]) : [];
    return raw
      .filter((r): r is Record<string, unknown> => Boolean(r) && typeof r === 'object')
      .map((r) => ({
        title: typeof r.title === 'string' ? r.title : '',
        description: typeof r.description === 'string' ? r.description : '',
      }));
  };
  const childKeys = () => ctx.element().children ?? [];
  const count = () => (items().length > 0 ? items().length : childKeys().length);
  const current = () => Math.max(0, Math.min(Math.max(0, count() - 1), idx()));

  return (
    <View
      style={{
        width: '100%',
        padding: 12,
        gap: 10,
        ...specSheet(10),
      }}
    >
      <If when={items().length > 0} else={ctx.children()}>
        <View style={{ gap: 4 }}>
          <If when={items()[current()]?.title}>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                fontWeight: FONT_WEIGHTS.medium,
                color: theme().colors.text,
              }}
            >
              {items()[current()]?.title}
            </Text>
          </If>
          <If when={items()[current()]?.description}>
            <Text
              style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.secondary }}
            >
              {items()[current()]?.description}
            </Text>
          </If>
        </View>
      </If>
      <If when={count() > 1}>
        <View
          style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}
        >
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Previous')}
            disabled={current() <= 0}
            onPress={() => idx.set(Math.max(0, current() - 1))}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 28,
              paddingVertical: 4,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
            }}
            focusStyle={resolveControlFocusStyle(theme())}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
              {tr('Previous')}
            </Text>
          </Button>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {tr('Page {page} of {total}', { page: current() + 1, total: count() })}
          </Text>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Next')}
            disabled={current() >= count() - 1}
            onPress={() => idx.set(Math.min(count() - 1, current() + 1))}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              minHeight: 28,
              paddingVertical: 4,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
            }}
            focusStyle={resolveControlFocusStyle(theme())}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
              {tr('Next')}
            </Text>
          </Button>
        </View>
      </If>
    </View>
  );
}

function renderImage(ctx: SpecElementRenderContext): JSX.Element {
  const runtime = useSpecRuntime();
  const p = ctx.props;
  const src = () => (typeof p().src === 'string' ? (p().src as string) : '');
  const alt = () => String(p().alt ?? '');
  const w = () => (typeof p().width === 'number' ? (p().width as number) : undefined);
  const h = () => (typeof p().height === 'number' ? (p().height as number) : undefined);

  return (
    <If
      when={!theme().terminal && Boolean(src()) && Boolean(runtime.sessionId)}
      else={
        <View
          style={{
            padding: 12,
            ...specSheet(8),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Icon name="image" color={theme().colors.secondary} />
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
            {alt() || src()}
          </Text>
        </View>
      }
    >
      <Each of={src() && runtime.sessionId ? [src()] : []} key={(s) => s}>
        {(currentSrc) => (
          <View style={{ width: w() ?? '100%', maxWidth: '100%' }}>
            <MarkdownImageView
              image={() => ({
                src: currentSrc(),
                alt: alt(),
                width: w(),
                height: h(),
              })}
              sessionId={runtime.sessionId!}
              linked={false}
              flow="block"
              lineHeight={20}
            />
          </View>
        )}
      </Each>
    </If>
  );
}

function renderAvatar(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const initials = () => {
    const parts = String(p().name ?? '')
      .trim()
      .split(/\s+/)
      .filter(Boolean);
    return parts
      .slice(0, 2)
      .map((part) => part[0]!.toUpperCase())
      .join('');
  };
  const dim = () => (p().size === 'sm' ? 24 : p().size === 'lg' ? 40 : 32);

  return (
    <View
      accessibilityLabel={String(p().name ?? '')}
      style={{
        width: dim(),
        height: dim(),
        borderRadius: theme().terminal ? 0 : dim() / 2,
        backgroundColor: theme().colors.raised,
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.line,
        alignItems: 'center',
        justifyContent: 'center',
        flexShrink: 0,
      }}
    >
      <Text
        style={{
          ...captionStyleOf(theme()),
          fontWeight: FONT_WEIGHTS.medium,
          color: theme().colors.accentText,
        }}
      >
        {initials() || '?'}
      </Text>
    </View>
  );
}

function renderSkeleton(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const count = () => Math.max(1, Math.min(8, Number(p().lines ?? 2) || 2));
  const h = () => (typeof p().height === 'number' ? (p().height as number) : 12);
  const animated = () => !theme().terminal && !theme().reducedMotion;
  const barWidth = signal(0);
  const sweep = createAnimatedValue(0);

  effect(() => {
    const span = barWidth();
    if (!animated() || span <= 0) {
      sweep.stop();
      return;
    }
    sweep.set(-span);
    void sweep.keyframes([-span, span * 2], {
      duration: 1500,
      easing: 'linear',
      iterations: 'infinite',
    });
    cleanup(() => sweep.stop());
  });

  const lineWidth = (index: number, total: number) => {
    if (total <= 1) return '100%' as const;
    if (index === total - 1) return '64%' as const;
    return index % 2 === 1 ? ('92%' as const) : ('100%' as const);
  };
  const sharp = () => theme().terminal || resolveThemeCornerRadius(theme(), { kind: 'sheet' }) <= 0;

  return (
    <View
      style={{ width: '100%', gap: 8 }}
      onLayout={({ bounds }) => {
        const w = Math.round(bounds.size.width);
        if (w > 0 && Math.abs(w - barWidth()) >= 8) barWidth.set(w);
      }}
    >
      <Each of={Array.from({ length: count() }, (_, i) => i)} key={(i) => String(i)}>
        {(i) => (
          <View
            style={{
              width: lineWidth(i(), count()),
              height: h(),
              ...continuousCorner(theme(), sharp() ? 0 : capsuleRadius(h())),
              backgroundColor: withAlpha(theme().colors.text, theme().dark ? 0.09 : 0.065),
              overflow: 'hidden',
              position: 'relative',
            }}
          >
            <If when={animated() && barWidth() > 0}>
              <View
                accessibilityElementsHidden
                style={[
                  {
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    left: 0,
                    width: Math.max(80, Math.round(barWidth() * 0.45)),
                    backgroundImage: theme().dark
                      ? 'linear-gradient(90deg, rgba(255,255,255,0) 0%, rgba(255,255,255,0.09) 50%, rgba(255,255,255,0) 100%)'
                      : 'linear-gradient(90deg, rgba(255,255,255,0) 0%, rgba(255,255,255,0.65) 50%, rgba(255,255,255,0) 100%)',
                    transform: [{ translateX: sweep }],
                  },
                  { pointerEvents: 'none' },
                ]}
              />
            </If>
          </View>
        )}
      </Each>
    </View>
  );
}

function renderSpinner(ctx: SpecElementRenderContext): JSX.Element {
  const label = () =>
    typeof ctx.props().label === 'string' && ctx.props().label
      ? (ctx.props().label as string)
      : tr('Loading…');
  const animated = () => !theme().terminal && !theme().reducedMotion;
  const angle = createAnimatedValue(0);

  effect(() => {
    if (!animated()) {
      angle.stop();
      angle.set(0);
      return;
    }
    angle.set(0);
    void angle.keyframes([0, Math.PI * 2], {
      duration: theme().motion.spin,
      easing: 'linear',
      iterations: 'infinite',
    });
    cleanup(() => angle.stop());
  });

  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
      <If when={!theme().terminal} else={<Icon name="loader" color={theme().colors.accentText} />}>
        <Canvas
          accessibilityElementsHidden
          style={{ width: 16, height: 16, flexShrink: 0 }}
          draw={(cx) => {
            const t = theme();
            const tone = resolveSpecTone('accent', t);
            cx.translate(8, 8);
            cx.rotate(angle);
            cx.lineWidth = 2;
            cx.lineCap = 'round';
            cx.strokeStyle = withAlpha(tone.solid, t.dark ? 0.22 : 0.18);
            cx.beginPath();
            cx.arc(0, 0, 5.5, 0, Math.PI * 2);
            cx.stroke();
            cx.strokeStyle = tone.solid;
            cx.beginPath();
            cx.arc(0, 0, 5.5, -Math.PI / 2, Math.PI * 0.4);
            cx.stroke();
          }}
        />
      </If>
      <Text
        style={{
          ...captionStyleOf(theme()),
          color: theme().colors.muted,
          ...TABULAR_NUMS,
          ...SINGLE_LINE_ELLIPSIS,
        }}
      >
        {label()}
      </Text>
    </View>
  );
}

function renderEmptyState(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  return (
    <View
      style={{
        width: '100%',
        padding: theme().terminal ? 12 : 20,
        gap: 8,
        alignItems: 'center',
        justifyContent: 'center',
        ...specSheet(10),
      }}
    >
      <Text
        style={{
          ...resolveSecondaryTextStyle(theme()),
          fontWeight: FONT_WEIGHTS.medium,
          color: theme().colors.text,
        }}
      >
        {String(p().title ?? '')}
      </Text>
      <If when={typeof p().description === 'string' && p().description}>
        <Text
          style={{ ...captionStyleOf(theme()), color: theme().colors.muted, textAlign: 'center' }}
        >
          {String(p().description)}
        </Text>
      </If>
      {ctx.children()}
    </View>
  );
}

function renderTextField(ctx: SpecElementRenderContext, multiline: boolean): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(
    ctx.bindings,
    'value',
    () => p().checks,
    () => p().validateOn,
  );
  const own = signal('');
  const val = () => (p().value !== undefined && p().value !== null ? String(p().value) : own());
  const label = () => (typeof p().label === 'string' ? (p().label as string) : '');
  const disabled = () => Boolean(p().disabled);
  const masked = () => p().type === 'password' || Boolean(p().masked);
  const rows = () => Math.max(2, Math.min(12, Number(p().rows ?? 3) || 3));
  const lineHeight = () => (theme().terminal ? 16 : 20);

  return (
    <View style={{ width: '100%', gap: 4 }}>
      <If when={label()}>
        <Text
          style={{
            ...captionStyleOf(theme()),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.secondary,
          }}
        >
          {label()}
        </Text>
      </If>
      <View
        style={
          multiline
            ? { height: rows() * lineHeight() + (theme().terminal ? 2 : 16), minHeight: 0 }
            : undefined
        }
      >
        <Input
          accessibilityLabel={label() || String(p().placeholder ?? tr('Input'))}
          value={val()}
          placeholder={
            typeof p().placeholder === 'string' ? (p().placeholder as string) : undefined
          }
          masked={masked()}
          multiline={multiline}
          submitBehavior={multiline ? 'newline' : undefined}
          readonly={disabled()}
          autoCapitalize="none"
          autoCorrect={false}
          onChange={({ value }) => {
            own.set(value);
            bound.write(value);
            ctx.emit('change');
          }}
          onBlur={() => {
            bound.blur();
            ctx.emit('blur');
          }}
          onSubmit={() => ctx.emit('submit')}
          style={{
            ...inputStyleOf(theme()),
            color: disabled() ? theme().colors.muted : theme().colors.text,
            placeholderColor: theme().colors.muted,
            backgroundColor: theme().colors.background,
            borderWidth: theme().geometry.lineWidth,
            borderColor: bound.errors().length > 0 ? theme().colors.danger : theme().colors.line,
            borderRadius: resolveInputBorderRadius(theme()),
            paddingHorizontal: theme().terminal ? 0 : 10,
            paddingVertical: theme().terminal ? 0 : multiline ? 8 : 4,
            ...(multiline ? { flex: 1 } : { height: theme().terminal ? 16 : 32 }),
          }}
          focusStyle={{ borderColor: theme().colors.accent }}
        />
      </View>
      <FieldMessages
        helper={() => (typeof p().helperText === 'string' ? (p().helperText as string) : '')}
        errors={bound.errors}
      />
    </View>
  );
}

function renderNumberInput(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => p().checks);
  const own = signal(0);
  const draft = signal<string | null>(null);
  const step = () => {
    const s = Number(p().step ?? 1);
    return Number.isFinite(s) && s > 0 ? s : 1;
  };
  const clampNum = (raw: number): number => {
    const lo = typeof p().min === 'number' ? (p().min as number) : Number.NEGATIVE_INFINITY;
    const hi = typeof p().max === 'number' ? (p().max as number) : Number.POSITIVE_INFINITY;
    return Math.min(hi, Math.max(lo, raw));
  };
  const current = () => {
    const v = p().value !== undefined && p().value !== null ? Number(p().value) : own();
    return Number.isFinite(v) ? v : 0;
  };
  const commit = (next: number) => {
    const clamped = clampNum(next);
    own.set(clamped);
    bound.write(clamped);
    ctx.emit('change');
  };
  const flushDraft = () => {
    const raw = draft();
    draft.set(null);
    if (raw === null) return;
    const trimmed = raw.trim();
    const parsed = Number(trimmed);
    if (trimmed !== '' && Number.isFinite(parsed)) {
      commit(parsed);
    }
  };
  const stepBy = (delta: number) => {
    const raw = draft();
    draft.set(null);
    let base = current();
    if (raw !== null) {
      const trimmed = raw.trim();
      const parsed = Number(trimmed);
      if (trimmed !== '' && Number.isFinite(parsed)) {
        base = clampNum(parsed);
      }
    }
    commit(base + delta);
  };
  const label = () => (typeof p().label === 'string' ? (p().label as string) : '');
  const disabled = () => Boolean(p().disabled);
  const decreaseLabel = () =>
    label() ? tr('Decrease {label}', { label: label() }) : tr('Decrease value');
  const increaseLabel = () =>
    label() ? tr('Increase {label}', { label: label() }) : tr('Increase value');

  return (
    <View style={{ gap: 4 }}>
      <If when={label()}>
        <Text
          style={{
            ...captionStyleOf(theme()),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.secondary,
          }}
        >
          {label()}
        </Text>
      </If>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
        <Button
          accessibilityLabel={decreaseLabel()}
          disabled={disabled()}
          onPress={() => stepBy(-step())}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            width: 32,
            paddingHorizontal: 0,
            alignItems: 'center',
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.line,
            backgroundColor: theme().surfaces.group.background,
          }}
          emphasis="default"
          fill={theme().surfaces.group.background}
          focusStyle={filledFocusStyle(theme().surfaces.group.background)}
          disabledStyle={resolveDisabledStyle(theme())}
        >
          <Icon name="minus" color={theme().colors.text} />
        </Button>
        <Input
          accessibilityLabel={label() || tr('Number')}
          value={draft() ?? String(current())}
          readonly={disabled()}
          onChange={({ value }) => {
            draft.set(value);
            const trimmed = value.trim();
            const parsed = Number(trimmed);
            if (trimmed !== '' && Number.isFinite(parsed) && clampNum(parsed) === parsed) {
              own.set(parsed);
              bound.write(parsed);
              ctx.emit('change');
            }
          }}
          onBlur={() => {
            flushDraft();
            bound.blur();
            ctx.emit('blur');
          }}
          onSubmit={() => {
            flushDraft();
            ctx.emit('submit');
          }}
          style={{
            ...inputStyleOf(theme()),
            width: 88,
            height: theme().terminal ? 16 : 32,
            textAlign: 'center',
            color: disabled() ? theme().colors.muted : theme().colors.text,
            backgroundColor: theme().colors.background,
            borderWidth: theme().geometry.lineWidth,
            borderColor: bound.errors().length > 0 ? theme().colors.danger : theme().colors.line,
            borderRadius: resolveInputBorderRadius(theme()),
            paddingHorizontal: theme().terminal ? 0 : 8,
          }}
          focusStyle={{ borderColor: theme().colors.accent }}
        />
        <Button
          accessibilityLabel={increaseLabel()}
          disabled={disabled()}
          onPress={() => stepBy(step())}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            width: 32,
            paddingHorizontal: 0,
            alignItems: 'center',
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.line,
            backgroundColor: theme().surfaces.group.background,
          }}
          emphasis="default"
          fill={theme().surfaces.group.background}
          focusStyle={filledFocusStyle(theme().surfaces.group.background)}
          disabledStyle={resolveDisabledStyle(theme())}
        >
          <Icon name="plus" color={theme().colors.text} />
        </Button>
      </View>
      <FieldMessages errors={bound.errors} />
    </View>
  );
}

function renderSelect(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => p().checks);
  const options = () => normalizeOptions(p().options);
  const own = signal<string | null>(null);
  const currentVal = () =>
    p().value !== undefined && p().value !== null && p().value !== '' ? String(p().value) : own();
  const currentOption = () => options().find((o) => o.value === currentVal());
  const label = () => (typeof p().label === 'string' ? (p().label as string) : '');
  const placeholder = () =>
    typeof p().placeholder === 'string' && p().placeholder
      ? (p().placeholder as string)
      : tr('Select…');

  return (
    <View style={{ width: '100%', gap: 4 }}>
      <If when={label()}>
        <Text
          style={{
            ...captionStyleOf(theme()),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.secondary,
          }}
        >
          {label()}
        </Text>
      </If>
      <Select
        items={options().map((o) => ({
          value: o.value,
          title: o.label,
          disabled: o.disabled,
        }))}
        value={currentVal()}
        disabled={Boolean(p().disabled)}
        accessibilityLabel={label() || placeholder()}
        offset={4}
        margin={8}
        align="start"
        popupStartingStyle={dropdownMotionConfig(theme(), 'bottom', 'start').popupStartingStyle}
        popupEndingStyle={dropdownMotionConfig(theme(), 'bottom', 'start').popupEndingStyle}
        onChange={({ value }) => {
          if (value !== null) {
            own.set(value);
            bound.write(value);
            ctx.emit('change');
          }
        }}
        popupStyle={{
          ...floatingSurfaceStyle(theme()),
          ...dropdownMotionConfig(theme(), 'bottom', 'start').popupTransitionStyle,
          minWidth: 200,
          maxHeight: Math.min(320, Math.max(0, windowSize().height - 16)),
        }}
        trigger={
          <View
            style={{
              minHeight: theme().terminal ? 16 : 32,
              paddingHorizontal: theme().terminal ? 0 : 10,
              borderRadius: resolveInputBorderRadius(theme()),
              backgroundColor: theme().colors.background,
              borderWidth: theme().geometry.lineWidth,
              borderColor: bound.errors().length > 0 ? theme().colors.danger : theme().colors.line,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
            }}
            hoverStyle={filledHoverStyle(theme().colors.background)}
            focusStyle={filledFocusStyle(theme().colors.background)}
            disabledStyle={resolveDisabledStyle(theme())}
          >
            <Text
              style={[
                {
                  ...resolveSecondaryTextStyle(theme()),
                  color: currentOption() ? theme().colors.text : theme().colors.muted,
                  flex: 1,
                  minWidth: 0,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {currentOption()?.label ?? placeholder()}
            </Text>
            <Icon name="down" color={theme().colors.muted} size={14} />
          </View>
        }
        itemClass={`rounded-lg focus:bg-[${theme().surfaces.panel.states.hover}]`}
        renderItem={(item) => {
          const opt = options().find((o) => o.value === item.value);
          return (
            <View style={resolveMenuRowStyle(theme())}>
              <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                <Text
                  style={{
                    ...captionStyleOf(theme()),
                    color: item.disabled ? theme().colors.muted : theme().colors.text,
                  }}
                >
                  {item.title}
                </Text>
                <If when={opt?.description}>
                  <Text
                    style={{ ...resolveMenuDetailTextStyle(theme()), color: theme().colors.muted }}
                  >
                    {opt?.description}
                  </Text>
                </If>
              </View>
              <View style={{ width: 16 }}>
                <If when={item.value === currentVal()}>
                  <Icon name="check" color={theme().colors.accentText} />
                </If>
              </View>
            </View>
          );
        }}
      />
      <FieldMessages
        helper={() => (typeof p().helperText === 'string' ? (p().helperText as string) : '')}
        errors={bound.errors}
      />
    </View>
  );
}

function renderMultiSelect(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => p().checks);
  const options = () => normalizeOptions(p().options);
  const own = signal<string[]>([]);
  const selected = (): string[] =>
    Array.isArray(p().value) ? (p().value as unknown[]).map(String) : own();
  const label = () => (typeof p().label === 'string' ? (p().label as string) : '');
  const disabled = () => Boolean(p().disabled);

  const toggle = (val: string) => {
    const curr = selected();
    const next = curr.includes(val) ? curr.filter((v) => v !== val) : [...curr, val];
    own.set(next);
    bound.write(next);
    ctx.emit('change');
  };

  return (
    <View style={{ width: '100%', gap: 6 }}>
      <If when={label()}>
        <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
          <Text
            style={{
              ...captionStyleOf(theme()),
              fontWeight: FONT_WEIGHTS.medium,
              color: theme().colors.secondary,
            }}
          >
            {label()}
          </Text>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {tr('{count} selected', { count: selected().length })}
          </Text>
        </View>
      </If>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
        <Each of={options()} key={(o) => o.value}>
          {(opt) => {
            const checked = () => selected().includes(opt().value);
            return (
              <Button
                accessibilityLabel={opt().label}
                selected={checked()}
                disabled={disabled() || opt().disabled}
                onPress={() => toggle(opt().value)}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingHorizontal: 10,
                  paddingVertical: 6,
                  borderRadius: theme().terminal ? 0 : resolveThemeNominalRadius(theme(), PILL),
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: checked() ? theme().colors.accent : theme().colors.line,
                  backgroundColor: checked()
                    ? layeredColor(
                        theme().colors.background,
                        theme().colors.text,
                        'selected',
                        theme().dark,
                        theme().highContrast,
                      )
                    : theme().colors.background,
                }}
                emphasis="default"
                fill={theme().colors.background}
                focusStyle={filledFocusStyle(theme().colors.background)}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <ChoiceIndicator
                  kind="checkbox"
                  checked={checked()}
                  disabled={disabled() || opt().disabled}
                />
                <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
                  {opt().label}
                </Text>
              </Button>
            );
          }}
        </Each>
      </View>
      <FieldMessages errors={bound.errors} />
    </View>
  );
}

function renderCheckbox(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'checked', () => p().checks);
  const own = signal(false);
  const checked = () => (typeof p().checked === 'boolean' ? (p().checked as boolean) : own());
  const disabled = () => Boolean(p().disabled);

  return (
    <View style={{ gap: 4 }}>
      <Button
        emphasis="quiet"
        accessibilityLabel={String(p().label ?? '')}
        selected={checked()}
        disabled={disabled()}
        onPress={() => {
          const next = !checked();
          own.set(next);
          bound.write(next);
          ctx.emit('change');
        }}
        style={{
          flexDirection: 'row',
          alignItems: 'flex-start',
          justifyContent: 'flex-start',
          gap: 8,
          paddingVertical: 4,
        }}
        focusStyle={resolveFocusRingStyle(theme())}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <View style={{ paddingTop: 2 }}>
          <ChoiceIndicator kind="checkbox" checked={checked()} disabled={disabled()} />
        </View>
        <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
          <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}>
            {String(p().label ?? '')}
          </Text>
          <If when={typeof p().description === 'string' && p().description}>
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
              {String(p().description)}
            </Text>
          </If>
        </View>
      </Button>
      <FieldMessages errors={bound.errors} />
    </View>
  );
}

function renderRadio(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => p().checks);
  const options = () => normalizeOptions(p().options);
  const own = signal<string>('');
  const current = () => (p().value !== undefined && p().value !== null ? String(p().value) : own());
  const disabled = () => Boolean(p().disabled);

  return (
    <View style={{ gap: 6 }}>
      <If when={typeof p().label === 'string' && p().label}>
        <Text
          style={{
            ...captionStyleOf(theme()),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.secondary,
          }}
        >
          {String(p().label)}
        </Text>
      </If>
      <View
        style={{
          flexDirection: p().direction === 'horizontal' ? 'row' : 'column',
          flexWrap: 'wrap',
          gap: p().direction === 'horizontal' ? 12 : 6,
        }}
      >
        <Each of={options()} key={(o) => o.value}>
          {(opt) => {
            const checked = () => current() === opt().value;
            return (
              <Button
                emphasis="quiet"
                accessibilityLabel={opt().label}
                selected={checked()}
                disabled={disabled() || opt().disabled}
                onPress={() => {
                  own.set(opt().value);
                  bound.write(opt().value);
                  ctx.emit('change');
                }}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'flex-start',
                  gap: 8,
                  paddingVertical: 4,
                }}
                focusStyle={resolveFocusRingStyle(theme())}
                disabledStyle={resolveDisabledStyle(theme())}
              >
                <ChoiceIndicator
                  kind="radio"
                  checked={checked()}
                  disabled={disabled() || opt().disabled}
                />
                <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}>
                  {opt().label}
                </Text>
              </Button>
            );
          }}
        </Each>
      </View>
      <FieldMessages errors={bound.errors} />
    </View>
  );
}

function renderSwitch(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'checked', () => undefined);
  const own = signal(false);
  const checked = () => (typeof p().checked === 'boolean' ? (p().checked as boolean) : own());
  const disabled = () => Boolean(p().disabled);

  return (
    <View
      style={{
        width: '100%',
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'space-between',
        gap: 12,
        paddingVertical: 6,
      }}
    >
      <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
        <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text }}>
          {String(p().label ?? '')}
        </Text>
        <If when={typeof p().description === 'string' && p().description}>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {String(p().description)}
          </Text>
        </If>
      </View>
      <SettingsSwitchControl
        accessibilityLabel={String(p().label ?? '')}
        checked={checked()}
        disabled={disabled()}
        onChange={() => {
          const next = !checked();
          own.set(next);
          bound.write(next);
          ctx.emit('change');
        }}
      />
    </View>
  );
}

function renderSlider(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => undefined);
  const min = () =>
    typeof p().min === 'number' && Number.isFinite(p().min) ? (p().min as number) : 0;
  const max = () =>
    typeof p().max === 'number' && Number.isFinite(p().max) ? (p().max as number) : 100;
  const step = () =>
    typeof p().step === 'number' && Number.isFinite(p().step) ? (p().step as number) : 1;
  const own = signal(min());
  const val = () =>
    typeof p().value === 'number' && Number.isFinite(p().value) ? (p().value as number) : own();
  const unit = () => (typeof p().unit === 'string' ? (p().unit as string) : '');
  const label = () => (typeof p().label === 'string' ? (p().label as string) : '');

  return (
    <View style={{ width: '100%', gap: 6 }}>
      <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
        <Text
          style={{
            ...captionStyleOf(theme()),
            fontWeight: FONT_WEIGHTS.medium,
            color: theme().colors.secondary,
          }}
        >
          {label()}
        </Text>
        <Text
          style={{
            ...captionStyleOf(theme()),
            color: theme().colors.text,
            fontWeight: FONT_WEIGHTS.medium,
          }}
        >
          {`${val()}${unit()}`}
        </Text>
      </View>
      <Slider
        accessibilityLabel={label() || tr('Slider')}
        value={val()}
        min={min()}
        max={max()}
        step={step()}
        disabled={Boolean(p().disabled)}
        onChange={({ value }) => {
          const next = Array.isArray(value) ? value[0] : value;
          own.set(next);
          bound.write(next);
          ctx.emit('change');
        }}
        trackStyle={{ height: 22, justifyContent: 'center' }}
        indicatorStyle={{ height: 6, borderRadius: 3, backgroundColor: theme().colors.raised }}
        rangeStyle={{ borderRadius: 3, backgroundColor: theme().colors.accent }}
        thumbStyle={{
          width: 16,
          height: 16,
          borderRadius: 8,
          backgroundColor: theme().colors.accent,
          borderWidth: 2,
          borderColor: theme().colors.background,
        }}
      />
    </View>
  );
}

function renderButton(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const variant = () => String(p().variant ?? 'primary');
  const isPrimary = () => !['danger', 'secondary', 'outline', 'ghost'].includes(variant());
  const look = () => {
    switch (variant()) {
      case 'danger':
        return {
          bg: theme().colors.danger,
          fg: theme().colors.background,
          border: theme().colors.danger,
        };
      case 'secondary':
        return { bg: theme().colors.raised, fg: theme().colors.text, border: theme().colors.line };
      case 'outline':
        return { bg: 'transparent', fg: theme().colors.text, border: theme().colors.line };
      case 'ghost':
        return { bg: 'transparent', fg: theme().colors.secondary, border: 'transparent' };
      default:
        return { bg: theme().colors.action, fg: theme().colors.onAction, border: 'transparent' };
    }
  };
  const small = () => p().size === 'sm';

  return (
    <If
      when={variant() === 'danger'}
      else={
        <Button
          emphasis="quiet"
          accessibilityLabel={String(p().label ?? '')}
          disabled={Boolean(p().disabled)}
          onPress={() => ctx.emit('press')}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: small() ? 28 : 32,
            paddingHorizontal: small() ? 10 : 14,
            paddingVertical: small() ? 4 : 6,
            alignSelf: 'flex-start',
            backgroundColor: look().bg,
            borderWidth: look().border === 'transparent' ? 0 : theme().geometry.lineWidth,
            borderColor: look().border === 'transparent' ? undefined : look().border,
          }}
          hoverStyle={
            isPrimary()
              ? { backgroundColor: theme().colors.actionHover }
              : variant() === 'danger'
                ? { opacity: 0.9 }
                : variant() === 'secondary'
                  ? filledHoverStyle(look().bg)
                  : { backgroundColor: theme().surfaces.panel.states.hover }
          }
          activeStyle={
            isPrimary()
              ? { backgroundColor: actionPressBg(theme()) }
              : variant() === 'danger'
                ? { opacity: 0.8 }
                : variant() === 'secondary'
                  ? {
                      backgroundColor: layeredColor(
                        look().bg,
                        theme().colors.text,
                        'press',
                        theme().dark,
                        theme().highContrast,
                      ),
                    }
                  : { backgroundColor: theme().surfaces.panel.states.press }
          }
          focusStyle={
            isPrimary()
              ? resolveActionFocusStyle(theme())
              : variant() === 'secondary'
                ? filledFocusStyle(look().bg)
                : resolveControlFocusStyle(theme())
          }
          disabledStyle={resolveDisabledStyle(theme())}
        >
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: look().fg,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {String(p().label ?? '')}
          </Text>
        </Button>
      }
    >
      <Button
        emphasis="primary"
        tone="danger"
        size={small() ? 'sm' : 'md'}
        label={String(p().label ?? '')}
        accessibilityLabel={String(p().label ?? '')}
        disabled={Boolean(p().disabled)}
        onPress={() => ctx.emit('press')}
        style={{ alignSelf: 'flex-start' }}
      />
    </If>
  );
}

function renderButtonGroup(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'selected', () => undefined);
  const buttons = () => {
    const raw = Array.isArray(p().buttons) ? (p().buttons as unknown[]) : [];
    return raw
      .filter((b): b is Record<string, unknown> => Boolean(b) && typeof b === 'object')
      .map((b) => ({
        label: String(b.label ?? ''),
        value: String(b.value ?? ''),
        disabled: Boolean(b.disabled),
      }));
  };
  const own = signal('');
  const selected = () =>
    typeof p().selected === 'string' && p().selected ? (p().selected as string) : own();

  return (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4, alignItems: 'center' }}>
      <Each of={buttons()} key={(b) => b.value}>
        {(btn) => {
          const isCurrent = () => selected() === btn().value;
          return (
            <Button
              emphasis="quiet"
              accessibilityLabel={btn().label}
              selected={isCurrent()}
              disabled={btn().disabled}
              onPress={() => {
                own.set(btn().value);
                bound.write(btn().value);
                ctx.emit('change');
              }}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                paddingHorizontal: 10,
                paddingVertical: 4,
                backgroundColor: isCurrent()
                  ? theme().colors.accent
                  : theme().surfaces.group.background,
                borderWidth: theme().geometry.lineWidth,
                borderColor: isCurrent() ? theme().colors.accent : theme().colors.line,
              }}
              hoverStyle={
                isCurrent() ? { opacity: 0.9 } : filledHoverStyle(theme().surfaces.group.background)
              }
              activeStyle={
                isCurrent()
                  ? { opacity: 0.8 }
                  : {
                      backgroundColor: layeredColor(
                        theme().surfaces.group.background,
                        theme().colors.text,
                        'press',
                        theme().dark,
                        theme().highContrast,
                      ),
                    }
              }
              focusStyle={filledFocusStyle(
                isCurrent() ? theme().colors.accent : theme().surfaces.group.background,
              )}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: isCurrent() ? theme().colors.onAccent : theme().colors.text,
                  fontWeight: isCurrent() ? FONT_WEIGHTS.medium : undefined,
                }}
              >
                {btn().label}
              </Text>
            </Button>
          );
        }}
      </Each>
      {ctx.children()}
    </View>
  );
}

function renderToggle(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'pressed', () => undefined);
  const own = signal(false);
  const pressed = () => (typeof p().pressed === 'boolean' ? (p().pressed as boolean) : own());

  return (
    <Button
      emphasis="quiet"
      accessibilityLabel={String(p().label ?? '')}
      selected={pressed()}
      disabled={Boolean(p().disabled)}
      onPress={() => {
        const next = !pressed();
        own.set(next);
        bound.write(next);
        ctx.emit('change');
      }}
      style={{
        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
        minHeight: 28,
        paddingHorizontal: 10,
        paddingVertical: 4,
        alignSelf: 'flex-start',
        backgroundColor: pressed() ? theme().surfaces.panel.states.selected : 'transparent',
        borderWidth: theme().geometry.lineWidth,
        borderColor: pressed() ? theme().colors.accent : theme().colors.line,
      }}
      focusStyle={resolveControlFocusStyle(theme())}
      disabledStyle={resolveDisabledStyle(theme())}
    >
      <Text
        style={{
          ...captionStyleOf(theme()),
          color: pressed() ? theme().colors.accentText : theme().colors.secondary,
          fontWeight: pressed() ? FONT_WEIGHTS.medium : undefined,
        }}
      >
        {String(p().label ?? '')}
      </Text>
    </Button>
  );
}

function renderToggleGroup(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => undefined);
  const multiple = () => p().type === 'multiple';
  const items = () => normalizeOptions(p().items);
  const ownSingle = signal('');
  const ownMulti = signal<string[]>([]);

  const isSelected = (val: string): boolean => {
    if (multiple()) {
      const arr = Array.isArray(p().value) ? (p().value as unknown[]).map(String) : ownMulti();
      return arr.includes(val);
    }
    const curr = typeof p().value === 'string' ? (p().value as string) : ownSingle();
    return curr === val;
  };

  const toggle = (val: string) => {
    if (multiple()) {
      const curr = Array.isArray(p().value) ? (p().value as unknown[]).map(String) : ownMulti();
      const next = curr.includes(val) ? curr.filter((v) => v !== val) : [...curr, val];
      ownMulti.set(next);
      bound.write(next);
    } else {
      ownSingle.set(val);
      bound.write(val);
    }
    ctx.emit('change');
  };

  return (
    <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
      <Each of={items()} key={(it) => it.value}>
        {(it) => {
          const active = () => isSelected(it().value);
          return (
            <Button
              accessibilityLabel={it().label}
              selected={active()}
              onPress={() => toggle(it().value)}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: 28,
                paddingHorizontal: 10,
                paddingVertical: 4,
                backgroundColor: active()
                  ? layeredColor(
                      theme().colors.background,
                      theme().colors.text,
                      'selected',
                      theme().dark,
                      theme().highContrast,
                    )
                  : theme().colors.background,
                borderWidth: theme().geometry.lineWidth,
                borderColor: active() ? theme().colors.accent : theme().colors.line,
              }}
              emphasis="default"
              fill={theme().colors.background}
              focusStyle={filledFocusStyle(theme().colors.background)}
            >
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: active() ? theme().colors.accentText : theme().colors.secondary,
                  fontWeight: active() ? FONT_WEIGHTS.medium : undefined,
                }}
              >
                {it().label}
              </Text>
            </Button>
          );
        }}
      </Each>
    </View>
  );
}

function renderDropdownMenu(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => undefined);
  const open = signal(false);
  const items = () => normalizeOptions(p().items);

  return (
    <Popover
      open={open()}
      onOpenChange={({ open: next }) => open.set(next)}
      offset={4}
      margin={8}
      align="start"
      popupStartingStyle={dropdownMotionConfig(theme(), 'bottom', 'start').popupStartingStyle}
      popupEndingStyle={dropdownMotionConfig(theme(), 'bottom', 'start').popupEndingStyle}
      popupStyle={{
        ...floatingSurfaceStyle(theme()),
        ...dropdownMotionConfig(theme(), 'bottom', 'start').popupTransitionStyle,
        minWidth: 180,
      }}
      trigger={
        <Button
          accessibilityLabel={String(p().label ?? '')}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            alignSelf: 'flex-start',
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.line,
            backgroundColor: theme().surfaces.group.background,
          }}
          emphasis="default"
          fill={theme().surfaces.group.background}
          focusStyle={filledFocusStyle(theme().surfaces.group.background)}
        >
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
            {String(p().label ?? '')}
          </Text>
          <Icon name="down" color={theme().colors.muted} size={14} />
        </Button>
      }
    >
      <View style={{ gap: 2 }}>
        <Each of={items()} key={(it) => it.value}>
          {(it) => (
            <Button
              emphasis="quiet"
              accessibilityLabel={it().label}
              disabled={it().disabled}
              onPress={() => {
                bound.write(it().value);
                open.set(false);
                ctx.emit('select');
              }}
              style={resolveMenuRowStyle(theme())}
              focusStyle={{ backgroundColor: theme().surfaces.floating.states.hover }}
              disabledStyle={resolveDisabledStyle(theme())}
            >
              <Text
                style={{
                  ...captionStyleOf(theme()),
                  color: it().disabled ? theme().colors.muted : theme().colors.text,
                }}
              >
                {it().label}
              </Text>
            </Button>
          )}
        </Each>
      </View>
    </Popover>
  );
}

function renderPagination(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'page', () => undefined);
  const own = signal(1);
  const total = () => Math.max(1, Math.round(Number(p().totalPages ?? 1) || 1));
  const current = () => {
    const raw = typeof p().page === 'number' ? Math.round(p().page as number) : own();
    return Math.max(1, Math.min(total(), raw || 1));
  };
  const go = (next: number) => {
    const clamped = Math.max(1, Math.min(total(), next));
    own.set(clamped);
    bound.write(clamped);
    ctx.emit('change');
  };

  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
      <Button
        accessibilityLabel={tr('Previous')}
        disabled={current() <= 1}
        onPress={() => go(current() - 1)}
        style={{
          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
          minHeight: 28,
          paddingVertical: 4,
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          backgroundColor: theme().surfaces.group.background,
        }}
        emphasis="default"
        fill={theme().surfaces.group.background}
        focusStyle={filledFocusStyle(theme().surfaces.group.background)}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
          {tr('Previous')}
        </Text>
      </Button>
      <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
        {tr('Page {page} of {total}', { page: current(), total: total() })}
      </Text>
      <Button
        accessibilityLabel={tr('Next')}
        disabled={current() >= total()}
        onPress={() => go(current() + 1)}
        style={{
          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
          minHeight: 28,
          paddingVertical: 4,
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          backgroundColor: theme().surfaces.group.background,
        }}
        emphasis="default"
        fill={theme().surfaces.group.background}
        focusStyle={filledFocusStyle(theme().surfaces.group.background)}
        disabledStyle={resolveDisabledStyle(theme())}
      >
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>{tr('Next')}</Text>
      </Button>
    </View>
  );
}

function renderConfirmInput(ctx: SpecElementRenderContext): JSX.Element {
  const p = ctx.props;
  const bound = useBoundField(ctx.bindings, 'value', () => undefined);
  const confirmLabel = () =>
    typeof p().confirmLabel === 'string' && p().confirmLabel
      ? (p().confirmLabel as string)
      : tr('Confirm');
  const cancelLabel = () =>
    typeof p().cancelLabel === 'string' && p().cancelLabel
      ? (p().cancelLabel as string)
      : tr('Cancel');

  return (
    <View
      style={{
        width: '100%',
        padding: 12,
        gap: 10,
        ...specSheet(10),
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
        justifyContent: 'space-between',
      }}
    >
      <Text style={{ ...resolveSecondaryTextStyle(theme()), color: theme().colors.text, flex: 1 }}>
        {String(p().message ?? '')}
      </Text>
      <View style={{ flexDirection: 'row', gap: 8 }}>
        <Button
          emphasis="quiet"
          accessibilityLabel={cancelLabel()}
          onPress={() => {
            bound.write(false);
            ctx.emit('cancel');
          }}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: 28,
            paddingVertical: 4,
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.line,
          }}
          focusStyle={resolveControlFocusStyle(theme())}
        >
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
            {cancelLabel()}
          </Text>
        </Button>
        <Button
          accessibilityLabel={confirmLabel()}
          onPress={() => {
            bound.write(true);
            ctx.emit('confirm');
          }}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: 28,
            paddingVertical: 4,
            backgroundColor: theme().colors.action,
          }}
          emphasis="primary"
          focusStyle={resolveActionFocusStyle(theme())}
        >
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: theme().colors.onAction,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
            {confirmLabel()}
          </Text>
        </Button>
      </View>
    </View>
  );
}

function renderLink(ctx: SpecElementRenderContext): JSX.Element {
  const runtime = useSpecRuntime();
  const p = ctx.props;
  const href = () => String(p().href ?? '');
  const label = () => String(p().label ?? href());
  let buttonRef: ViewRef | undefined;
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const open = () => {
    if (alive && href() && runtime.openLink) {
      void runtime.openLink(href(), () => {
        if (!alive || !buttonRef) return false;
        buttonRef.focus();
        return true;
      });
    }
  };

  return (
    <LinkContextMenu
      style={{ alignSelf: 'flex-start' }}
      url={href}
      sessionId={runtime.sessionId}
      onOpen={runtime.openLink ? open : undefined}
      trigger={
        <Button
          emphasis="quiet"
          ref={(node) => {
            buttonRef = node;
          }}
          role="link"
          accessibilityLabel={label()}
          onPress={() => {
            ctx.emit('press');
            open();
          }}
          style={{ alignSelf: 'flex-start', paddingVertical: 2 }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: theme().colors.accentText,
              textDecorationLine: 'underline',
            }}
          >
            {label()}
          </Text>
        </Button>
      }
    />
  );
}

export const specComponentRegistry: SpecComponentRegistry = {
  Card: renderCard,
  Text: renderText,
  Stack: renderStack,
  Grid: renderGrid,
  Box: renderBox,
  Spacer: renderSpacer,
  Newline: renderNewline,
  Separator: renderSeparator,
  Divider: renderDivider,
  Heading: renderHeading,
  Markdown: renderMarkdown,
  CodeBlock: renderCodeBlock,
  Badge: renderBadge,
  StatusLine: renderStatusLine,
  Alert: renderAlert,
  Callout: renderCallout,
  Metric: renderMetric,
  KeyValue: renderKeyValue,
  Table: renderTable,
  List: renderList,
  ListItem: renderListItem,
  Timeline: renderTimeline,
  Progress: renderProgress,
  ProgressBar: renderProgressBar,
  LineChart: (ctx) => renderLineChart(ctx, chartTheme),
  AreaChart: (ctx) => renderAreaChart(ctx, chartTheme),
  BarChart: (ctx) => renderBarChart(ctx, chartTheme),
  PieChart: (ctx) => renderPieChart(ctx, chartTheme),
  ScatterChart: (ctx) => renderScatterChart(ctx, chartTheme),
  Heatmap: (ctx) => renderHeatmap(ctx, chartTheme),
  Sparkline: (ctx) => renderSparkline(ctx, chartTheme),
  Tabs: renderTabs,
  TabContent: renderTabContent,
  Accordion: renderAccordion,
  Collapsible: renderCollapsible,
  Dialog: (ctx) => renderOverlaySheet(ctx, 'form'),
  Drawer: (ctx) => renderOverlaySheet(ctx, 'editor'),
  Popover: renderPopover,
  Tooltip: renderTooltip,
  Carousel: renderCarousel,
  Image: renderImage,
  Avatar: renderAvatar,
  Skeleton: renderSkeleton,
  Spinner: renderSpinner,
  EmptyState: renderEmptyState,
  Input: (ctx) => renderTextField(ctx, false),
  TextInput: (ctx) => renderTextField(ctx, false),
  Textarea: (ctx) => renderTextField(ctx, true),
  NumberInput: renderNumberInput,
  Select: renderSelect,
  MultiSelect: renderMultiSelect,
  Checkbox: renderCheckbox,
  Radio: renderRadio,
  Switch: renderSwitch,
  Slider: renderSlider,
  Button: renderButton,
  ButtonGroup: renderButtonGroup,
  Toggle: renderToggle,
  ToggleGroup: renderToggleGroup,
  DropdownMenu: renderDropdownMenu,
  Pagination: renderPagination,
  ConfirmInput: renderConfirmInput,
  Link: renderLink,
  FlowDiagram: renderFlowDiagram,
  SequenceTrace: renderSequenceTrace,
  BeforeAfter: renderBeforeAfter,
  WaterfallSpans: renderWaterfallSpans,
  ExecutionSteps: renderExecutionSteps,
};
