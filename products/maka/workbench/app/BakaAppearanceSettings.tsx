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

import { host } from 'maka/host';
import { reduceMotion, signal, Text, View } from 'nsh';
import {
  BAKA_AVATAR_PRESETS,
  BAKA_AVATAR_STATES,
  BAKA_MOTION_STYLES,
  bakaAppearance,
  type BakaAvatarPresetId,
  type BakaMotionStyle,
} from './bakaAppearance';
import type { BakaAvatarState } from './bakaAvatarState';
import { BakaSidebarAvatar, BakaStaticAvatar } from './BakaSidebarAvatar';
import { Icon } from './Icon';
import { currentLocale, tr } from './locale';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import { SettingsAnchor } from './SettingsAnchor';
import {
  SettingsBody,
  SettingsButton,
  SettingsProblem,
  SettingsRow,
  SettingsSection,
  SettingsSegmented,
  SettingsSwitch,
} from './SettingsPage';
import { SettingsPreset, SettingsPresetGrid } from './SettingsPreset';
import { C, captionTextStyle, fontSizes, fontWeights, lineWidth, radius } from './ui';

type SourceTab = 'default' | 'image' | 'design';

type AvatarHostBridge = {
  chooseAvatarImage?: () => Promise<string | null>;
  chooseAppIcon?: () => Promise<string | null>;
  importBakaAvatar?: (input: { path: string }) => Promise<string>;
};

const isZh = () => currentLocale().startsWith('zh');

function stateLabel(state: BakaAvatarState): string {
  switch (state) {
    case 'idle':
      return isZh() ? '空闲' : 'Idle';
    case 'thinking':
      return isZh() ? '工作中' : 'Working';
    case 'waiting-for-you':
      return isZh() ? '等你确认' : 'Waiting';
    case 'has-news':
      return isZh() ? '有新消息' : 'New reply';
    case 'failed':
      return isZh() ? '失败' : 'Failed';
  }
}

function stateHint(state: BakaAvatarState): string {
  switch (state) {
    case 'idle':
      return isZh() ? '就绪' : 'Ready';
    case 'thinking':
      return isZh() ? '2 项进行中' : '2 running';
    case 'waiting-for-you':
      return isZh() ? '1 项待确认' : '1 waiting';
    case 'has-news':
      return isZh() ? '新回报' : 'Unread';
    case 'failed':
      return isZh() ? '需要处理' : 'Error';
  }
}

function motionStyleLabel(style: BakaMotionStyle): string {
  switch (style) {
    case 'default':
      return isZh() ? '默认' : 'Default';
    case 'still':
      return isZh() ? '静止' : 'Still';
    case 'breathe':
      return isZh() ? '呼吸' : 'Breathe';
    case 'nod':
      return isZh() ? '轻点头' : 'Nod';
    case 'hop':
      return isZh() ? '轻跳' : 'Hop';
    case 'shake':
      return isZh() ? '轻摇' : 'Shake';
  }
}

function intensityChoiceValue(intensity: number): 'gentle' | 'standard' | 'lively' {
  if (intensity <= 0.65) return 'gentle';
  if (intensity >= 1.25) return 'lively';
  return 'standard';
}

function intensityFromChoice(choice: string): number {
  if (choice === 'gentle') return 0.5;
  if (choice === 'lively') return 1.4;
  return 1.0;
}

function presetName(id: BakaAvatarPresetId): string {
  const item = BAKA_AVATAR_PRESETS.find((preset) => preset.id === id);
  if (!item) return id;
  return isZh() ? item.nameZh : item.nameEn;
}

