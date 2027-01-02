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
  'muted-foreground': 'rgba(60, 60, 67, 0.78)',
  'tertiary-foreground': 'rgba(60, 60, 67, 0.73)',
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
  'quote-inset': 'rgba(26, 106, 168, 0.065)',
  success: '#1B7A34',
  'success-tint': 'rgba(52, 199, 89, 0.13)',
  warning: '#9A5700',
  'warning-foreground': '#805100',
  'warning-ink': '#8A5100',
  'warning-tint': 'rgba(255, 149, 0, 0.13)',
  'destructive-fill': '#C72F29',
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

export function themeColors(mode: 'glass' | 'solid' | 'contrast') {
  const solid = mode !== 'glass';
  const contrast = mode === 'contrast';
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

  return {
    cssVars: {
      light: {
        ...light,
        ...viewer,
        ...(solid && {
          'glass-bg': light.background,
          'glass-border': light.separator,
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
        'tertiary-foreground': 'rgba(235, 235, 245, 0.56)',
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
        'quote-inset': 'rgba(255, 255, 255, 0.055)',
        success: '#30D158',
        'success-tint': 'rgba(48, 209, 88, 0.18)',
        warning: '#FF9F0A',
        'warning-foreground': '#FFC467',
        'warning-ink': '#FFB647',
        'warning-tint': 'rgba(255, 159, 10, 0.18)',
        'destructive-fill': '#C72F29',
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
  };
}
