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

import { tr } from '../locale';
import { token } from 'nsh';
import {
  renderAreaChart,
  renderBarChart,
  renderHeatmap,
  renderLineChart,
  renderPieChart,
  renderScatterChart,
  renderSparkline,
  type ChartTheme,
} from '../../../workbench/app/spec/charts';
import type { SpecComponentRegistry } from '../../../workbench/app/spec/runtime';
import { spacing, type } from '../theme/tokens';

const colors: ChartTheme['colors'] = {
  get accent() {
    return token('primary');
  },
  get success() {
    return token('success');
  },
  get warning() {
    return token('warning');
  },
  get danger() {
    return token('destructive');
  },
  get muted() {
    return token('muted-foreground');
  },
  get secondary() {
    return token('muted-foreground');
  },
  get text() {
    return token('foreground');
  },
  get line() {
    return token('separator');
  },
  get cardRaised() {
    return token('surface-muted');
  },
};

const theme: ChartTheme = {
  colors,
  palette: () => [
    colors.accent,
    token('teal'),
    token('purple'),
    colors.warning,
    colors.danger,
    token('indigo'),
  ],
  frameStyle: () => ({
    backgroundColor: token('inline-card'),
    borderRadius: spacing.groupRadius,
    borderWidth: spacing.hairline,
    borderColor: token('separator'),
  }),
  captionTextStyle: type.caption,
  secondaryTextStyle: type.subheadlineMedium,
  captionSize: type.caption.fontSize,
  titleWeight: type.subheadlineMedium.fontWeight,
  tr,
};

export const charts = {
  LineChart: (ctx) => renderLineChart(ctx, theme),
  AreaChart: (ctx) => renderAreaChart(ctx, theme),
  BarChart: (ctx) => renderBarChart(ctx, theme),
  PieChart: (ctx) => renderPieChart(ctx, theme),
  ScatterChart: (ctx) => renderScatterChart(ctx, theme),
  Heatmap: (ctx) => renderHeatmap(ctx, theme),
  Sparkline: (ctx) => renderSparkline(ctx, theme),
} satisfies SpecComponentRegistry;
