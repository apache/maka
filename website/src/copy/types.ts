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

export type Locale = 'en' | 'zh-CN';

// One shape for both languages, so a section, claim or link added to one
// page cannot be forgotten on the other: the type checker refuses it.
export interface Copy {
  locale: Locale;
  langLabel: string;
  siteName: string;
  positioning: string;
  theme: { toDark: string; toLight: string };
  // The social preview's alt text, describing the hero product showcase.
  sceneAlt: string;
  nav: {
    features: string;
    downloads: string;
    community: string;
    security: string;
    asf: string;
    getMaka: string;
    menu: string;
  };
  hero: {
    eyebrow: string;
    headline: [string, string];
    lede: string;
    download: string;
    github: string;
    fine: string;
    platforms: string[];
    stageCaption: string;
    demoTabsLabel: string;
    demoLiveBadge: string;
    demoPrevLabel: string;
    demoNextLabel: string;
    demos: Array<{
      id:
        | 'baka'
        | 'terminal'
        | 'theme'
        | 'stage'
        | 'genui'
        | 'notes'
        | 'automation'
        | 'compaction'
        | 'detach';
      number: string;
      label: string;
      tagline: string;
      caption: string;
      duration: string;
      video: string;
      poster: string;
      ariaLabel: string;
    }>;
  };
  workspace: {
    eyebrow: string;
    h2: string;
    lede: string;
    baka: {
      eyebrow: string;
      h3: string;
      p: string;
      highlights: Array<{ title: string; detail: string }>;
      cardHeader: string;
      cardBadge: string;
      cardTitle: string;
      cardBody: string;
      cardActions: [string, string];
      channelsLabel: string;
      channels: string[];
      watchDemo: string;
    };
    stage: {
      eyebrow: string;
      h3: string;
      p: string;
      formats: Array<{ name: string; detail: string }>;
      quoteCalloutLabel: string;
      quotes: string[];
      quoteAction: string;
      watchDemo: string;
    };
    daily: {
      eyebrow: string;
      h3: string;
      p: string;
      notesTitle: string;
      notesBody: string;
      notesTags: string[];
      launcherTitle: string;
      launcherBody: string;
      launcherTags: string[];
      watchNotesDemo: string;
    };
  };
  beyond: {
    eyebrow: string;
    h2: string;
    lede: string;
    nativeUi: {
      eyebrow: string;
      h3: string;
      p: string;
      themePrompt: string;
      themeBadge: string;
      applyLabel: string;
      presets: Array<{ name: string; bg: string; fg: string; accent: string }>;
      diffStatus: string;
      tags: string[];
      watchThemeDemo: string;
      watchGenUiDemo: string;
      watchSettingsDemo: string;
    };
    longRun: {
      eyebrow: string;
      h3: string;
      p: string;
      handoffLabel: string;
      handoffSteps: Array<{ title: string; detail: string }>;
      autoLabel: string;
      autoFlow: string[];
      status: string;
      watchCompactionDemo: string;
      watchAutomationDemo: string;
    };
    openCollab: {
      eyebrow: string;
      h3: string;
      p: string;
      highlights: Array<{ title: string; detail: string }>;
      imageAlt: string;
      importStripLabel: string;
      importSources: string[];
    };
    infra: {
      eyebrow: string;
      h3: string;
      p: string;
      surfaces: {
        title: string;
        body: string;
        items: string[];
      };
      security: {
        title: string;
        body: string;
        items: string[];
      };
      strip: string[];
      watchTerminalDemo: string;
      watchDetachDemo: string;
    };
  };
  get: {
    h2: string;
    p: string;
    installers: { title: string; body: string; note: string };
    cli: { title: string; body: string; note: string };
    releases: { title: string; body: string; note: string };
  };
  footer: {
    foundation: string;
    incubator: string;
    conduct: string;
    license: string;
    events: string;
    privacy: string;
    security: string;
    sponsorship: string;
    thanks: string;
    disclaimer: string;
    trademark: string;
  };
  downloads: {
    title: string;
    lede: string;
    onThisPage: string;
    copy: string;
    copied: string;
    status: {
      h3: string;
      release: { label: string };
      installers: { label: string; value: string; note: string };
      nightly: { label: string; value: string; note: string };
    };
    releases: {
      h2: string;
      badge: string;
      p: string;
      checksum: string;
      signature: string;
      archiveNote: string;
    };
    verify: { h2: string; p: string; keys: string; signature: string; checksum: string };
    convenience: {
      h2: string;
      note: string;
      p: string;
      macos: { title: string; detail: string; action: string };
      windows: { title: string; detail: string; action: string };
      linux: { title: string; detail: string; x64: string; arm64: string };
      cli: { title: string; detail: string; commandLabel: string };
      nightly: { title: string; detail: string; action: string };
    };
  };
  browserConnectorPrivacy: {
    title: string;
    lede: string;
    onThisPage: string;
    meta: {
      h3: string;
      extension: { label: string; value: string };
      itemId: { label: string; value: string };
      updated: { label: string; value: string };
    };
    overview: { h2: string; paragraphs: string[] };
    data: { h2: string; intro: string; items: string[] };
    flow: { h2: string; paragraphs: string[] };
    permissions: { h2: string; intro: string; items: Array<{ name: string; purpose: string }> };
    limitedUse: {
      h2: string;
      introBefore: string;
      policyLinkLabel: string;
      introAfter: string;
      items: string[];
    };
    control: { h2: string; paragraphs: string[] };
    contact: {
      h2: string;
      pBefore: string;
      devListLabel: string;
      pMid: string;
      issuesLabel: string;
      pAfter: string;
      asfBefore: string;
      asfLinkLabel: string;
      asfAfter: string;
    };
  };
}
