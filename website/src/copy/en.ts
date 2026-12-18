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

import type { Copy } from './types';

export const incubatorDisclaimer =
  'Apache Maka is an effort undergoing incubation at The Apache Software Foundation (ASF), sponsored by the Apache Incubator PMC. Incubation is required of all newly accepted projects until a further review indicates that the infrastructure, communications, and decision making process have stabilized in a manner consistent with other successful ASF projects. While incubation status is not necessarily a reflection of the completeness or stability of the code, it does indicate that the project has yet to be fully endorsed by the ASF.';

export const en: Copy = {
  locale: 'en',
  langLabel: 'EN',
  siteName: 'Apache Maka (Incubating)',
  positioning:
    'Apache Maka (Incubating) is a local-first, native AI agent workspace powered by one Rust + NSH engine across desktop (zero Electron), iOS, terminal, and Web.',
  theme: {
    toDark: 'Switch to dark mode',
    toLight: 'Switch to light mode',
  },
  sceneAlt:
    'Dark-mode screenshot of the native Apache Maka desktop workbench showing project conversations, live tool execution results, a latency benchmark table, and model controls.',
  nav: {
    features: 'Features',
    downloads: 'Downloads',
    community: 'Community',
    security: 'Security',
    asf: 'ASF',
    getMaka: 'Download',
    menu: 'Menu',
  },
  hero: {
    eyebrow: 'Apache Incubator Podling · Local-First · Zero Electron',
    headline: ['The native AI agent workspace ', 'built to run everywhere.'],
    lede: 'One local-first Rust + NSH engine powering native macOS, Windows, and Linux desktops, iOS, terminal graphics, and self-hosted Web — with zero Electron overhead.',
    download: 'Download Maka',
    github: 'GitHub',
    fine: 'Apache-2.0 Open Source · Official signed source releases & native convenience builds',
    workbenchAlt:
      'Apache Maka native dark desktop workbench displaying project sidebar, an active agent session with tool execution and a latency comparison table, and the model composer.',
    platforms: ['macOS', 'Windows', 'Linux', 'iOS', 'Terminal GUI', 'Self-Hosted Web'],
    stageCaption: 'Captured live from the native macOS desktop shell (zero Electron)',
  },
  capabilities: {
    eyebrow: 'Product',
    h2: 'Designed for real work, not chat tabs.',
    lede: 'Maka brings persistent agents, multi-agent rooms, mobile IM channels, and your daily workspace together in one fast, local-first native app.',
    native: {
      eyebrow: '01 · Native Everywhere',
      h3: 'Zero Electron. Every screen stays in sync.',
      p: 'A single native Rust + NSH engine drives desktop apps on macOS, Windows, and Linux alongside iOS, a graphical terminal workbench, and self-hosted Web. Close the window anytime — background runs finish uninterrupted.',
      surfaces: [
        { name: 'macOS Desktop', detail: 'Native Metal UI' },
        { name: 'Windows & Linux', detail: 'Native GPU shell' },
        { name: 'iOS App', detail: 'On-the-go control' },
        { name: 'Terminal Workbench', detail: 'Graphical & TUI' },
        { name: 'Self-Hosted Web', detail: 'Browser access' },
        { name: 'Background Host', detail: 'Always-on runs' },
      ],
      status: 'Close the window — in-flight agents keep running in the background.',
    },
    bot: {
      eyebrow: '02 · Personal Bot & 6 IM Channels',
      h3: 'Your always-on Maka Bot, reachable from any phone.',
      p: 'Delegate long-running Goals, recurring schedules, and proactive discoveries to Maka Bot. Approvals and highlights land in your Needs You queue and sync across six messaging apps.',
      channels: ['WeChat', 'Feishu', 'DingTalk', 'Slack', 'Discord', 'Telegram'],
      pillars: ['Needs You Queue', 'Proactive Discovery', 'Long-Running Goals', 'Scheduled Tasks'],
    },
    rooms: {
      eyebrow: '03 · Rooms & Parallel Workers',
      h3: 'Collaborate in Rooms. Dispatch isolated workers in parallel.',
      p: 'Bring people and specialized agents into shared Rooms with @mentions, replies, and pins — or fan out parallel workers in isolated Git worktrees with reusable Roles.',
      highlights: [
        {
          title: 'Multi-party Rooms',
          detail: 'Coordinate humans and multiple agents in one shared thread with @mentions, quotes, and pins.',
        },
        {
          title: 'Isolated Git Worktrees',
          detail: 'Spin up parallel coding workers on separate branches without dirtying your working tree.',
        },
        {
          title: 'Reusable Agent Roles',
          detail: 'Pin model, tools, and boundaries once — invoke reviewers, researchers, or builders on demand.',
        },
      ],
      imageAlt:
        'Apache Maka desktop workbench displaying the Parallel worktree audit session with three active subagents listed in the top dropdown.',
    },
    ecosystem: {
      eyebrow: '04 · Any Model, Any Coding Agent, Real Action',
      h3: 'Open ecosystem with real-world hands and OS sandboxing.',
      p: 'Connect 70+ model providers, orchestrate Claude Code, Codex, and Antigravity natively, plug in MCP servers or bidirectional ACP agents, and let agents operate your browser or macOS desktop inside OS-level sandboxes.',
      groups: [
        { label: 'Models & Agents', items: ['70+ Model Providers', 'Claude Code', 'Codex', 'Antigravity'] },
        { label: 'Protocols', items: ['MCP Servers', 'Bidirectional ACP'] },
        { label: 'Real Action & Safety', items: ['Browser Connector', 'macOS Desktop CUA', 'OS-Level Sandbox'] },
      ],
    },
    workspace: {
      eyebrow: '05 · Daily Workspace & Multi-Machine Fleet',
      h3: 'Everything you need beside the conversation.',
      p: 'Write in built-in Notes, trigger Quick Tools, interact with Generative UI cards, personalize with 12 languages and 40+ icon themes, and link multiple computers into one unified Fleet.',
      stats: [
        { value: '12', label: 'Languages' },
        { value: '40+', label: 'Icon themes' },
        { value: '70+', label: 'Model providers' },
      ],
      tags: ['Built-in Notes', 'Quick Tools', 'Generative UI', 'Multi-Machine Fleet'],
    },
  },
  get: {
    h2: 'Start using Apache Maka',
    p: 'Pick the path that fits you best — signed official Apache source releases and native convenience installers are kept clearly separated.',
    installers: {
      title: 'Desktop & Mobile Installers',
      body: 'Ready-to-run macOS .dmg, Windows installer, Linux archives, and iOS Nightly .ipa.',
      note: 'Convenience builds · Not ASF release',
    },
    cli: {
      title: 'CLI & Terminal Workbench',
      body: 'Install globally via npm i -g @maka-agent/cli for terminal workflows and headless runs.',
      note: 'Preview · Not ASF release',
    },
    releases: {
      title: 'Official Apache Releases',
      body: 'Download the signed source release from ASF mirrors and verify with KEYS and SHA-512.',
      note: 'KEYS · SHA-512 · .asc',
    },
  },
  footer: {
    foundation: 'Foundation',
    incubator: 'Incubator',
    conduct: 'Code of Conduct',
    license: 'License',
    events: 'Events',
    privacy: 'Privacy',
    security: 'Security',
    sponsorship: 'Sponsorship',
    thanks: 'Thanks',
    disclaimer: incubatorDisclaimer,
    trademark:
      'Copyright © 2026 The Apache Software Foundation, licensed under the Apache License, Version 2.0. Apache Maka, Apache Incubator, Apache and the Apache feather logo are trademarks of The Apache Software Foundation.',
  },
  downloads: {
    title: 'Downloads',
    lede: 'The signed source archive is the official Apache Software Foundation release. Desktop installers, CLI packages, and nightlies below are convenience builds and clearly marked as such.',
    onThisPage: 'On this page',
    copy: 'Copy',
    copied: 'Copied',
    status: {
      h3: 'Current availability',
      release: { label: 'Official ASF Release' },
      installers: {
        label: 'Desktop Installers',
        value: 'macOS (.dmg), Windows (.exe), and Linux (.tar.gz) for 0.3.0.',
        note: 'Convenience build',
      },
      nightly: {
        label: 'CLI & Nightly (incl. iOS)',
        value: 'npm i -g @maka-agent/cli and latest desktop + iOS .ipa builds.',
        note: 'Preview',
      },
    },
    releases: {
      h2: 'Official Apache source releases',
      badge: 'Official ASF Release',
      p: 'The signed source tarball is the official Apache Maka (Incubating) release. Download the archive through the ASF mirror selector and verify its checksum and PGP signature directly from downloads.apache.org.',
      checksum: 'SHA-512',
      signature: 'Signature',
      archiveNote: 'Earlier releases are archived at',
    },
    verify: {
      h2: 'Verify the release',
      p: 'Always verify the PGP signature and SHA-512 checksum against the official ASF distribution directory before using a release archive.',
      keys: 'Step 1: Import release signing keys',
      signature: 'Step 2: Verify the PGP signature',
      checksum: 'Step 3: Check the SHA-512 checksum',
    },
    convenience: {
      h2: 'Convenience builds (Desktop, CLI & Nightly)',
      note: 'Convenience builds — not official ASF releases',
      p: 'Prebuilt desktop installers, the global CLI package, and nightly snapshots (including iOS) are provided as convenience binaries for fast setup. They are not official Apache Software Foundation releases.',
      macos: {
        title: 'macOS (Apple Silicon)',
        detail: 'Native Metal desktop app (.dmg) for macOS arm64.',
        action: 'Download Maka-0.3.0-macos-arm64.dmg',
      },
      windows: {
        title: 'Windows (x64)',
        detail: 'Native desktop installer (-setup.exe) for Windows x64.',
        action: 'Download Maka-0.3.0-windows-x64-setup.exe',
      },
      linux: {
        title: 'Linux (x64 & arm64)',
        detail: 'Prebuilt native desktop & CLI tarballs for modern Linux.',
        x64: 'Linux x64 (.tar.gz)',
        arm64: 'Linux arm64 (.tar.gz)',
      },
      cli: {
        title: 'CLI & Terminal Workbench',
        detail: 'Global npm package that launches the native Rust CLI and graphical terminal workbench.',
        commandLabel: 'Install Maka CLI globally',
      },
      nightly: {
        title: 'Nightly builds (Desktop & iOS .ipa)',
        detail: 'Latest automated builds from main, including Maka-nightly-ios-arm64.ipa alongside desktop updates.',
        action: 'View Nightly releases on GitHub',
      },
    },
  },
  browserConnectorPrivacy: {
    title: 'Maka Browser Connector Privacy Policy',
    lede: 'How the Maka Browser Connector Chrome extension handles browser data locally with Apache Maka (Incubating).',
    onThisPage: 'On this page',
    meta: {
      h3: 'Scope',
      extension: { label: 'Extension', value: 'Maka Browser Connector' },
      itemId: { label: 'Chrome Web Store ID', value: 'hpmobaogfkdhjgnhgollmjijdopkepni' },
      updated: { label: 'Last updated', value: '2026-12-17' },
    },
    overview: {
      h2: 'Overview',
      paragraphs: [
        'This privacy policy applies specifically to the Maka Browser Connector browser extension (Chrome Web Store ID: hpmobaogfkdhjgnhgollmjijdopkepni), distributed for use with Apache Maka (Incubating).',
        'Maka Browser Connector acts solely as a local transport bridge between your Chromium-based browser and the Apache Maka desktop or CLI runtime installed on the same machine. The extension itself does not operate any cloud backend, account system, analytics, or telemetry service.',
      ],
    },
    data: {
      h2: 'Data the extension accesses',
      intro:
        'Only while the extension is enabled and connected to a local Apache Maka runtime via Chrome Native Messaging, the extension accesses the following browser data:',
      items: [
        'Open tab metadata (tab IDs, titles, URLs, active/pinned state, and tab group membership) when queried by your local Maka session, plus tab-removal events while connected so Maka can keep attached tab state accurate.',
        'Web page content of tabs explicitly attached by Maka, including visible DOM/accessibility structure, viewport screenshots, script evaluation results, and browser interaction events required to observe and control the page.',
        'Browser download metadata (download ID, URL, final URL, local file path, MIME type, state, error, byte counts, and timestamps) both when queried and via browser download lifecycle events while connected, so Maka can track and locate completed downloads.',
      ],
    },
    flow: {
      h2: 'Local-only processing and storage',
      paragraphs: [
        'All data accessed by Maka Browser Connector is transmitted exclusively over Chrome Native Messaging (host name: org.apache.maka.browser_connector) to the Apache Maka process running locally on your computer.',
        'The extension makes no external HTTP, WebSocket, or third-party network requests, contains no advertising or analytics SDKs, and does not send, log, or store your browsing data on servers controlled by the developers or any third party.',
        'If you configure your local Apache Maka application to connect to an external AI model provider, any data sent to that provider is governed by your local Maka settings, permissions, and that provider’s own terms — not transmitted by this extension.',
      ],
    },
    permissions: {
      h2: 'Why each permission is requested',
      intro: 'Maka Browser Connector requests only the browser permissions required for local automation:',
      items: [
        {
          name: 'nativeMessaging',
          purpose: 'Connects directly to the locally installed Apache Maka executable (org.apache.maka.browser_connector).',
        },
        {
          name: 'tabs',
          purpose: 'Lists open tabs, opens or switches tabs, and attaches to user-selected tabs.',
        },
        {
          name: 'tabGroups',
          purpose: 'Organizes tabs opened or controlled by Maka into a clearly labeled tab group.',
        },
        {
          name: 'debugger',
          purpose: 'Uses the Chrome DevTools Protocol (CDP) on attached tabs to capture screenshots, read visible DOM structure, and dispatch user-requested input.',
        },
        {
          name: 'downloads',
          purpose: 'Queries browser downloads and forwards download lifecycle events over the active local Native Messaging connection so Maka can locate completed files on disk.',
        },
      ],
    },
    limitedUse: {
      h2: 'Data sharing and Chrome Web Store Limited Use',
      introBefore:
        'The use of information received from browser APIs by Maka Browser Connector adheres to the ',
      policyLinkLabel: 'Chrome Web Store User Data Policy',
      introAfter: ', including the Limited Use requirements:',
      items: [
        'We do not sell user data to anyone.',
        'We do not transfer or disclose user data to third parties, data brokers, or advertising platforms.',
        'We do not use user data for targeted advertising, user profiling, creditworthiness checks, or any purpose unrelated to the extension’s single purpose of local browser automation with Apache Maka.',
      ],
    },
    control: {
      h2: 'Retention and user control',
      paragraphs: [
        'Maka Browser Connector holds active tab attachment state only in browser memory while a connection is active. It does not maintain a remote database or persistent browsing history.',
        'You can click Cancel on Chrome’s debugging banner to detach an active tab immediately, or disable/uninstall the extension in Chrome (or exit your local Apache Maka process) at any time to stop all access.',
      ],
    },
    contact: {
      h2: 'Contact and Apache Software Foundation policy',
      pBefore: 'Questions or privacy requests regarding Maka Browser Connector can be raised on the ',
      devListLabel: 'Apache Maka dev mailing list (dev@maka.apache.org)',
      pMid: ' or via ',
      issuesLabel: 'GitHub Issues',
      pAfter: '.',
      asfBefore: 'For general Apache Software Foundation website privacy practices, see the ',
      asfLinkLabel: 'ASF Public Privacy Policy',
      asfAfter: '.',
    },
  },
};
