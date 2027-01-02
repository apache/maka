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
  createAnimatedValue,
  Easing,
  effect,
  platform,
  signal,
  Storage,
  untracked,
  Text,
  View,
  type JSX,
} from 'nsh';
import {
  ContextMenu,
  EmojiPicker,
  HoverCard,
  type EmojiAnnotation,
  type EmojiEntry,
  type EmojiGroup,
  type EmojiGroupId,
  type EmojiPickerRef,
  type EmojiSkinTone,
} from 'nsh/base';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  MenuItem,
  PILL,
  Popover,
  Tooltip,
  darkBackground,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  layeredColor,
  resolveControlFocusStyle,
  resolveHoverRevealClass,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSectionHeaderStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';
import type {
  AgentRoomActor,
  AgentRoomReaction,
} from '../../../../packages/plugin-sdk/src/index.js';
import { Icon } from './Icon';
import { ProfileAvatar } from './ProfileAvatar';
import { tr } from './locale';
import { RoomAvatar } from './RoomAvatar';
import { motionEnabled, ROOM_SPRING } from './roomMotion';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const REACTION_EASE_OUT = [0.16, 1, 0.3, 1] as const;

const RECENT_KEY = 'maka.room.reactions.recent';
const DEFAULT_REACT_KEY = 'maka.room.reactions.default';
const CURATED_REACTIONS = ['👍', '❤️', '🔥', '👀', '✅', '🤔'] as const;
const MAX_RECENT = 16;

const recentEmojis = signal<string[]>([]);
const defaultReactionSignal = signal<string>('👍');
let storageLoaded = false;
let recentLoading: Promise<boolean> | undefined;
let recentSaving = Promise.resolve();
let saveQueued = false;

function loadRecentReactions(): Promise<boolean> {
  recentLoading ??= Storage.getItem(RECENT_KEY)
    .then((raw) => {
      if (raw === null) return true;
      let saved: unknown;
      try {
        saved = JSON.parse(raw);
      } catch {
        return true;
      }
      if (!Array.isArray(saved)) return true;
      const merged = new Set(recentEmojis());
      for (const emoji of saved) {
        if (merged.size >= MAX_RECENT) break;
        if (typeof emoji === 'string' && emoji.length > 0) merged.add(emoji);
      }
      recentEmojis.set([...merged]);
      return true;
    })
    .catch((reason) => {
      recentLoading = undefined;
      console.error('Loading recent reactions', reason);
      return false;
    });
  return recentLoading;
}

function ensureReactionPrefsLoaded() {
  if (storageLoaded) return;
  storageLoaded = true;
  void loadRecentReactions();
  void Storage.getItem(DEFAULT_REACT_KEY)
    .then((raw) => {
      if (raw && raw.trim().length > 0) defaultReactionSignal.set(raw.trim());
    })
    .catch(() => {});
}

export function defaultDoubleClickReaction(): string {
  ensureReactionPrefsLoaded();
  return defaultReactionSignal();
}

export function setDefaultDoubleClickReaction(emoji: string) {
  const clean = emoji.trim();
  if (!clean) return;
  defaultReactionSignal.set(clean);
  void Storage.setItem(DEFAULT_REACT_KEY, clean).catch(() => {});
}

export function recordRecentReaction(emoji: string) {
  const clean = emoji.trim();
  if (!clean) return;
  const next = [clean, ...recentEmojis().filter((e) => e !== clean)].slice(0, MAX_RECENT);
  recentEmojis.set(next);
  if (saveQueued) return;
  saveQueued = true;
  const ready = loadRecentReactions();
  recentSaving = recentSaving
    .then(async () => {
      const loaded = await ready;
      saveQueued = false;
      if (loaded) await Storage.setItem(RECENT_KEY, JSON.stringify(recentEmojis()));
    })
    .catch((reason) => console.error('Saving recent reactions', reason));
}

/** Curated 6-slot quick bar: promotes the most recent non-curated emoji into slot 6 when present. */
export function quickReactionChoices(): string[] {
  ensureReactionPrefsLoaded();
  const base: string[] = [...CURATED_REACTIONS];
  const custom = recentEmojis().find((e) => !base.includes(e));
  if (custom) base[base.length - 1] = custom;
  return base;
}

const SPARK_ANGLES = [18, 76, 142, 204, 268, 326].map((deg) => (deg * Math.PI) / 180);
const SPARK_REACH = [22, 24, 21, 25, 22, 23];

function reactionBurstColor(
  emoji: string,
  colors: { readonly accent: string; readonly success: string; readonly danger: string },
): string {
  if (
    emoji.startsWith('❤') ||
    emoji.startsWith('🔥') ||
    emoji.startsWith('🫶') ||
    emoji.startsWith('🎉')
  ) {
    return colors.danger;
  }
  if (emoji.startsWith('✅') || emoji.startsWith('🌿') || emoji.startsWith('🍀')) {
    return colors.success;
  }
  return colors.accent;
}

