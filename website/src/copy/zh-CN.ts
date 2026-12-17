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
import { incubatorDisclaimer } from './en';

export const zhCN: Copy = {
  locale: 'zh-CN',
  langLabel: '中文',
  siteName: 'Apache Maka (Incubating)',
  positioning: 'Apache Maka (Incubating) 是一个高性能 Agent 工作台，完整记录它做过的每一件事。',
  theme: {
    toDark: '切换到深色模式',
    toLight: '切换到浅色模式',
  },
  sceneAlt:
    '一轮交互的运行时事件：模型说、执行命令、请求权限、你批准了、拿到结果、编辑文件、本轮结束。',
  nav: {
    docs: '文档',
    downloads: '下载',
    community: '社区',
    security: '安全',
    asf: 'ASF',
    getMaka: '获取 Maka',
    menu: '菜单',
  },
  hero: {
    headline: ['一个高性能的 Agent 工作台，', '并完整记录', '它做过的每一件事。'],
    lede: '原生 Rust CLI 和 TUI，通过公共插件能力运行任务，将模型交互和工具效果保存为可恢复的执行事实。',
    nightly: 'CLI 分发',
    source: '从源码构建',
    fine: '原生预览包不是 ASF release',
    architecture: '阅读架构文档',
  },
  scene: {
    events: [
      {
        tone: 'mut',
        name: 'Text',
        label: '模型说',
        detail: '「我重新跑一下失败的测试。」',
      },
      {
        tone: '',
        name: 'FunctionCall',
        label: '执行命令',
        detail: 'Shell · just test',
      },
      {
        tone: 'warn',
        name: 'permissionRequest',
        label: '请求权限',
        detail: '超出沙箱',
      },
      {
        tone: 'ok',
        name: 'permissionDecision',
        label: '你批准了',
        detail: '已写进日志',
      },
      {
        tone: '',
        name: 'FunctionResponse',
        label: '拿到结果',
        detail: 'exit 1 · 裁剪展示，全量保留',
      },
      {
        tone: 'dim',
        name: 'FunctionCall',
        label: '编辑文件',
        detail: 'resume.rs',
      },
      {
        tone: 'dim ok',
        name: 'endInvocation',
        label: '本轮结束',
        detail: '运行完成',
      },
    ],
    highWater: '到这里已确认',
    caption: '一轮交互 · 7 条运行时事件 · 只追加写入',
    formula: 'State(t) = Project(Log[0…t])',
  },
  host: {
    h3: '只有一个运行时宿主',
    p: 'CLI、TUI 和插件共享同一个执行与权限边界。',
    more: '了解运行时宿主如何工作',
    clients: ['CLI / TUI', '插件'],
    core: 'Runtime Host',
    coreSmall: '掌控执行',
  },
  log: {
    h3: '日志即运行时',
    p: '每条消息、每次工具调用、每个权限决定和每次终止，都是一条只追加写入的运行时事件（RuntimeEvent）。界面、下一轮 prompt 和崩溃恢复都从这份日志推导出来，日志之外没有第二份权威副本。',
    more: 'Log Is the Runtime',
  },
  get: {
    h3: '获取 Maka',
    p: '三条路径，边界分明。',
    nightly: {
      title: '原生 CLI 分发',
      body: 'npm 薄封装选择对应平台的 Rust 可执行文件。',
      note: '预览',
    },
    source: {
      title: '从源码构建',
      body: '克隆仓库，运行 just setup 和 just run。',
      note: 'APACHE-2.0',
    },
    releases: {
      title: 'Apache Releases',
      body: '带签名的源码包才是正式 Apache release，安装包只是便利构建。',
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
    lede: '带签名的源码包才是正式 release。本页其余内容都是便利构建，并且都明确标注。',
    onThisPage: '本页目录',
    copy: '复制',
    copied: '已复制',
    status: {
      h3: '当前状态',
      release: {
        label: '最新版本',
      },
      nightly: {
        label: '原生 CLI',
        value: '绑定源码的平台包',
        note: '预览',
      },
      source: {
        label: '源码',
        value: 'GitHub 上的 apache/maka，Apache License 2.0。',
        note: 'APACHE-2.0',
      },
    },
    releases: {
      h2: 'Apache releases',
      p: '带签名的源码包就是正式 Apache release。源码包链接走 ASF 下载服务；校验和与签名请从 ASF 分发目录下载。',
      checksum: 'SHA-512',
      signature: '签名',
      archiveNote: '历史版本归档在',
    },
    verify: {
      h2: '验证 release',
      p: '以下命令校验最新版本。校验历史版本时，请替换路径中的版本号。',
      keys: '第 1 步：导入 release manager 的公钥',
      signature: '第 2 步：校验签名',
      checksum: '第 3 步：核对校验和',
    },
    nightly: {
      h2: '原生 CLI 分发',
      note: '预览软件，不是 ASF release',
      p: 'Rust CLI 使用精确版本的原生平台包分发。npm 启动器只选择并运行可执行文件；构建与发布流程见 CLI 分发文档。',
      windows: 'macOS arm64、Linux x64（glibc）、Windows x64。',
    },
    source: {
      h2: '从源码构建',
      prerequisites: [
        'Rust stable、Node.js 26、npm 12.2.1 和 just。',
        'macOS 需要 Xcode Command Line Tools，Linux Computer Use 需要 X11 开发库。',
      ],
      clone: '第 1 步：克隆仓库',
      build: '第 2 步：安装依赖并构建全部 workspace',
      after: '贡献指南介绍构建、验证和插件开发。',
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
  features: {
    h2: '一个原生运行时',
    p: '执行、权限与持久状态由同一个 Rust Runtime Host 管理。',
  },
};
