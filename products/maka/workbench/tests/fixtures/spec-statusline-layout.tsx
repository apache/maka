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

import { mount, Scroll, View } from 'nsh';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { SpecView } from '../../app/SpecView';
import { useResolvedTheme } from '@maka-agent/ui';

installWorkbenchLocaleCatalog();

const zhTwoColSpec = JSON.stringify({
  root: 'grid',
  elements: {
    grid: {
      type: 'Grid',
      props: { columns: 2, gap: 'md' },
      children: ['left-card', 'right-card'],
    },
    'left-card': {
      type: 'Card',
      props: { title: '发布与收尾' },
      children: ['sl-dive', 'sl-auto'],
    },
    'sl-dive': {
      type: 'StatusLine',
      props: {
        label: 'Maka Dive 原生插件',
        status: 'success',
        detail: '已过 Helium 安全复审并挂进本机 Launchpad（rev 679，默认安全 Guide 态）',
      },
      children: [],
    },
    'sl-auto': {
      type: 'StatusLine',
      props: {
        label: '2. 其余全自动',
        status: 'success',
        detail: '#8680 与快捷终端 PR 后台都在自动收尾，不用你盯',
      },
      children: [],
    },
    'right-card': {
      type: 'Card',
      props: { title: '门禁与环境' },
      children: ['sl-ci', 'sl-wt'],
    },
    'sl-ci': {
      type: 'StatusLine',
      props: {
        label: 'CI 门禁状态',
        status: 'success',
        detail: '全部通过',
      },
      children: [],
    },
    'sl-wt': {
      type: 'StatusLine',
      props: {
        label: '工作区检查',
        status: 'info',
        detail: '干净无冲突',
      },
      children: [],
    },
  },
});

const enTwoColSpec = JSON.stringify({
  root: 'grid',
  elements: {
    grid: {
      type: 'Grid',
      props: { columns: 2, gap: 'md' },
      children: ['left-card', 'right-card'],
    },
    'left-card': {
      type: 'Card',
      props: { title: 'Release & Rollout' },
      children: ['sl-dive-en', 'sl-auto-en'],
    },
    'sl-dive-en': {
      type: 'StatusLine',
      props: {
        label: 'Maka Dive Plugin',
        status: 'success',
        detail:
          'Passed Helium security review and mounted in local Launchpad (rev 679, default safe Guide mode)',
      },
      children: [],
    },
    'sl-auto-en': {
      type: 'StatusLine',
      props: {
        label: '2. Rest Automated',
        status: 'success',
        detail: '#8680 and quick terminal PR are finishing automatically in background',
      },
      children: [],
    },
    'right-card': {
      type: 'Card',
      props: { title: 'Checks & Workspace' },
      children: ['sl-ci-en', 'sl-wt-en'],
    },
    'sl-ci-en': {
      type: 'StatusLine',
      props: {
        label: 'Build pipeline',
        status: 'success',
        detail: '142 passed',
      },
      children: [],
    },
    'sl-wt-en': {
      type: 'StatusLine',
      props: {
        label: 'Deploy gate',
        status: 'pending',
        detail: 'Ready',
      },
      children: [],
    },
  },
});

const wideSingleLineSpec = JSON.stringify({
  root: 'wide-card',
  elements: {
    'wide-card': {
      type: 'Card',
      props: { title: 'Compact Single-Line & Long Label' },
      children: ['sl-short', 'sl-long-label'],
    },
    'sl-short': {
      type: 'StatusLine',
      props: {
        label: 'API Gateway',
        status: 'success',
        detail: 'Healthy · 12ms',
      },
      children: [],
    },
    'sl-long-label': {
      type: 'StatusLine',
      props: {
        label:
          'Automated end-to-end verification pipeline with multi-region canary checks and rollback guard',
        status: 'warning',
        detail: 'Waiting for approval',
      },
      children: [],
    },
  },
});

mount(() => (
  <Scroll style={{ flex: 1, width: '100%', backgroundColor: useResolvedTheme().colors.background }}>
    <View
      testID="spec-statusline-root"
      style={{
        width: '100%',
        padding: 20,
        gap: 16,
        backgroundColor: useResolvedTheme().colors.background,
      }}
    >
      <View testID="narrow-zh" style={{ width: 640 }}>
        <SpecView source={() => zhTwoColSpec} streaming={() => false} />
      </View>
      <View testID="narrow-en" style={{ width: 640 }}>
        <SpecView source={() => enTwoColSpec} streaming={() => false} />
      </View>
      <View testID="wide-single" style={{ width: 640 }}>
        <SpecView source={() => wideSingleLineSpec} streaming={() => false} />
      </View>
    </View>
  </Scroll>
));
