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

import type {
  UiContext,
  UiOverlays,
  UiResolvedTheme,
  UiSharedContext,
  UiToolkit,
} from '@maka-agent/plugin-sdk';

export function verifyUiRuntimeContract(context: UiContext): void {
  const ui: UiToolkit | undefined = context.ui;
  if (!ui) return;

  const resolved: UiResolvedTheme | undefined = ui.theme.resolved?.();
  if (resolved) {
    const _appearance: 'light' | 'dark' = resolved.appearance;
    const _elevation: 'flat' | 'lifted' | 'own' = resolved.geometry.elevation;
    const _modalBg: string = resolved.surfaces.modal.background;
    const _lookBase: string = resolved.look.base;
    const _overlayEnter: number = resolved.motion.overlayEnter;
    const _dotSize: number = resolved.geometry.statusDots.accent.size;
    const _bodySize: number = resolved.typography.fontSizes.body;
    const _scaledBody: number = resolved.typography.scaledFontSizes.body;
    const _nshTheme = resolved.nshTheme;
    void [
      _appearance,
      _elevation,
      _modalBg,
      _lookBase,
      _overlayEnter,
      _dotSize,
      _bodySize,
      _scaledBody,
      _nshTheme,
    ];
  }

  void ui.icon('globe', { size: 14, color: () => '#000000', filled: true });
  void ui.icon('globe', { size: 16, color: '#ffffff', filled: false });

  const overlays: UiOverlays | undefined = ui.overlays;
  overlays?.toast({ tone: 'info', message: 'Saved' });
  const _modalOpen: boolean | undefined = overlays?.hasOpenModal?.();
  const releaseModal = overlays?.trackModalSurface?.();
  releaseModal?.();
  const releaseHover = overlays?.holdHoverSidebar?.();
  releaseHover?.();

  const shared: UiSharedContext | undefined = ui.shared;
  const _locale: string | undefined = shared?.locale?.();
  const _rtl: boolean | undefined = shared?.isRtl?.();
  const _touch: boolean | undefined = shared?.isTouchIdiom?.();
  void [_modalOpen, _locale, _rtl, _touch];
}
