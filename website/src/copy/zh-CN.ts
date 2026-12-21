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

import { incubatorDisclaimer } from './en';
import type { Copy } from './types';

export const zhCN: Copy = {
  locale: 'zh-CN',
  langLabel: '中文',
  siteName: 'Apache Maka (Incubating)',
  positioning:
    'Apache Maka (Incubating) 是一个本地优先的原生 AI Agent 工作台，一套 Rust + NSH 引擎驱动桌面端（零 Electron）、iOS、终端与 Web。',
  theme: {
    toDark: '切换到深色模式',
    toLight: '切换到浅色模式',
  },
  sceneAlt:
    'Apache Maka 原生桌面工作台暗色实机界面，展示左侧项目会话栏、真实工具执行结果、性能对比表格与底部模型控制台。',
  nav: {
    features: '核心能力',
    downloads: '下载',
    community: '社区',
    security: '安全',
    asf: 'ASF',
    getMaka: '获取 Maka',
    menu: '菜单',
  },
  hero: {
    eyebrow: 'Apache 孵化器项目 · 本地优先 · 零 Electron',
    headline: ['原生 AI Agent 工作台，', '全端就绪，随时接管。'],
    lede: '同一套本地优先 Rust + NSH 引擎，原生驱动 macOS、Windows、Linux 桌面端（零 Electron）、iOS、终端图形界面与自托管 Web。',
    download: '获取 Maka',
    github: 'GitHub',
    fine: 'Apache-2.0 开源协议 · 官方签名源码包与全平台原生便利安装包',
    workbenchAlt:
      'Apache Maka 原生桌面端暗色实机截图：左侧项目会话与 Maka Bot 导航，主区域展示带工具执行和延迟对比表的真实对话，底部集成模型切换栏。',
    platforms: ['macOS', 'Windows', 'Linux', 'iOS', '终端图形工作台', '自托管 Web'],
    stageCaption: '截取自原生 macOS 桌面工作台实机运行画面（零 Electron）',
  },
  capabilities: {
    eyebrow: '产品能力',
    h2: '为真实工作而生，不止于聊天窗口。',
    lede: '把常驻 Agent、多方协作房间、手机 IM 频道与日常工作台融为一体，本地运行、原生流畅、随时接续。',
    native: {
      eyebrow: '01 · 全端原生，零 Electron',
      h3: '一套原生引擎，覆盖你的每一块屏幕。',
      p: '原生 Rust + NSH 引擎同时驱动 macOS / Windows / Linux 桌面端、iOS、终端图形工作台与自托管 Web。关掉窗口，后台任务照常执行，重开瞬间接续。',
      surfaces: [
        { name: 'macOS 桌面端', detail: '原生 Metal 渲染' },
        { name: 'Windows / Linux', detail: '原生 GPU 壳' },
        { name: 'iOS 客户端', detail: '随时随地掌控' },
        { name: '终端工作台', detail: '像素图形 + TUI' },
        { name: '自托管 Web', detail: '浏览器直连' },
        { name: '后台常驻 Host', detail: '关窗不中断' },
      ],
      status: '关闭桌面窗口后，正在执行的 Agent 任务依然在后台持续完成。',
    },
    bot: {
      eyebrow: '02 · 个人 Bot 与 6 大 IM 频道',
      h3: '你的常驻 Maka Bot，手机上直接派活。',
      p: '把长期目标（Goals）、定时任务与主动巡检交给 Maka Bot。需要你拍板的事项汇总到「待你处理」队列，并无缝打通 6 大主流 IM 频道。',
      channels: ['微信', '飞书', '钉钉', 'Slack', 'Discord', 'Telegram'],
      pillars: ['待你处理队列', '主动发现', '长期 Goals', '定时自动化'],
    },
    rooms: {
      eyebrow: '03 · 多方协作 Rooms 与并行隔离 Worker',
      h3: '房间里群策群力，后台并行开干。',
      p: '在多方协作 Room 中让人与多个 Agent 通过 @ 提及、引用与置顶高效协同；复杂任务直接派发给隔离 Git Worktree 中的并行 Worker 与可复用 Roles。',
      highlights: [
        {
          title: '多方协作 Room',
          detail: '人 + 多 Agent 同屏协作，原生支持 @ 提及、消息引用、置顶与分工。',
        },
        {
          title: '并行隔离 Git Worktree',
          detail: '多个编码 Worker 在独立分支与工作树并发推进，互不干扰、不弄脏主工作区。',
        },
        {
          title: '可复用 Agent Roles',
          detail: '将模型、工具集与权限边界沉淀为角色模板，随时一键拉起评审、调研或执行助手。',
        },
      ],
      imageAlt:
        'Apache Maka 桌面工作台实机截图，展示 Parallel worktree audit 会话与顶部展开的 3 个并行子 Agent 列表。',
    },
    ecosystem: {
      eyebrow: '04 · 任意模型、任意编码 Agent、真实动手',
      h3: '开放生态，真正能操作电脑与浏览器。',
      p: '支持 70+ 模型 Provider，原生调度 Claude Code、Codex 与 Antigravity；全面兼容 MCP 与双向 ACP，具备浏览器连接器与 macOS 桌面操作能力，并由 OS 级沙箱守护边界。',
      groups: [
        { label: '模型与编码 Agent', items: ['70+ 模型 Provider', 'Claude Code', 'Codex', 'Antigravity'] },
        { label: '开放协议', items: ['MCP 工具生态', '双向 ACP 协议'] },
        { label: '真实执行与安全', items: ['Browser Connector', 'macOS 桌面控制', 'OS 级沙箱隔离'] },
      ],
    },
    workspace: {
      eyebrow: '05 · 内置日常工作台与多机互联 Fleet',
      h3: '对话之外，顺手搞定每一天的工作。',
      p: '内置 Notes 笔记、Quick Tools 快捷工具与 Generative UI 交互式卡片，支持 12 种界面语言与 40+ 图标主题，更能把多台电脑组成安全互联的 Fleet 协同运行。',
      stats: [
        { value: '12', label: '种语言' },
        { value: '40+', label: '图标主题' },
        { value: '70+', label: '模型 Provider' },
      ],
      tags: ['内置 Notes 笔记', 'Quick Tools', 'Generative UI', '多机互联 Fleet'],
    },
  },
  get: {
    h2: '开始使用 Apache Maka',
    p: '按需选择获取方式——带签名的正式 Apache 源码包与开箱即用的便利安装包始终清晰区分。',
    installers: {
      title: '桌面端与移动端安装包',
      body: '开箱即用的 macOS .dmg、Windows 安装程序、Linux 压缩包与 iOS Nightly .ipa。',
      note: '便利构建 · 非 ASF release',
    },
    cli: {
      title: 'CLI 与终端工作台',
      body: '通过 npm i -g @maka-agent/cli 一键安装，快速开启终端图形工作台与无头任务。',
      note: '预览包 · 非 ASF release',
    },
    releases: {
      title: '官方 Apache Releases',
      body: '从 ASF 镜像下载正式签名源码包，并通过 KEYS 与 SHA-512 校验完整性。',
      note: 'KEYS · SHA-512 · .asc',
    },
  },
  footer: {
    foundation: '基金会',
    incubator: '孵化器',
    conduct: '行为准则',
    license: '许可证',
    events: '活动',
    privacy: '隐私',
    security: '安全',
    sponsorship: '赞助',
    thanks: '致谢',
    disclaimer: incubatorDisclaimer,
    trademark:
      'Copyright © 2026 The Apache Software Foundation, licensed under the Apache License, Version 2.0. Apache Maka, Apache Incubator, Apache and the Apache feather logo are trademarks of The Apache Software Foundation.',
  },
  downloads: {
    title: '下载',
    lede: '带签名的源码包是 Apache 软件基金会的正式 release。下方的桌面安装包、CLI 启动器与 Nightly 构建均为便利构建，均已明确标注。',
    onThisPage: '本页目录',
    copy: '复制',
    copied: '已复制',
    status: {
      h3: '当前可用版本',
      release: { label: '正式 ASF Release' },
      installers: {
        label: '桌面便利安装包',
        value: '0.3.0 对应的 macOS (.dmg)、Windows (.exe) 与 Linux (.tar.gz)。',
        note: '便利构建',
      },
      nightly: {
        label: 'CLI 与 Nightly（含 iOS）',
        value: 'npm i -g @maka-agent/cli 及最新桌面端与 iOS .ipa 构建。',
        note: '预览',
      },
    },
    releases: {
      h2: '官方 Apache 源码包',
      badge: '正式 ASF Release',
      p: '带签名的源码归档是 Apache Maka (Incubating) 的正式发布产物。源码包请通过 ASF 下载镜像获取，校验和与 PGP 签名请直接从 downloads.apache.org 下载。',
      checksum: 'SHA-512',
      signature: '签名',
      archiveNote: '历史版本归档在',
    },
    verify: {
      h2: '验证 release',
      p: '使用源码归档前，请务必对照 ASF 官方分发目录验证 PGP 签名与 SHA-512 校验和。',
      keys: '第 1 步：导入 release 签名公钥',
      signature: '第 2 步：校验 PGP 签名',
      checksum: '第 3 步：核对 SHA-512 校验和',
    },
    convenience: {
      h2: '便利构建（桌面端、CLI 与 Nightly）',
      note: '便利构建 — 非正式 ASF release',
      p: '预编译桌面安装包、全局 CLI 与 Nightly 快照（含 iOS）面向快速上手提供便利分发，不属于 Apache 软件基金会正式 release。',
      macos: {
        title: 'macOS (Apple Silicon)',
        detail: '适用于 macOS arm64 的原生 Metal 桌面端（.dmg）。',
        action: '下载 Maka-0.3.0-macos-arm64.dmg',
      },
      windows: {
        title: 'Windows (x64)',
        detail: '适用于 Windows x64 的原生桌面安装程序（-setup.exe）。',
        action: '下载 Maka-0.3.0-windows-x64-setup.exe',
      },
      linux: {
        title: 'Linux (x64 & arm64)',
        detail: '适用于现代 Linux 的原生桌面端与 CLI 预编译包。',
        x64: 'Linux x64 (.tar.gz)',
        arm64: 'Linux arm64 (.tar.gz)',
      },
      cli: {
        title: 'CLI 与终端工作台',
        detail: '全局 npm 启动器，自动拉取并运行对应平台的原生 Rust CLI 与终端工作台。',
        commandLabel: '全局安装 Maka CLI',
      },
      nightly: {
        title: 'Nightly 夜间构建（含桌面端与 iOS .ipa）',
        detail: '来自 main 分支的最新自动化构建，包含 Maka-nightly-ios-arm64.ipa 与桌面端最新特性。',
        action: '前往 GitHub 查看 Nightly 构建',
      },
    },
  },
  browserConnectorPrivacy: {
    title: 'Maka Browser Connector 隐私政策',
    lede: '说明 Maka Browser Connector Chrome 扩展如何在本地与 Apache Maka (Incubating) 协作并处理浏览器数据。',
    onThisPage: '本页目录',
    meta: {
      h3: '适用范围',
      extension: { label: '扩展名称', value: 'Maka Browser Connector' },
      itemId: { label: 'Chrome 商店 ID', value: 'hpmobaogfkdhjgnhgollmjijdopkepni' },
      updated: { label: '更新日期', value: '2026-12-17' },
    },
    overview: {
      h2: '概述',
      paragraphs: [
        '本隐私政策专门适用于配合 Apache Maka (Incubating) 使用的 Maka Browser Connector 浏览器扩展（Chrome Web Store ID：hpmobaogfkdhjgnhgollmjijdopkepni）。',
        'Maka Browser Connector 仅作为同一台计算机上 Chromium 内核浏览器与本地安装的 Apache Maka 桌面端/CLI 运行时之间的本地通信桥。本扩展自身不运营任何云端后端、账号系统、统计分析或遥测服务。',
      ],
    },
    data: {
      h2: '扩展访问的数据',
      intro:
        '仅当扩展处于启用状态且通过 Chrome Native Messaging 与本机运行的 Apache Maka 进程建立连接时，扩展会访问以下浏览器数据：',
      items: [
        '本地 Maka 会话查询时的已打开标签页元数据（标签页 ID、标题、URL、激活/固定状态及所属标签页分组），以及活跃连接期间的标签页关闭事件（用于同步已附着标签页状态）。',
        '仅限被 Maka 明确附着（attach）的标签页的页面内容，包括可见 DOM/可访问性结构、视口截图、脚本执行结果及用于观察和控制页面的交互事件。',
        '浏览器下载元数据（下载 ID、URL、最终 URL、本机保存路径、MIME 类型、状态、错误信息、字节进度与时间戳），包括按需查询以及活跃连接期间的浏览器下载创建/变更事件，以便 Maka 跟踪下载完成状态并定位本地文件。',
      ],
    },
    flow: {
      h2: '纯本地处理与存储',
      paragraphs: [
        'Maka Browser Connector 访问的全部数据均仅通过 Chrome Native Messaging（宿主名：org.apache.maka.browser_connector）在本机传递给同一台设备上运行的 Apache Maka 进程。',
        '本扩展不发起任何外部 HTTP、WebSocket 或第三方网络请求，不包含广告或统计分析 SDK，也不会将你的浏览数据发送、记录或存储到开发者或任何第三方控制的服务器。',
        '如果你在本地 Apache Maka 应用中自行配置并调用第三方 AI 模型提供商，相关上下文是否发送受你本地 Maka 应用中的配置、权限与对应模型提供商条款约束，而非由本扩展直接上传。',
      ],
    },
    permissions: {
      h2: '各项权限用途说明',
      intro: 'Maka Browser Connector 仅申请本地浏览器自动化所必需的最小权限集合：',
      items: [
        {
          name: 'nativeMessaging',
          purpose: '与本机安装的 Apache Maka 可执行文件（org.apache.maka.browser_connector）建立本地点对点通信通道。',
        },
        {
          name: 'tabs',
          purpose: '列出当前打开的标签页、打开或切换标签页，并附着到用户选定的标签页。',
        },
        {
          name: 'tabGroups',
          purpose: '将由 Maka 打开或控制的标签页归入清晰标识的浏览器标签页分组。',
        },
        {
          name: 'debugger',
          purpose: '在已附着的标签页上通过 Chrome DevTools Protocol (CDP) 获取截图、读取可见 DOM 结构并派发用户请求的交互输入。',
        },
        {
          name: 'downloads',
          purpose: '查询浏览器下载并在活跃的本地 Native Messaging 连接期间转发下载生命周期事件，使 Maka 能定位已完成的本地文件。',
        },
      ],
    },
    limitedUse: {
      h2: '数据共享与 Chrome Web Store 有限使用声明',
      introBefore: 'Maka Browser Connector 对从浏览器 API 获取信息的使用严格遵守 ',
      policyLinkLabel: 'Chrome Web Store 用户数据政策',
      introAfter: '（包含有限使用 Limited Use 要求）：',
      items: [
        '我们不会向任何人出售用户数据。',
        '我们不会向第三方、数据经纪商或广告平台传输或披露用户数据。',
        '我们不会将用户数据用于定向广告、用户画像、信用评估，或任何与“配合本地 Apache Maka 进行浏览器自动化”这一单一核心用途无关的场景。',
      ],
    },
    control: {
      h2: '数据留存与用户控制',
      paragraphs: [
        'Maka Browser Connector 仅在连接活跃期间于浏览器内存中维护当前的标签页附着状态，不维护任何远程数据库或持久化浏览历史。',
        '你可随时点击 Chrome 调试提示横幅上的 Cancel 立即分离当前附着的标签页，或在 Chrome 扩展管理页停用/卸载本扩展（或退出本地 Apache Maka 进程）以立即终止全部数据访问。',
      ],
    },
    contact: {
      h2: '联系方式与 Apache 基金会政策',
      pBefore: '如对 Maka Browser Connector 的隐私实践有任何疑问或请求，欢迎通过 ',
      devListLabel: 'Apache Maka 开发者邮件列表（dev@maka.apache.org）',
      pMid: ' 或 ',
      issuesLabel: 'GitHub Issues',
      pAfter: ' 联系我们。',
      asfBefore: '关于 Apache 软件基金会网站整体的隐私政策，请参阅 ',
      asfLinkLabel: 'ASF 公共隐私政策',
      asfAfter: '。',
    },
  },
};