/**
 * Ephemeral 56x56 native UI-thread Canvas burst (1 expanding ring + 6 soft sparks)
 * mounted only on reaction add/toggle-on and unmounted after 420ms.
 */
export function RoomReactionBurst(props: { emoji: string; onDone(): void }) {
  const theme = () => useResolvedTheme();
  const p = createAnimatedValue(0);
  const color = () => reactionBurstColor(props.emoji, theme().colors);
  const ringRadius = p.interpolate({ inputRange: [0, 1], outputRange: [6, 22] });
  const ringAlpha = p.interpolate({ inputRange: [0, 0.25, 1], outputRange: [0, 0.36, 0] });
  const sparkAlpha = p.interpolate({
    inputRange: [0, 0.15, 0.75, 1],
    outputRange: [0, 0.88, 0.5, 0],
  });
  const sparkSize = p.interpolate({ inputRange: [0, 1], outputRange: [2.0, 0.45] });
  const sparks = SPARK_ANGLES.map((angle, i) => ({
    x: p.interpolate({
      inputRange: [0, 1],
      outputRange: [28 + Math.cos(angle) * 8, 28 + Math.cos(angle) * SPARK_REACH[i]!],
    }),
    y: p.interpolate({
      inputRange: [0, 1],
      outputRange: [28 + Math.sin(angle) * 8, 28 + Math.sin(angle) * SPARK_REACH[i]!],
    }),
  }));

  effect(() => {
    let alive = true;
    void p.timing(1, { duration: 420, easing: Easing.bezier(...REACTION_EASE_OUT) }).then(() => {
      if (alive) props.onDone();
    });
    cleanup(() => {
      alive = false;
      p.stop();
    });
  });

  return (
    <Canvas
      accessibilityElementsHidden
      style={[
        {
          position: 'absolute',
          width: 56,
          height: 56,
          left: '50%',
          top: '50%',
          marginLeft: -28,
          marginTop: -28,
        },
        { pointerEvents: 'none' },
      ]}
      draw={(cx) => {
        cx.save();
        cx.globalAlpha = ringAlpha as unknown as number;
        cx.strokeStyle = color();
        cx.lineWidth = 1.25;
        cx.beginPath();
        cx.arc(28, 28, ringRadius as unknown as number, 0, Math.PI * 2);
        cx.stroke();
        cx.restore();

        cx.save();
        cx.globalAlpha = sparkAlpha as unknown as number;
        cx.fillStyle = color();
        for (const s of sparks) {
          cx.beginPath();
          cx.arc(
            s.x as unknown as number,
            s.y as unknown as number,
            sparkSize as unknown as number,
            0,
            Math.PI * 2,
          );
          cx.fill();
        }
        cx.restore();
      }}
    />
  );
}

