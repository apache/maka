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

import { MOTION_TOKENS } from '@maka-agent/ui/tokens';
import { fontScale, host, platform, setTheme, signal } from 'nsh';
import { themeColors } from './colors';

export const largePhoneText = () => platform.idiom === 'phone' && fontScale() >= 2;

type DisplaySettings = {
  reduceTransparency: boolean;
  increaseContrast: boolean;
  differentiateWithoutColor: boolean;
};

const display = signal<DisplaySettings>({
  reduceTransparency: false,
  increaseContrast: false,
  differentiateWithoutColor: false,
});

export const solidSurfaces = () => display().reduceTransparency || display().increaseContrast;
export const increaseContrast = () => display().increaseContrast;
export const differentiateWithoutColor = () => display().differentiateWithoutColor;

export function installTheme() {
  applyTheme((host.params.iosAccessibility as DisplaySettings | undefined) ?? display());
  host.on<DisplaySettings>('ios.accessibility', applyTheme);
}

function applyTheme(settings: DisplaySettings) {
  display.set(settings);
  setTheme(themeColors(increaseContrast() ? 'contrast' : solidSurfaces() ? 'solid' : 'glass'));
}

export const spacing = {
  pageX: 16,
  sectionGap: 24,
  panelRadius: 24,
  groupRadius: 12,
  controlRadius: 12,
  pillRadius: 999,
  rowMinHeight: 44,
  buttonMinHeight: 50,
  hairline: 0.5,
  tabBarHeight: 54,
} as const;

export const type = {
  title2: { fontSize: 22, fontWeight: '700' as const, lineHeight: 28, letterSpacing: -0.3 },
  headline: { fontSize: 17, fontWeight: '600' as const, lineHeight: 22, letterSpacing: -0.2 },
  body: { fontSize: 16, fontWeight: '400' as const, lineHeight: 22 },
  bodyMedium: { fontSize: 16, fontWeight: '500' as const, lineHeight: 22 },
  subheadline: { fontSize: 14, fontWeight: '400' as const, lineHeight: 20 },
  subheadlineMedium: { fontSize: 14, fontWeight: '500' as const, lineHeight: 20 },
  footnote: { fontSize: 13, fontWeight: '400' as const, lineHeight: 18 },
  footnoteUpper: {
    fontSize: 13,
    fontWeight: '400' as const,
    lineHeight: 18,
    letterSpacing: 0.2,
  },
  caption: { fontSize: 12, fontWeight: '500' as const, lineHeight: 16 },
  mono: { fontFamily: 'monospace', fontSize: 13, lineHeight: 18 },
  sasCode: {
    fontFamily: 'monospace',
    fontSize: 30,
    fontWeight: '700' as const,
    lineHeight: 38,
    letterSpacing: 4,
    fontVariant: ['tabular-nums' as const],
  },
} as const;

export const motion = {
  ...MOTION_TOKENS,
  tooltipDelay: 80,
  connectionFade: 200,
  confirmation: 800,
  connectionPulse: 1400,
  avatarPulse: 1600,

  // Legacy iOS aliases kept for existing screen animations.
  fast: 150,
  normal: 220,
  skeletonPulse: 2000,
  spring: { stiffness: 380, damping: 32 },
} as const;
