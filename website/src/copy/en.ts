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
    'Apache Maka (Incubating) is a high-performance agent workspace that keeps a complete record of everything it did.',
  theme: {
    toDark: 'Switch to dark mode',
    toLight: 'Switch to light mode',
  },
  sceneAlt:
    'One turn of RuntimeEvents: the model speaks, runs a command, asks permission, you approve, it gets the result, edits a file, the turn ends.',
  nav: {
    docs: 'Docs',
    downloads: 'Downloads',
    community: 'Community',
    security: 'Security',
    asf: 'ASF',
    getMaka: 'Get Maka',
    menu: 'Menu',
  },
  hero: {
    headline: [
      'A high-performance agent workspace that ',
      'keeps a complete record',
      ' of everything it did.',
    ],
    lede: 'A native Rust CLI and TUI, with public plugin capabilities and recoverable records of model interactions and tool effects.',
    nightly: 'CLI distribution',
    source: 'Build from source',
    fine: 'Native previews are not ASF releases',
    architecture: 'Read the architecture',
  },
  scene: {
    events: [
      {
        tone: 'mut',
        name: 'Text',
        label: 'Model says',
        detail: '"I\'ll rerun the failing test."',
      },
      {
        tone: '',
        name: 'FunctionCall',
        label: 'Runs a command',
        detail: 'Shell · just test',
      },
      {
        tone: 'warn',
        name: 'permissionRequest',
        label: 'Asks permission',
        detail: 'leaves the sandbox',
      },
      {
        tone: 'ok',
        name: 'permissionDecision',
        label: 'You approve',
        detail: 'written to the log',
      },
      {
        tone: '',
        name: 'FunctionResponse',
        label: 'Gets the result',
        detail: 'exit 1 · pruned, kept',
      },
      {
        tone: 'dim',
        name: 'FunctionCall',
        label: 'Edits a file',
        detail: 'resume.rs',
      },
      {
        tone: 'dim ok',
        name: 'endInvocation',
        label: 'Turn ends',
        detail: 'run completed',
      },
    ],
    highWater: 'confirmed up to here',
    caption: 'one turn · seven RuntimeEvents · append-only',
    formula: 'State(t) = Project(Log[0…t])',
  },
  host: {
    h3: 'One Runtime Host',
    p: 'The CLI, TUI and plugins share one execution and permission boundary.',
    more: 'How the host works',
    clients: ['CLI / TUI', 'Plugins'],
    core: 'Runtime Host',
    coreSmall: 'owns execution',
  },
  log: {
    h3: 'The log is the runtime',
    p: 'Every message, tool call, permission decision and termination is an append-only RuntimeEvent. The UI, the next prompt and crash recovery are projections of that log, never the only copy.',
    more: 'Log Is the Runtime',
  },
  get: {
    h3: 'Get Maka',
    p: 'Three paths, kept separate on purpose.',
    nightly: {
      title: 'Native CLI distribution',
      body: 'A thin npm launcher selects the matching Rust executable.',
      note: 'Preview',
    },
    source: {
      title: 'Build from source',
      body: 'Clone the repository, then run just setup and just run.',
      note: 'APACHE-2.0',
    },
    releases: {
      title: 'Apache Releases',
      body: 'The signed source archive is the Apache release; installers are convenience artifacts.',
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
    lede: 'The signed source archive is the release. Everything else on this page is a convenience build, and says so.',
    onThisPage: 'On this page',
    copy: 'Copy',
    copied: 'Copied',
    status: {
      h3: 'Current status',
      release: {
        label: 'Latest release',
      },
      nightly: {
        label: 'Native CLI',
        value: 'Source-bound platform packages',
        note: 'Preview',
      },
      source: {
        label: 'Source',
        value: 'apache/maka on GitHub, Apache License 2.0.',
        note: 'APACHE-2.0',
      },
    },
    releases: {
      h2: 'Apache releases',
      p: 'The signed source archive is the Apache release. The archive link uses the ASF download service; download the checksum and signature from the ASF distribution directory.',
      checksum: 'SHA-512',
      signature: 'signature',
      archiveNote: 'Older releases are archived at',
    },
    verify: {
      h2: 'Verify a release',
      p: 'The commands below verify the latest release. For an older release, change the version in the paths.',
      keys: 'Step 1: Import the release managers’ keys',
      signature: 'Step 2: Check the signature',
      checksum: 'Step 3: Check the checksum',
    },
    nightly: {
      h2: 'Native CLI distribution',
      note: 'Preview software, not an ASF release',
      p: 'The Rust CLI is distributed as exact-version native platform packages. The npm launcher only selects and runs the executable; see the CLI distribution documentation for building and publishing.',
      windows: 'macOS arm64, Linux x64 (glibc), Windows x64.',
    },
    source: {
      h2: 'Build from source',
      prerequisites: [
        'Rust stable, Node.js 26, npm 12.2.1 and just.',
        'macOS needs Xcode Command Line Tools; Linux Computer Use needs the X11 development libraries.',
      ],
      clone: 'Step 1: Clone the repository',
      build: 'Step 2: Install and build every workspace',
      after: 'The contribution guide covers builds, validation and plugin development.',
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
  features: {
    h2: 'One native runtime',
    p: 'Execution, permissions and durable state belong to one Rust Runtime Host.',
  },
};
