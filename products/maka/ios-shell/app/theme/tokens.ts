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

import { host, setTheme, signal } from 'nsh';
import canvas from './canvas.json' with { type: 'json' };

const imageViewer = {
  'image-viewer-bg': '#000000',
  'image-viewer-glass': 'rgba(36, 36, 38, 0.78)',
  'image-viewer-border': 'rgba(255, 255, 255, 0.12)',
  'image-viewer-pressed': 'rgba(99, 99, 102, 0.78)',
  'image-viewer-foreground': '#FAFAFC',
  'image-viewer-muted': '#C8C8D0',
  'image-viewer-destructive': '#E99A9B',
};

// iOS keeps the system's neutrals, materials and SF type; only the tint is Maka's own blue, the
// desktop's accent, so the two read as one product.
const light = {
  ...imageViewer,
  background: '#F2F2F7',
  'grouped-bg': '#F2F2F7',
  canvas: canvas.light,
  'inline-card': '#F2F2F7',
  'inline-command': '#FFFFFF',
  surface: '#FFFFFF',
  card: '#FFFFFF',
  'surface-elevated': '#FFFFFF',
  'glass-bg': 'rgba(255, 255, 255, 0.68)',
  'glass-pressed-bg': 'rgba(221, 221, 229, 0.82)',
  'glass-border': 'rgba(0, 0, 0, 0.08)',
  'glass-slider-track': 'rgba(48, 48, 63, 0.50)',
  'glass-slider-thumb': 'rgba(0, 89, 184, 0.92)',
  'glass-shadow': 'rgba(0, 0, 0, 0.09)',
  'surface-muted': '#E5E5EA',
  muted: '#E5E5EA',
  'row-pressed': 'rgba(60, 60, 67, 0.08)',
  separator: 'rgba(60, 60, 67, 0.22)',
  border: 'rgba(60, 60, 67, 0.14)',
  foreground: '#000000',
  'muted-foreground': 'rgba(60, 60, 67, 0.74)',
  'tertiary-foreground': 'rgba(60, 60, 67, 0.36)',
  'glass-foreground': '#171719',
  'glass-muted': '#4F4F57',
  'glass-accent': '#1A6AA8',
  'glass-primary-fg': '#FFFFFF',
  'glass-primary-pressed-bg': '#155A90',
  'glass-destructive': '#9C3040',
  'glass-destructive-pressed-bg': '#F4DFE3',
  'glass-action-bg': '#E3EEF7',
  'glass-action-pressed-bg': '#D9E8F2',
  primary: '#1A6AA8',
  'primary-foreground': '#FFFFFF',
  'primary-tint': 'rgba(26, 106, 168, 0.12)',
  'user-bubble-tint': '#E9F1F8',
  success: '#34C759',
  'success-tint': 'rgba(52, 199, 89, 0.13)',
  warning: '#FF9500',
  'warning-foreground': '#805100',
  'warning-ink': '#8A5100',
  'warning-tint': 'rgba(255, 149, 0, 0.13)',
  destructive: '#FF3B30',
  'destructive-tint': 'rgba(255, 59, 48, 0.12)',
  'approval-session-bg': 'rgba(0, 90, 180, 0.07)',
  'approval-reject': '#9C3040',
  'approval-accepted': '#1F8B3C',
  'approval-accepted-bg': 'rgba(52, 199, 89, 0.12)',
  offline: '#8E8E93',
  indigo: '#5856D6',
  teal: '#30B0C7',
  purple: '#AF52DE',
  'diff-add-bg': 'rgba(52, 199, 89, 0.14)',
  'diff-add-fg': '#1B7A34',
  'diff-del-bg': 'rgba(255, 59, 48, 0.12)',
  'diff-del-fg': '#C9251D',
  scrim: 'rgba(0, 0, 0, 0.28)',
  'scanner-bg': '#000000',
  'scanner-glass-bg': 'rgba(255, 255, 255, 0.86)',
  'scanner-fg': '#FFFFFF',
};