/** Curated Chinese + collaboration search annotations augmenting EmojiPicker's built-in CLDR data. */
const EMOJI_ANNOTATION_SPECS = [
  {
    emoji: '👍',
    key: 'reaction.thumbs_up',
    keywords: ['赞', '讚', '顶', '好', '同意', 'ok', 'like', 'thumbs up'],
  },
  {
    emoji: '❤️',
    key: 'reaction.heart',
    keywords: ['爱', '愛', '喜欢', '喜歡', '赞同', 'heart', 'love'],
  },
  { emoji: '🔥', key: 'reaction.fire', keywords: ['火', '燃', '棒', '强', '牛', 'fire', 'hot'] },
  {
    emoji: '👀',
    key: 'reaction.eyes',
    keywords: ['看', '已看', '已阅', '在查', '关注', '圍觀', 'eyes', 'looking'],
  },
  {
    emoji: '✅',
    key: 'reaction.check',
    keywords: ['完成', '搞定', '通过', '确认', '对', 'done', 'check'],
  },
  {
    emoji: '🤔',
    key: 'reaction.thinking',
    keywords: ['思考', '疑问', '想想', '待商榷', 'thinking', 'hmm'],
  },
  {
    emoji: '🎉',
    key: 'reaction.party',
    keywords: ['庆祝', '慶祝', '撒花', '恭喜', '发布', 'party', 'tada'],
  },
  {
    emoji: '🚀',
    key: 'reaction.rocket',
    keywords: ['火箭', '上线', '起飞', '发布', 'rocket', 'ship'],
  },
  { emoji: '👏', key: 'reaction.clap', keywords: ['鼓掌', '厉害', '赞叹', 'clap'] },
  {
    emoji: '🙌',
    key: 'reaction.raised_hands',
    keywords: ['欢呼', '歡呼', '太棒了', '感谢', 'hooray'],
  },
  { emoji: '🫶', key: 'reaction.heart_hands', keywords: ['比心', '感谢', '喜欢', 'heart hands'] },
  {
    emoji: '💯',
    key: 'reaction.hundred',
    keywords: ['满分', '滿分', '完全同意', '100', 'perfect'],
  },
  { emoji: '😂', key: 'reaction.joy', keywords: ['笑哭', '哈哈', '搞笑', 'laugh', 'lol'] },
  { emoji: '🥹', key: 'reaction.touched', keywords: ['感动', '感動', '泪目', '暖心', 'touched'] },
  { emoji: '😮', key: 'reaction.astonished', keywords: ['惊讶', '驚訝', '哇', '震惊', 'wow'] },
  { emoji: '😅', key: 'reaction.sweat_smile', keywords: ['汗', '尴尬', '尷尬', '勉强', 'sweat'] },
  {
    emoji: '🙏',
    key: 'reaction.pray',
    keywords: ['感谢', '感謝', '拜托', '辛苦', 'thanks', 'please'],
  },
  {
    emoji: '🫡',
    key: 'reaction.salute',
    keywords: ['敬礼', '敬禮', '收到', '明白', 'salute', 'roger'],
  },
  { emoji: '⚡', key: 'reaction.zap', keywords: ['快', '闪电', '閃電', '高效', 'fast', 'zap'] },
  { emoji: '💡', key: 'reaction.bulb', keywords: ['灵感', '靈感', '主意', '想法', 'idea', 'bulb'] },
  { emoji: '🐛', key: 'reaction.bug', keywords: ['bug', '虫子', '问题', '缺陷'] },
  { emoji: '🛠️', key: 'reaction.tools', keywords: ['修', '工具', '重构', '修復', 'fix', 'tools'] },
  { emoji: '📌', key: 'reaction.pin', keywords: ['置顶', '置頂', '重点', '钉住', 'pin'] },
  { emoji: '🍉', key: 'reaction.watermelon', keywords: ['吃瓜', '围观', 'watermelon'] },
  { emoji: '☕', key: 'reaction.coffee', keywords: ['咖啡', '休息', '提神', 'coffee'] },
  { emoji: '🎯', key: 'reaction.target', keywords: ['目标', '精准', '命中', 'target', 'bullseye'] },
  { emoji: '🧠', key: 'reaction.brain', keywords: ['聪明', '思考', '架构', '大腦', 'brain'] },
  { emoji: '🤝', key: 'reaction.handshake', keywords: ['合作', '达成一致', '成交', 'handshake'] },
  { emoji: '👎', key: 'reaction.thumbs_down', keywords: ['踩', '反对', '不赞同', 'thumbs down'] },
  {
    emoji: '❓',
    key: 'reaction.question',
    keywords: ['问号', '問號', '疑问', '不确定', 'question'],
  },
] as const;

const reactionAnnotations = (): EmojiAnnotation[] =>
  EMOJI_ANNOTATION_SPECS.map((item) => ({
    emoji: item.emoji,
    label: tr(item.key),
    keywords: [tr(item.key), ...item.keywords],
  }));

const PICKER_GROUPS: { id: EmojiGroupId; glyph: string }[] = [
  { id: 'recent', glyph: '🕒' },
  { id: 'smileysEmotion', glyph: '😀' },
  { id: 'peopleBody', glyph: '👋' },
  { id: 'animalsNature', glyph: '🌿' },
  { id: 'foodDrink', glyph: '☕' },
  { id: 'travelPlaces', glyph: '🚀' },
  { id: 'activities', glyph: '🎉' },
  { id: 'objects', glyph: '💡' },
  { id: 'symbols', glyph: '❤️' },
  { id: 'flags', glyph: '🏁' },
];

const SKIN_TONES: { tone: EmojiSkinTone; hand: string }[] = [
  { tone: 'none', hand: '✋' },
  { tone: 'light', hand: '✋🏻' },
  { tone: 'mediumLight', hand: '✋🏼' },
  { tone: 'medium', hand: '✋🏽' },
  { tone: 'mediumDark', hand: '✋🏾' },
  { tone: 'dark', hand: '✋🏿' },
];