export function BakaAppearanceSettings() {
  const initialTab = (): SourceTab => {
    const src = bakaAppearance.source();
    if (src.kind === 'image') return 'image';
    if (src.kind === 'preset') return 'design';
    return 'default';
  };
  const sourceTab = signal<SourceTab>(initialTab());
  const previewState = signal<BakaAvatarState>('thinking');
  const busy = signal(false);
  const error = signal('');
  const copiedPrompt = signal(false);

  const importLocalImage = () => {
    if (busy()) return;
    busy.set(true);
    error.set('');
    void (async () => {
      try {
        const bridge = host as unknown as AvatarHostBridge;
        const pick = bridge.chooseAvatarImage ?? bridge.chooseAppIcon;
        if (!pick || !bridge.importBakaAvatar) {
          error.set(
            isZh()
              ? '当前平台暂不支持选择本地图片，请使用默认形象或内置预设。'
              : 'Local image import is unavailable on this platform.',
          );
          return;
        }
        const path = await pick();
        if (!path) return;
        const dataUri = await bridge.importBakaAvatar({ path });
        const label = path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
        bakaAppearance.setSource({ kind: 'image', dataUri, label });
        sourceTab.set('image');
      } catch (e) {
        error.set(String(e));
      } finally {
        busy.set(false);
      }
    })();
  };

  const designPrompt = () =>
    isZh()
      ? '给自己换个橘猫头像，工作时轻轻点头'
      : 'Give yourself an orange cat avatar that gently nods while working';

  const copyDesignPrompt = () => {
    void writeClipboardText(designPrompt())
      .then(() => {
        copiedPrompt.set(true);
        setTimeout(() => copiedPrompt.set(false), 1800);
      })
      .catch(reportClipboardError);
  };

  const activeMotion = () => bakaAppearance.motionFor(previewState());

  return (
    <SettingsBody>
      <SettingsAnchor id="baka-preview">
        <SettingsSection
          title={isZh() ? '实时预览' : 'Live preview'}
          note={
            reduceMotion()
              ? isZh()
                ? '系统已开启「减少动态效果」，预览与侧栏均以静态状态展示。'
                : 'System Reduce Motion is enabled; avatars stay static.'
              : isZh()
                ? '侧栏头像按状态播放动作，聊天署名始终保持 18px 静态缩略图；角标状态不会被自定义头像遮挡。'
                : 'Sidebar avatar animates per state; chat headers always stay static at 18px with unoccluded status badges.'
          }
        >
          <View
            style={{
              paddingHorizontal: 16,
              paddingVertical: 14,
              gap: 14,
            }}
          >
            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                gap: 12,
                alignItems: 'stretch',
              }}
            >
              {/* Sidebar real-size preview (15px + 20px) */}
              <View
                style={{
                  flex: 1,
                  minWidth: 210,
                  padding: 12,
                  gap: 10,
                  borderRadius: radius(10),
                  backgroundColor: C.panel,
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {isZh() ? '侧栏真实尺寸（15px · 动效）' : 'Sidebar real size (15px · animated)'}
                </Text>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 8,
                    paddingHorizontal: 10,
                    height: 32,
                    borderRadius: radius(8),
                    backgroundColor: C.sheet,
                    borderWidth: lineWidth(),
                    borderColor: C.lineSoft,
                  }}
                >
                  <BakaSidebarAvatar
                    state={previewState}
                    selected={() => false}
                    size={() => 15}
                    cutoutColor={() => C.sheet}
                    visible={() => true}
                  />
                  <Text
                    style={{
                      fontSize: fontSizes.secondary,
                      fontWeight: fontWeights.medium,
                      color: C.text,
                      flex: 1,
                    }}
                  >
                    {tr('Baka')}
                  </Text>
                  <Text
                    style={{
                      fontSize: fontSizes.small,
                      color:
                        previewState() === 'failed'
                          ? C.danger
                          : previewState() === 'waiting-for-you'
                            ? C.warning
                            : C.muted,
                    }}
                  >
                    {stateHint(previewState())}
                  </Text>
                </View>
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
                  <BakaSidebarAvatar
                    state={previewState}
                    selected={() => false}
                    size={() => 20}
                    cutoutColor={() => C.panel}
                    visible={() => true}
                  />
                  <Text style={{ ...captionTextStyle, color: C.secondary }}>
                    {isZh()
                      ? `当前预览状态：${stateLabel(previewState())}`
                      : `Previewing: ${stateLabel(previewState())}`}
                  </Text>
                </View>
              </View>

              {/* Chat header 18px static preview */}
              <View
                style={{
                  flex: 1,
                  minWidth: 210,
                  padding: 12,
                  gap: 10,
                  borderRadius: radius(10),
                  backgroundColor: C.sheet,
                  borderWidth: lineWidth(),
                  borderColor: C.lineSoft,
                }}
              >
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {isZh()
                    ? '聊天署名真实尺寸（18px · 静态）'
                    : 'Chat header real size (18px · static)'}
                </Text>
                <View style={{ gap: 4 }}>
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <BakaStaticAvatar size={18} />
                    <Text
                      style={{
                        fontSize: fontSizes.secondary,
                        fontWeight: fontWeights.semibold,
                        color: C.text,
                      }}
                    >
                      {tr('Baka')}
                    </Text>
                    <View style={{ width: 1, height: 12, backgroundColor: C.line }} />
                    <Icon name="split" size={13} color={C.secondary} />
                    <Text style={{ fontSize: fontSizes.small, color: C.secondary }}>
                      {isZh() ? '检查运行环境' : 'Check environment'}
                    </Text>
                    <Text style={{ fontSize: fontSizes.small, color: C.muted }}>19:35</Text>
                  </View>
                  <Text style={{ fontSize: fontSizes.secondary, color: C.text, lineHeight: 20 }}>
                    {isZh()
                      ? '系统为 Windows 11 家庭中文版，构建号 26300。'
                      : 'Windows 11 Home, build 26300.'}
                  </Text>
                </View>
              </View>
            </View>

            <View
              style={{
                flexDirection: 'row',
                flexWrap: 'wrap',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
              }}
            >
              <SettingsSegmented
                label={isZh() ? '预览状态' : 'Preview state'}
                value={previewState()}
                choices={BAKA_AVATAR_STATES.map((state) => ({
                  value: state,
                  title: stateLabel(state),
                }))}
                change={(value) => previewState.set(value as BakaAvatarState)}
              />
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <SettingsButton
                  label={isZh() ? '撤销' : 'Undo'}
                  icon="undo"
                  tone="quiet"
                  disabled={!bakaAppearance.canUndo()}
                  onPress={() => bakaAppearance.undo()}
                />
                <SettingsButton
                  label={isZh() ? '恢复默认' : 'Reset to default'}
                  tone="quiet"
                  disabled={bakaAppearance.isDefault()}
                  onPress={() => {
                    bakaAppearance.resetToDefault();
                    sourceTab.set('default');
                  }}
                />
              </View>
            </View>
          </View>
        </SettingsSection>
      </SettingsAnchor>

      <SettingsAnchor id="baka-avatar-source">
        <SettingsSection title={isZh() ? '形象来源' : 'Avatar source'}>
          <SettingsSegmented
            label={isZh() ? '选择方式' : 'Mode'}
            value={sourceTab()}
            choices={[
              { value: 'default', title: isZh() ? '默认形象' : 'Default' },
              { value: 'image', title: isZh() ? '本地图片' : 'Local image' },
              { value: 'design', title: isZh() ? '让 Baka 设计' : 'Let Baka design' },
            ]}
            change={(value) => {
              const next = value as SourceTab;
              sourceTab.set(next);
              if (next === 'default') bakaAppearance.setSource({ kind: 'default' });
            }}
          />

          <If when={sourceTab() === 'default'}>
            <SettingsRow
              label={isZh() ? '使用默认 Baka 轮廓' : 'Use built-in Baka silhouette'}
              description={
                isZh()
                  ? '支持眨眼、眼神跟随与五态光环/角标，自动适配浅色与深色主题。'
                  : 'Supports blinking, eye gaze, and all 5 status animations in light and dark themes.'
              }
              trailing={
                <SettingsButton
                  label={
                    bakaAppearance.source().kind === 'default'
                      ? isZh()
                        ? '已启用'
                        : 'Active'
                      : isZh()
                        ? '使用默认'
                        : 'Use default'
                  }
                  disabled={bakaAppearance.source().kind === 'default'}
                  onPress={() => bakaAppearance.setSource({ kind: 'default' })}
                />
              }
            />
          </If>

          <If when={sourceTab() === 'image'}>
            <SettingsRow
              label={isZh() ? '导入本地静态图片' : 'Import local static image'}
              description={
                bakaAppearance.source().kind === 'image'
                  ? isZh()
                    ? `当前图片：${(bakaAppearance.source() as { label?: string }).label ?? '已导入图片'}（仅使用整体位移/旋转/缩放，加载失败自动回退默认图标）`
                    : `Current image: ${(bakaAppearance.source() as { label?: string }).label ?? 'Imported image'}`
                  : isZh()
                    ? '支持 PNG（含透明背景）、JPEG、WebP；不执行自定义脚本，自动居中裁剪。'
                    : 'Supports PNG (including transparent), JPEG, and WebP. Center-cropped safely without scripts.'
              }
              disabled={busy()}
              onPress={importLocalImage}
              trailing={
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <SettingsButton
                    label={isZh() ? '选择图片…' : 'Choose image…'}
                    disabled={busy()}
                    onPress={importLocalImage}
                  />
                  <If when={bakaAppearance.source().kind === 'image'}>
                    <SettingsButton
                      label={isZh() ? '清除' : 'Clear'}
                      tone="quiet"
                      onPress={() => bakaAppearance.setSource({ kind: 'default' })}
                    />
                  </If>
                </View>
              }
            />
          </If>

          <If when={sourceTab() === 'design'}>
            <View style={{ paddingHorizontal: 16, paddingVertical: 12, gap: 12 }}>
              <Text style={{ ...captionTextStyle, color: C.secondary }}>
                {isZh()
                  ? '一键试用内置形象与配套动作，或在聊天中直接告诉 Baka 你想要的形象：'
                  : 'Try a built-in look + motion pair below, or ask Baka directly in chat:'}
              </Text>
              <SettingsPresetGrid>
                {BAKA_AVATAR_PRESETS.map((preset) => {
                  const selected = () => {
                    const src = bakaAppearance.source();
                    return src.kind === 'preset' && src.presetId === preset.id;
                  };
                  return (
                    <SettingsPreset
                      label={presetName(preset.id)}
                      help={
                        isZh()
                          ? `工作动作：${motionStyleLabel(preset.recommendedThinking)}`
                          : `Working: ${motionStyleLabel(preset.recommendedThinking)}`
                      }
                      selected={selected()}
                      onPress={() =>
                        bakaAppearance.applyDesignBundle(
                          { kind: 'preset', presetId: preset.id },
                          preset.recommendedThinking,
                        )
                      }
                    >
                      <View style={{ flex: 1, alignItems: 'center', justifyContent: 'center' }}>
                        <BakaStaticAvatar
                          size={44}
                          sourceOverride={() => ({ kind: 'preset', presetId: preset.id })}
                        />
                      </View>
                    </SettingsPreset>
                  );
                })}
              </SettingsPresetGrid>
            </View>
            <SettingsRow
              label={isZh() ? '对话换装示例提示词' : 'Prompt example for Baka'}
              description={`「${designPrompt()}」`}
              trailing={
                <SettingsButton
                  label={
                    copiedPrompt()
                      ? isZh()
                        ? '已复制'
                        : 'Copied'
                      : isZh()
                        ? '复制提示词'
                        : 'Copy prompt'
                  }
                  tone="quiet"
                  onPress={copyDesignPrompt}
                />
              }
            />
            <SettingsSwitch
              label={isZh() ? '允许 Baka 自主换装' : 'Allow Baka to customize its own look'}
              description={
                isZh()
                  ? '仅限于允许的素材与预设动作；Baka 无法修改真实任务状态或隐藏待确认/失败提示。'
                  : 'Limited to allowed assets and preset motions. Never alters real task status or hides badges.'
              }
              checked={bakaAppearance.allowAutoCustomize()}
              onPress={() =>
                bakaAppearance.setAllowAutoCustomize(!bakaAppearance.allowAutoCustomize())
              }
            />
          </If>
        </SettingsSection>
      </SettingsAnchor>

      <If when={Boolean(error())}>
        <SettingsProblem message={error()} />
      </If>

      <SettingsAnchor id="baka-state-motions">
        <SettingsSection
          title={
            isZh()
              ? `状态动作 · ${stateLabel(previewState())}`
              : `State motion · ${stateLabel(previewState())}`
          }
          note={
            isZh()
              ? '每种状态可单独启用、选择动作风格与强度。保持原有优先级：失败 → 等你确认 → 工作中 → 有新消息 → 空闲。'
              : 'Configure each state independently. Preserves priority: Failed > Waiting > Working > New reply > Idle.'
          }
        >
          <SettingsSwitch
            label={isZh() ? '启用该状态动作' : 'Enable motion for this state'}
            description={
              isZh()
                ? '关闭后该状态保持静止，仍保留颜色与角标提示。'
                : 'When off, this state stays still while keeping status colors and badges.'
            }
            checked={activeMotion().enabled}
            onPress={() =>
              bakaAppearance.setStateMotion(previewState(), {
                enabled: !activeMotion().enabled,
              })
            }
          />
          <SettingsSegmented
            label={isZh() ? '动作风格' : 'Motion style'}
            value={activeMotion().style}
            disabled={!activeMotion().enabled}
            choices={BAKA_MOTION_STYLES.map((style) => ({
              value: style,
              title: motionStyleLabel(style),
            }))}
            change={(value) =>
              bakaAppearance.setStateMotion(previewState(), {
                style: value as BakaMotionStyle,
              })
            }
          />
          <SettingsSegmented
            label={isZh() ? '动作强度' : 'Intensity'}
            value={intensityChoiceValue(activeMotion().intensity)}
            disabled={!activeMotion().enabled || activeMotion().style === 'still'}
            choices={[
              { value: 'gentle', title: isZh() ? '柔和' : 'Gentle' },
              { value: 'standard', title: isZh() ? '标准' : 'Standard' },
              { value: 'lively', title: isZh() ? '活泼' : 'Lively' },
            ]}
            change={(value) =>
              bakaAppearance.setStateMotion(previewState(), {
                intensity: intensityFromChoice(value),
              })
            }
          />
        </SettingsSection>
      </SettingsAnchor>
    </SettingsBody>
  );
}
