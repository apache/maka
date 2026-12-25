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

import { token } from 'nsh';
import { hasLiquidGlass } from 'nsh/mobile';
import { increaseContrast, solidSurfaces, spacing } from '../theme/tokens';

export const useLiquidGlass = () => hasLiquidGlass && !solidSurfaces();

export function glassSurfaceStyle(radius: number, options?: { interactive?: boolean }) {
  const shape = { borderRadius: radius, borderCurve: 'continuous' as const };
  if (useLiquidGlass()) {
    return {
      ...shape,
      glassEffect: options?.interactive ? ('regular interactive' as const) : ('regular' as const),
    };
  }
  return {
    ...shape,
    backgroundColor: token('glass-bg'),
    borderColor: token('glass-border'),
    borderWidth: increaseContrast() ? 1 : spacing.hairline,
    backdropFilter: solidSurfaces() ? undefined : 'blur(20px)',
  };
}

// Buttons inside a shared, non-interactive glass surface still need feedback.
export function glassContentPressStyle() {
  return useLiquidGlass() ? { opacity: 0.65 } : { backgroundColor: token('glass-pressed-bg') };
}