/** Full Telegram-style EmojiPicker inside a Popover (built natively on nsh/base EmojiPicker). */
export function RoomEmojiPickerPopover(props: {
  open(): boolean;
  setOpen(open: boolean): void;
  onPick(emoji: string): void;
  align?: 'start' | 'end';
  trigger: JSX.Element;
}) {
  ensureReactionPrefsLoaded();
  const theme = () => useResolvedTheme();
  const tone = signal<EmojiSkinTone>('none');
  const activeGroup = signal<EmojiGroupId>('smileysEmotion');
  const hovered = signal<EmojiEntry | null>(null);
  let pickerRef: EmojiPickerRef | undefined;

  const visibleGroups = () =>
    PICKER_GROUPS.filter((g) => g.id !== 'recent' || recentEmojis().length > 0);

  const cycleTone = () => {
    const idx = SKIN_TONES.findIndex((t) => t.tone === tone());
    const next = SKIN_TONES[(idx + 1) % SKIN_TONES.length]!;
    tone.set(next.tone);
  };

  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  return (
    <Popover
      open={props.open()}
      onOpenChange={({ open }) => props.setOpen(open)}
      placement="top"
      align={props.align ?? 'end'}
      offset={6}
      margin={8}
      popupStyle={{
        padding: 0,
      }}
      trigger={props.trigger}
    >
      <EmojiPicker
        ref={(r) => {
          pickerRef = r;
        }}
        style={{
          width: 316,
          height: 344,
          borderRadius: resolveThemeNominalRadius(theme(), 12),
          overflow: 'hidden',
          backgroundColor: theme().surfaces.floating.background,
        }}
        recent={recentEmojis()}
        annotations={reactionAnnotations()}
        skinTone={tone()}
        columns={8}
        emojiVersion="15.1"
        autoFocus={!theme().terminal}
        placeholder={tr('Search emoji')}
        accessibilityLabel={tr('Add reaction')}
        searchAccessibilityLabel={tr('Search emoji')}
        onSelect={({ emoji, base }) => {
          recordRecentReaction(base || emoji);
          props.setOpen(false);
          props.onPick(emoji);
        }}
        onCancel={() => props.setOpen(false)}
        onGroupChange={({ group }) => activeGroup.set(group)}
        onHighlightChange={({ highlighted }) => hovered.set(highlighted)}
        searchBarStyle={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          marginHorizontal: 10,
          marginTop: 8,
          height: 30,
          paddingLeft: 9,
          paddingRight: 4,
          borderRadius: resolveThemeNominalRadius(theme(), 8),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          backgroundColor: theme().colors.background,
        }}
        searchStyle={{
          flex: 1,
          fontSize: FONT_SIZES.secondary,
          color: theme().colors.text,
          placeholderColor: theme().colors.muted,
        }}
        listStyle={{ flex: 1, marginTop: 4 }}
        rowStyle={{ paddingHorizontal: 8 }}
        groupStyle={{ paddingHorizontal: 10, paddingTop: 8, paddingBottom: 3 }}
        itemClass={`size-9 items-center justify-center rounded-md text-[20px] transition-transform duration-[${theme().motion.press}ms] ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none hover:bg-[${theme().surfaces.floating.states.hover}] focus:bg-[${theme().surfaces.floating.states.hover}] active:scale-[${theme().motion.pressScaleIcon}]`}
        searchPrefix={<Icon name="search" size={13} color={theme().colors.muted} />}
        searchSuffix={
          <Button
            surface="floating"
            emphasis="quiet"
            pressScale="icon"
            accessibilityLabel={SKIN_TONES.find((t) => t.tone === tone())?.hand ?? '✋'}
            onPress={cycleTone}
            style={{
              width: 24,
              height: 24,
              minHeight: 24,
              paddingHorizontal: 0,
              paddingVertical: 0,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Text style={{ fontSize: FONT_SIZES.body }}>
              {SKIN_TONES.find((t) => t.tone === tone())?.hand ?? '✋'}
            </Text>
          </Button>
        }
        header={
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              paddingHorizontal: 8,
              paddingTop: 6,
              paddingBottom: 2,
              borderBottomWidth: 1,
              borderBottomColor: theme().colors.lineSoft,
            }}
          >
            <Each of={visibleGroups()} key={(g) => g.id}>
              {(g) => (
                <Button
                  surface="floating"
                  emphasis="quiet"
                  pressScale="icon"
                  accessibilityLabel={g().id}
                  onPress={() => {
                    activeGroup.set(g().id);
                    pickerRef?.scrollToGroup(g().id);
                  }}
                  style={{
                    width: 28,
                    height: 26,
                    minHeight: 26,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                    alignItems: 'center',
                    justifyContent: 'center',
                    backgroundColor:
                      activeGroup() === g().id
                        ? theme().surfaces.floating.states.selected
                        : 'transparent',
                  }}
                >
                  <Text style={{ fontSize: FONT_SIZES.body }}>{g().glyph}</Text>
                </Button>
              )}
            </Each>
          </View>
        }
        footer={
          <View
            style={{
              height: 36,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 12,
              borderTopWidth: 1,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            <If
              when={hovered()}
              else={
                <Text
                  style={{ ...captionStyle(), color: theme().surfaces.floating.foregrounds.muted }}
                >
                  {tr('Pick an emoji…')}
                </Text>
              }
            >
              {(entry) => (
                <>
                  <Text style={{ fontSize: FONT_SIZES.title }}>{entry().emoji}</Text>
                  <Text
                    style={[
                      {
                        ...captionStyle(),
                        color: theme().surfaces.floating.foregrounds.secondary,
                        flex: 1,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {entry().label}
                  </Text>
                </>
              )}
            </If>
          </View>
        }
        empty={
          <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center', gap: 4 }}>
            <Text style={{ ...captionStyle(), color: theme().surfaces.floating.foregrounds.muted }}>
              {tr('No emoji found')}
            </Text>
          </View>
        }
        renderGroup={(g: EmojiGroup) => (
          <Text style={resolveSectionHeaderStyle(theme(), 'floating')}>{g.label}</Text>
        )}
      />
    </Popover>
  );
}

/** Compact floating hover capsule anchored at top of a Room message. */
export function RoomQuickReactBar(props: {
  pickerOpen(): boolean;
  setPickerOpen(open: boolean): void;
  onReact(emoji: string): void;
  onReply(): void;
  align?: 'left' | 'right';
  timestampLabel?: () => string | null;
  timestampTooltip?: () => string | undefined;
}) {
  const theme = () => useResolvedTheme();
  const choices = () => quickReactionChoices();
  const floatingIconColor = () => {
    const t = theme();
    const fl = t.surfaces.floating;
    return resolveReadableToneAcross(
      fl.foregrounds.secondary,
      [
        fl.background,
        resolveOpaqueLayer(fl.states.hover, fl.background),
        resolveOpaqueLayer(fl.states.press, fl.background),
      ],
      { dark: darkBackground(fl.background), highContrast: t.highContrast },
    );
  };
  return (
    <If when={!theme().terminal && !isTouchIdiom()}>
      <View
        class={resolveHoverRevealClass(theme(), {
          keepVisible: props.pickerOpen(),
          touch: isTouchIdiom(),
        })}
        style={{
          position: 'absolute',
          top: -12,
          ...(props.align === 'left' ? { left: 8 } : { right: 8 }),
          zIndex: 10,
          flexDirection: 'row',
          alignItems: 'center',
          gap: 1,
          paddingHorizontal: 5,
          paddingVertical: 3,
          borderRadius: resolveThemeNominalRadius(theme(), PILL),
          backgroundColor: theme().surfaces.floating.background,
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.lineSoft,
        }}
      >
        <If when={Boolean(props.timestampLabel?.())}>
          <Text
            tooltip={
              props.timestampTooltip?.() ? (
                <Tooltip content={props.timestampTooltip?.()} />
              ) : undefined
            }
            style={{
              fontSize: FONT_SIZES.caption,
              color: theme().surfaces.floating.foregrounds.muted,
              paddingLeft: 5,
              paddingRight: 4,
              fontVariant: ['tabular-nums'],
            }}
          >
            {props.timestampLabel?.()}
          </Text>
          <View
            style={{
              width: 1,
              height: 14,
              backgroundColor: theme().colors.lineSoft,
              marginHorizontal: 3,
            }}
          />
        </If>
        <Each of={choices()} key={(emoji) => emoji}>
          {(emoji) => (
            <ContextMenu
              offset={4}
              margin={8}
              popupStartingStyle={dropdownMotionConfig(theme()).popupStartingStyle}
              popupEndingStyle={dropdownMotionConfig(theme()).popupEndingStyle}
              popupStyle={[
                floatingSurfaceStyle(theme()),
                dropdownMotionConfig(theme()).popupTransitionStyle,
              ]}
              trigger={
                <Button
                  surface="floating"
                  emphasis="quiet"
                  pressScale="icon"
                  accessibilityLabel={emoji()}
                  onPress={() => {
                    recordRecentReaction(emoji());
                    props.onReact(emoji());
                  }}
                  class={
                    motionEnabled()
                      ? `transition-transform duration-150 ease-[cubic-bezier(${REACTION_EASE_OUT.join(',')})]`
                      : undefined
                  }
                  style={{
                    width: 24,
                    height: 24,
                    minHeight: 24,
                    paddingHorizontal: 0,
                    paddingVertical: 0,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  hoverStyle={
                    motionEnabled()
                      ? {
                          backgroundColor: theme().surfaces.floating.states.hover,
                          transform: [{ scale: 1.24 }, { translateY: -2 }],
                        }
                      : { backgroundColor: theme().surfaces.floating.states.hover }
                  }
                  activeStyle={
                    motionEnabled()
                      ? {
                          backgroundColor: theme().surfaces.floating.states.press,
                          transform: [{ scale: 0.9 }],
                        }
                      : { backgroundColor: theme().surfaces.floating.states.press }
                  }
                  focusStyle={resolveControlFocusStyle(theme())}
                >
                  <Text style={{ fontSize: FONT_SIZES.secondary }}>{emoji()}</Text>
                </Button>
              }
            >
              <MenuItem
                label={tr('Set as double-click reaction') + ' (' + emoji() + ')'}
                onSelect={() => setDefaultDoubleClickReaction(emoji())}
                style={{ minWidth: 180 }}
              />
            </ContextMenu>
          )}
        </Each>

        <View
          style={{
            width: 1,
            height: 14,
            backgroundColor: theme().colors.lineSoft,
            marginHorizontal: 3,
          }}
        />

        <RoomEmojiPickerPopover
          open={props.pickerOpen}
          setOpen={props.setPickerOpen}
          onPick={props.onReact}
          align={props.align === 'left' ? 'start' : 'end'}
          trigger={
            <Button
              surface="floating"
              emphasis="quiet"
              pressScale="icon"
              accessibilityLabel={tr('Add reaction')}
              tooltip={<Tooltip content={tr('Add reaction')} />}
              style={{
                width: 24,
                height: 24,
                minHeight: 24,
                paddingHorizontal: 0,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={resolveControlFocusStyle(theme())}
            >
              <Icon name="smilePlus" size={13} color={floatingIconColor()} />
            </Button>
          }
        />

        <Button
          surface="floating"
          emphasis="quiet"
          pressScale="icon"
          accessibilityLabel={tr('Reply to message')}
          tooltip={<Tooltip content={tr('Reply to message')} />}
          onPress={props.onReply}
          style={{
            width: 24,
            height: 24,
            minHeight: 24,
            paddingHorizontal: 0,
            paddingVertical: 0,
            borderRadius: resolveThemeNominalRadius(theme(), PILL),
            alignItems: 'center',
            justifyContent: 'center',
          }}
          focusStyle={resolveControlFocusStyle(theme())}
        >
          <Icon name="reply" size={13} color={floatingIconColor()} />
        </Button>
      </View>
    </If>
  );
}

/** Mini 14px actor avatar used inside borderless Telegram-style reaction pills (for 1-2 reactors). */
function roomActorKey(actor: AgentRoomActor): string {
  switch (actor.kind) {
    case 'human':
      return 'human';
    case 'session':
      return actor.sessionId;
    case 'guest_human':
      return `guest_human:${actor.membershipId}`;
    case 'guest_agent':
      return `guest_agent:${actor.membershipId}`;
  }
}

function MiniActorAvatar(props: {
  actor: AgentRoomActor;
  sessionId?: string;
  avatarId?(id: string): string | undefined;
  name(id: string): string;
  size?: number;
  overlap?: boolean;
}) {
  const theme = () => useResolvedTheme();
  const size = props.size ?? 14;
  const wrapStyle = () =>
    props.overlap
      ? {
          marginLeft: -4,
          borderRadius: size / 2 + 1,
          borderWidth: 1,
          borderColor: theme().colors.surface,
        }
      : undefined;
  const id = roomActorKey(props.actor);
  const customAvatar = () => props.avatarId?.(id);
  return (
    <View style={wrapStyle()}>
      <If
        when={props.actor.kind === 'human' && !customAvatar()}
        else={
          <RoomAvatar
            id={id}
            name={() => props.name(id)}
            size={size}
            fontSize={Math.max(8, Math.round(size * 0.6))}
            sessionId={props.sessionId}
            avatarId={customAvatar}
          />
        }
      >
        <ProfileAvatar name={props.name(id)} size={size} />
      </If>
    </View>
  );
}

/**
 * Single borderless reaction pill:
 * - 1-2 reactors show mini 14px avatars (who reacted > redundant '1')
 * - 3+ reactors show a subtly sliding count
 * - Spring bounce + tilt + ephemeral 56px Canvas burst on add / toggle-on
 * - HoverCard reveals full reactor list with direct Agent jump
 */
function RoomReactionPill(props: {
  sessionId?: string;
  avatarId?(id: string): string | undefined;
  reaction(): AgentRoomReaction;
  burstTick(): number;
  onBurstDone?(): void;
  name(id: string): string;
  onToggle(emoji: string): void;
  onOpenAgent(id: string): void;
}) {
  const theme = () => useResolvedTheme();
  const mine = () => props.reaction().actors.some((a) => a.kind === 'human');
  const count = () => props.reaction().actors.length;
  const scale = createAnimatedValue(1);
  const tilt = createAnimatedValue(0);
  const countSlide = createAnimatedValue(0);
  const burstId = signal(0);
  let prevMine = mine();
  let prevCount = count();
  // Initialize at 0 so a brand-new 0->1 reaction triggered by this client plays its pop + burst on mount.
  let prevBurstTick = 0;

  const playPop = (withBurst: boolean) => {
    if (!motionEnabled()) return;
    scale.stop();
    tilt.stop();
    scale.set(0.74);
    tilt.set(-10);
    void scale.spring(1, ROOM_SPRING.pillBounce);
    void tilt.spring(0, ROOM_SPRING.pillTilt);
    if (withBurst) burstId.set(burstId() + 1);
  };

  effect(() => {
    const tick = props.burstTick();
    if (tick > prevBurstTick) {
      prevBurstTick = tick;
      playPop(true);
      untracked(() => props.onBurstDone?.());
    } else if (tick === 0) {
      prevBurstTick = 0;
    }
  });

  effect(() => {
    const nextMine = mine();
    const nextCount = count();
    if (!nextMine && prevMine) {
      if (motionEnabled()) {
        scale.stop();
        scale.set(0.92);
        void scale.timing(1, { duration: 150, easing: Easing.bezier(...REACTION_EASE_OUT) });
      }
    } else if (nextCount > prevCount && nextMine === prevMine) {
      // Passive remote reaction from an Agent or another client: gentle spring pop without particle burst.
      playPop(false);
    }
    if (nextCount !== prevCount && nextCount >= 3 && motionEnabled()) {
      countSlide.stop();
      countSlide.set(nextCount > prevCount ? 6 : -6);
      void countSlide.timing(0, { duration: 150, easing: Easing.bezier(...REACTION_EASE_OUT) });
    }
    prevMine = nextMine;
    prevCount = nextCount;
  });

  cleanup(() => {
    scale.stop();
    tilt.stop();
    countSlide.stop();
  });

  const actorLabel = (actor: AgentRoomActor) =>
    actor.kind === 'human' ? tr('You') : props.name(roomActorKey(actor));

  const pillColors = () => {
    const t = theme();
    const baseBg = t.colors.surface;
    const panelBg = t.surfaces.panel.background;
    if (mine()) {
      const restBg = resolveOpaqueLayer(withAlpha(t.colors.accent, 0.13), panelBg);
      const hoverBg = resolveOpaqueLayer(withAlpha(t.colors.accent, 0.19), panelBg);
      const pressBg = resolveOpaqueLayer(withAlpha(t.colors.accent, 0.26), panelBg);
      const fg = resolveReadableToneAcross(t.colors.accentText, [restBg, hoverBg, pressBg], {
        dark: darkBackground(restBg),
        highContrast: t.highContrast,
      });
      return { restBg, hoverBg, pressBg, fg };
    }
    const hoverBg = layeredColor(baseBg, t.colors.text, 'hover', t.dark, t.highContrast);
    const pressBg = layeredColor(baseBg, t.colors.text, 'press', t.dark, t.highContrast);
    const fg = resolveReadableToneAcross(t.colors.secondary, [baseBg, hoverBg, pressBg], {
      dark: darkBackground(baseBg),
      highContrast: t.highContrast,
    });
    return { restBg: baseBg, hoverBg, pressBg, fg };
  };

  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });

  const pillButton = () => (
    <View style={{ position: 'relative' }}>
      <If when={burstId() > 0 && motionEnabled()}>
        <Each of={[burstId()]} key={(id) => id}>
          {() => (
            <RoomReactionBurst
              emoji={props.reaction().emoji}
              onDone={() => {
                burstId.set(0);
              }}
            />
          )}
        </Each>
      </If>
      <Button
        emphasis="bare"
        accessibilityLabel={props.reaction().emoji + ' ' + String(count())}
        onPress={() => {
          recordRecentReaction(props.reaction().emoji);
          props.onToggle(props.reaction().emoji);
        }}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 5,
          minHeight: 22,
          paddingHorizontal: 8,
          paddingVertical: 3,
          borderRadius: resolveThemeNominalRadius(theme(), PILL),
          backgroundColor: pillColors().restBg,
          transform: [{ scale }],
        }}
        hoverStyle={{ backgroundColor: pillColors().hoverBg }}
        activeStyle={{ backgroundColor: pillColors().pressBg }}
        focusStyle={resolveControlFocusStyle(theme())}
      >
        <Text
          style={{
            fontSize: FONT_SIZES.secondary,
            transform: [
              {
                rotate: tilt.interpolate({
                  inputRange: [-15, 15],
                  outputRange: ['-15deg', '15deg'],
                }),
              },
            ],
          }}
        >
          {props.reaction().emoji}
        </Text>
        <If
          when={count() <= 2}
          else={
            <View style={{ overflow: 'hidden', height: 15, justifyContent: 'center' }}>
              <Text
                style={{
                  fontSize: FONT_SIZES.small,
                  fontWeight: FONT_WEIGHTS.medium,
                  color: pillColors().fg,
                  fontVariant: ['tabular-nums'],
                  transform: [{ translateY: countSlide }],
                }}
              >
                {String(count())}
              </Text>
            </View>
          }
        >
          <View style={{ flexDirection: 'row', alignItems: 'center' }}>
            <Each of={props.reaction().actors} key={roomActorKey}>
              {(actor, idx) => (
                <MiniActorAvatar
                  actor={actor()}
                  sessionId={props.sessionId}
                  avatarId={props.avatarId}
                  name={props.name}
                  overlap={idx() > 0}
                />
              )}
            </Each>
          </View>
        </If>
      </Button>
    </View>
  );

  return (
    <If when={!theme().terminal} else={pillButton()}>
      <HoverCard
        openDelay={240}
        closeDelay={120}
        placement="top"
        align="start"
        offset={6}
        margin={8}
        popupStartingStyle={dropdownMotionConfig(theme(), 'top', 'start').popupStartingStyle}
        popupEndingStyle={dropdownMotionConfig(theme(), 'top', 'start').popupEndingStyle}
        popupStyle={[
          floatingSurfaceStyle(theme(), { padding: 10 }),
          dropdownMotionConfig(theme(), 'top', 'start').popupTransitionStyle,
          {
            gap: 6,
            minWidth: 140,
            maxWidth: 230,
          },
        ]}
        trigger={pillButton()}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <Text style={{ fontSize: FONT_SIZES.title }}>{props.reaction().emoji}</Text>
          <Text
            style={{
              ...captionStyle(),
              color: theme().surfaces.floating.foregrounds.muted,
              fontVariant: ['tabular-nums'],
            }}
          >
            {String(count())}
          </Text>
        </View>
        <View style={{ gap: 4 }}>
          <Each of={props.reaction().actors} key={roomActorKey}>
            {(actor) =>
              actor().kind === 'session' ? (
                <Button
                  surface="floating"
                  emphasis="quiet"
                  accessibilityLabel={actorLabel(actor())}
                  onPress={() => {
                    const a = actor();
                    if (a.kind === 'session') props.onOpenAgent(a.sessionId);
                  }}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 6,
                    minHeight: 24,
                    paddingHorizontal: 4,
                    paddingVertical: 2,
                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                  }}
                >
                  <MiniActorAvatar
                    actor={actor()}
                    sessionId={props.sessionId}
                    avatarId={props.avatarId}
                    name={props.name}
                    size={16}
                  />
                  <Text
                    style={[
                      {
                        ...captionStyle(),
                        color: theme().surfaces.floating.foregrounds.text,
                        flex: 1,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {actorLabel(actor())}
                  </Text>
                </Button>
              ) : (
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    paddingHorizontal: 4,
                    paddingVertical: 2,
                  }}
                >
                  <MiniActorAvatar
                    actor={actor()}
                    sessionId={props.sessionId}
                    avatarId={props.avatarId}
                    name={props.name}
                    size={16}
                  />
                  <Text
                    style={[
                      {
                        ...captionStyle(),
                        color: theme().surfaces.floating.foregrounds.text,
                        flex: 1,
                      },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {actorLabel(actor())}
                  </Text>
                </View>
              )
            }
          </Each>
        </View>
      </HoverCard>
    </If>
  );
}

/** Row of reaction pills on a message, plus a quiet trailing '+' pill to add more. */
export function RoomReactionStrip(props: {
  sessionId?: string;
  messageId?(): string;
  avatarId?(id: string): string | undefined;
  reactions(): readonly AgentRoomReaction[];
  burstFor(emoji: string): number;
  onBurstDone?(emoji: string): void;
  name(id: string): string;
  align?: 'left' | 'right';
  onToggle(emoji: string): void;
  onOpenAgent(id: string): void;
}) {
  const theme = () => useResolvedTheme();
  const pickerOpen = signal(false);
  let lastMessageId: string | undefined;
  effect(() => {
    const id = props.messageId?.();
    if (lastMessageId !== undefined && id !== lastMessageId) {
      pickerOpen.set(false);
    }
    lastMessageId = id;
  });
  const addBg = () => theme().colors.surface;
  const addHover = () =>
    layeredColor(addBg(), theme().colors.text, 'hover', theme().dark, theme().highContrast);
  const addPress = () =>
    layeredColor(addBg(), theme().colors.text, 'press', theme().dark, theme().highContrast);
  const addIconColor = () =>
    resolveReadableToneAcross(theme().colors.secondary, [addBg(), addHover(), addPress()], {
      dark: darkBackground(addBg()),
      highContrast: theme().highContrast,
    });
  return (
    <If when={props.reactions().length > 0}>
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          alignItems: 'center',
          justifyContent: props.align === 'right' ? 'flex-end' : 'flex-start',
          gap: 5,
          marginTop: 4,
        }}
      >
        <Each
          of={props.reactions().map((reaction) => ({
            reaction,
            pillKey: (props.messageId?.() ?? '') + ':' + reaction.emoji,
          }))}
          key={(entry) => entry.pillKey}
        >
          {(entry) => (
            <RoomReactionPill
              sessionId={props.sessionId}
              avatarId={props.avatarId}
              reaction={() => entry().reaction}
              burstTick={() => props.burstFor(entry().reaction.emoji)}
              onBurstDone={() => props.onBurstDone?.(entry().reaction.emoji)}
              name={props.name}
              onToggle={props.onToggle}
              onOpenAgent={props.onOpenAgent}
            />
          )}
        </Each>
        <View
          class={resolveHoverRevealClass(theme(), {
            keepVisible: pickerOpen(),
            touch: isTouchIdiom(),
          })}
        >
          <RoomEmojiPickerPopover
            open={pickerOpen}
            setOpen={(v) => pickerOpen.set(v)}
            onPick={props.onToggle}
            align={props.align === 'right' ? 'end' : 'start'}
            trigger={
              <Button
                emphasis="bare"
                pressScale="icon"
                accessibilityLabel={tr('Add reaction')}
                tooltip={<Tooltip content={tr('Add reaction')} />}
                style={{
                  width: 24,
                  height: 22,
                  minHeight: 22,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  alignItems: 'center',
                  justifyContent: 'center',
                  backgroundColor: addBg(),
                }}
                hoverStyle={{ backgroundColor: addHover() }}
                activeStyle={{ backgroundColor: addPress() }}
                focusStyle={resolveControlFocusStyle(theme())}
              >
                <Icon name="smilePlus" size={12} color={addIconColor()} />
              </Button>
            }
          />
        </View>
      </View>
    </If>
  );
}