type IosColors = { [K in keyof typeof light]: string };
declare module 'nsh' {
  interface Tokens extends IosColors {}
}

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
  const solid = solidSurfaces();
  const contrast = increaseContrast();
  const viewer = solid
    ? {
        'image-viewer-glass': '#242426',
        'image-viewer-pressed': '#636366',
        ...(contrast && {
          'image-viewer-border': imageViewer['image-viewer-muted'],
          'image-viewer-muted': imageViewer['image-viewer-foreground'],
        }),
      }
    : {};

  setTheme({
    cssVars: {
      light: {
        ...light,
        ...viewer,
        ...(solid && {
          'glass-bg': light['surface-elevated'],
          'glass-pressed-bg': light['surface-muted'],
          'scanner-glass-bg': light.surface,
        }),
        ...(contrast && {
          'muted-foreground': light['glass-foreground'],
          'tertiary-foreground': light['glass-muted'],
          'glass-muted': light.foreground,
          'glass-border': light['glass-muted'],
          separator: light['glass-muted'],
          border: light['glass-muted'],
        }),
      },
      dark: {
        ...imageViewer,
        background: '#000000',
        'grouped-bg': '#000000',
        canvas: canvas.dark,
        'inline-card': '#1C1C1E',
        'inline-command': '#2C2C2E',
        surface: '#1C1C1E',
        card: '#1C1C1E',
        'surface-elevated': '#2C2C2E',
        'glass-bg': 'rgba(36, 36, 38, 0.66)',
        'glass-pressed-bg': 'rgba(54, 54, 59, 0.86)',
        'glass-border': 'rgba(255, 255, 255, 0.12)',
        'glass-slider-track': 'rgba(223, 223, 236, 0.45)',
        'glass-slider-thumb': 'rgba(141, 200, 255, 0.92)',
        'glass-shadow': 'rgba(0, 0, 0, 0.42)',
        'surface-muted': '#2C2C2E',
        muted: '#2C2C2E',
        'row-pressed': 'rgba(255, 255, 255, 0.09)',
        separator: 'rgba(84, 84, 88, 0.55)',
        border: 'rgba(84, 84, 88, 0.45)',
        foreground: '#FFFFFF',
        'muted-foreground': 'rgba(235, 235, 245, 0.65)',
        'tertiary-foreground': 'rgba(235, 235, 245, 0.36)',
        'glass-foreground': '#FAFAFC',
        'glass-muted': '#C8C8D0',
        'glass-accent': '#6CBCF0',
        'glass-primary-fg': '#101C28',
        'glass-primary-pressed-bg': '#4FA9E4',
        'glass-destructive': '#E99A9B',
        'glass-destructive-pressed-bg': '#482B34',
        'glass-action-bg': '#1F3547',
        'glass-action-pressed-bg': '#2B455B',
        primary: '#2B86C9',
        'primary-foreground': '#FFFFFF',
        'primary-tint': 'rgba(43, 134, 201, 0.18)',
        'user-bubble-tint': '#182B3B',
        success: '#30D158',
        'success-tint': 'rgba(48, 209, 88, 0.18)',
        warning: '#FF9F0A',
        'warning-foreground': '#FFC467',
        'warning-ink': '#FFB647',
        'warning-tint': 'rgba(255, 159, 10, 0.18)',
        destructive: '#FF453A',
        'destructive-tint': 'rgba(255, 69, 58, 0.16)',
        'approval-session-bg': '#202b36',
        'approval-reject': '#E99A9B',
        'approval-accepted': '#30D158',
        'approval-accepted-bg': 'rgba(48, 209, 88, 0.16)',
        offline: '#636366',
        indigo: '#5E5CE6',
        teal: '#40C8E0',
        purple: '#BF5AF2',
        'diff-add-bg': 'rgba(48, 209, 88, 0.18)',
        'diff-add-fg': '#68E089',
        'diff-del-bg': 'rgba(255, 69, 58, 0.18)',
        'diff-del-fg': '#FF7A73',
        scrim: 'rgba(0, 0, 0, 0.56)',
        'scanner-bg': '#000000',
        'scanner-glass-bg': 'rgba(20, 20, 22, 0.92)',
        'scanner-fg': '#FFFFFF',
        ...viewer,
        ...(solid && {
          'glass-bg': '#2C2C2E',
          'glass-pressed-bg': '#36363B',
          'scanner-glass-bg': '#141416',
        }),
        ...(contrast && {
          'muted-foreground': '#FAFAFC',
          'tertiary-foreground': '#C8C8D0',
          'glass-muted': '#FFFFFF',
          'glass-border': '#C8C8D0',
          separator: '#C8C8D0',
          border: '#C8C8D0',
        }),
      },
    },
  });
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
  tabBarClearance: 128,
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
  hoverIn: 120,
  hoverOut: 200,
  press: 80,
  release: 150,
  pressScale: 0.97,
  pressScaleIcon: 0.95,

  overlayEnter: 250,
  overlayExit: 150,
  sheetEnter: 400,
  sheetExit: 250,
  toastEnter: 350,
  toastExit: 250,
  tooltipDelay: 80,
  tooltipEnter: 150,

  swapText: 150,
  swapIcon: 250,
  slide: 250,
  collapse: 250,

  listEnter: 250,
  listExit: 150,
  listCollapse: 200,
  stagger: 40,

  indicatorIn: 150,
  indicatorOut: 100,
  feedbackDelay: 300,
  feedbackMin: 500,
  shake: 280,
  spin: 800,
  pulse: 2000,

  ease: 'cubic-bezier(0.22, 1, 0.36, 1)',
  easeCurve: [0.22, 1, 0.36, 1] as readonly [number, number, number, number],
  easeExit: 'cubic-bezier(0.22, 1, 0.36, 1)',
  easePop: 'cubic-bezier(0.34, 1.36, 0.64, 1)',
  easePopCurve: [0.34, 1.36, 0.64, 1] as readonly [number, number, number, number],
  easeOut: 'ease-out',
  easeSwap: 'ease-in-out',
  easeDrawer: 'cubic-bezier(0.32, 0.72, 0, 1)',

  distanceEnter: 4,
  scaleModal: 0.96,
  scaleDropdownIn: 0.97,
  scaleDropdownOut: 0.99,
  scaleTooltip: 0.98,

  // Legacy iOS aliases kept for existing screen animations.
  fast: 150,
  normal: 220,
  skeletonPulse: 2000,
  spring: { stiffness: 380, damping: 32 },
} as const;
