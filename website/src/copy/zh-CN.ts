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
    'Apache Maka (Incubating) 是一个本地优先的原生 AI Agent 工作台，一套 Rust + NSH 引擎驱动桌面端（零 Electron）、iOS、像素级终端与 Web。',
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
    lede: '一套本地优先原生引擎，同时驱动 macOS / Windows / Linux 桌面（零 Electron）、iOS、像素级 GPU 终端与自托管 Web——并自带你的常驻个人搭档 Baka。',
    download: '获取 Maka',
    github: 'GitHub',
    fine: 'Apache-2.0 开源协议 · 官方签名源码包与全平台原生便利安装包',
    platforms: ['macOS', 'Windows', 'Linux', 'iOS', '像素级图形终端', '自托管 Web'],
    stageCaption: '1080p 真机实录 · 零 Electron、零合成动画',
    demoTabsLabel: '九大旗舰能力实录切换',
    demoLiveBadge: '1080p 真机实录',
    demoPrevLabel: '上一条实录',
    demoNextLabel: '下一条实录',
    demos: [
      {
        id: 'baka',
        number: '01',
        label: 'Baka 助手',
        tagline: '并行派兵与一键审批',
        caption: 'Baka 同时拉起两位后台专家并行完成延迟与变更审计，全部通过后弹出结构化一键审批卡，确认即可放行灰度发布。',
        duration: '0:21',
        video: '/videos/01-baka-agent.mp4',
        poster: '/videos/01-baka-agent.webp',
        ariaLabel: 'Baka 并行派发后台专家并在完成后弹出生产灰度一键审批卡片的实录视频',
      },
      {
        id: 'terminal',
        number: '02',
        label: '像素级终端',
        tagline: 'WezTerm GPU 工作台与实时图表',
        caption: '直接在 WezTerm 里以 Retina 像素级 GPU 图形运行完整工作台，实时流式绘制吞吐折线面积图与多指标迷你趋势图。',
        duration: '0:21',
        video: '/videos/02-graphic-terminal.mp4',
        poster: '/videos/02-graphic-terminal.webp',
        ariaLabel: 'Apache Maka 在 WezTerm 终端中以真像素 GPU 图形渲染完整工作台和实时遥测图表的实录视频',
      },
      {
        id: 'theme',
        number: '03',
        label: '一句话换肤',
        tagline: '原生整窗实时重绘',
        caption: '自然语言说一句想要的风格——荧光绿复古终端或包豪斯暖炭金线——立刻预览明暗双色方案并实时重绘整个原生客户端。',
        duration: '0:22',
        video: '/videos/03-live-theme.mp4',
        poster: '/videos/03-live-theme.webp',
        ariaLabel: '一句话驱动 Apache Maka 原生客户端实时切换荧光绿终端与包豪斯风格主题的实录视频',
      },
      {
        id: 'stage',
        number: '04',
        label: 'Stage 文档表格',
        tagline: 'PDF 与 Excel 框选带坐标追问',
        caption: '右侧 Stage 原生打开 PDF 财报与 Excel 表格，直接划选段落或单元格自动带入页码坐标追问，流式生成差异对账柱状图。',
        duration: '0:20',
        video: '/videos/04-stage-office-ask.mp4',
        poster: '/videos/04-stage-office-ask.webp',
        ariaLabel: '在右侧 Stage 中框选 PDF 文本与 Excel 单元格带坐标追问并流式出图的实录视频',
      },
      {
        id: 'genui',
        number: '05',
        label: '原生动态界面',
        tagline: '零 WebView 计算器与滑块重算',
        caption: '零 WebView 原生 GPU 显存计算器逐组件流式生长，直接拖动参数量与上下文滑块、切换量化档位，柱图与显存占用实时重算。',
        duration: '0:22',
        video: '/videos/05-generative-ui.mp4',
        poster: '/videos/05-generative-ui.webp',
        ariaLabel: '零 WebView 原生大模型显存计算器逐组件流式生成并通过滑块实时重算的实录视频',
      },
      {
        id: 'notes',
        number: '06',
        label: '本地 Notes 审批',
        tagline: '活文档与红绿 Diff 逐条把关',
        caption: '在右侧 Stage 打开带实时 Mermaid 架构图的本地笔记，Agent 提出的每处修改都以红绿对比条呈现，由你逐块点选接受或撤销。',
        duration: '0:21',
        video: '/videos/06-notes-diff.mp4',
        poster: '/videos/06-notes-diff.webp',
        ariaLabel: '在右侧 Stage 中审核 Agent 对带 Mermaid 图表的本地笔记提出的红绿 Diff 修改并逐块接受的实录视频',
      },
      {
        id: 'automation',
        number: '07',
        label: '零 Token 自动化',
        tagline: '单回合并发编排与脚本触发',
        caption: '一个沙箱回合内并发审计 5 个模块并顺手注册定时脚本守卫，平时每 5 分钟零模型费用自检，真发现异常才唤醒 Agent。',
        duration: '0:21',
        video: '/videos/07-code-mode-automation.mp4',
        poster: '/videos/07-code-mode-automation.webp',
        ariaLabel: '单回合并发编排审计五个模块并注册零 Token JavaScript 定时巡检自动化的实录视频',
      },
      {
        id: 'compaction',
        number: '08',
        label: '无感压缩与接力',
        tagline: '自动换模型接力与全历史捞原话',
        caption: '长对话一键无感压缩 42% 上下文并落出清晰的检查点分隔线，中途自主切换到新模型接力，压缩前的精确数字依然一秒捞回。',
        duration: '0:20',
        video: '/videos/08-compaction-handoff.mp4',
        poster: '/videos/08-compaction-handoff.webp',
        ariaLabel: '上下文压缩分隔线、中途自主切换模型接力并跨压缩历史精确捞回原话数据的实录视频',
      },
      {
        id: 'detach',
        number: '09',
        label: '改设置与无缝接回',
        tagline: '红绿 Diff 审批 + 关窗后终端续接',
        caption: '对话改设置先弹红绿对比卡片点确认生效；任务跑在半路直接关掉桌面窗口，进 WezTerm 像素终端照样零丢字无缝接回。',
        duration: '0:25',
        video: '/videos/09-settings-diff-detach.mp4',
        poster: '/videos/09-settings-diff-detach.webp',
        ariaLabel: '对话审批红绿设置对比卡后直接关闭桌面客户端并在 WezTerm 图形终端里无缝接回运行中任务的实录视频',
      },
    ],
  },
  workspace: {
    eyebrow: '认识你的工作台',
    h2: '为真实工作而生，不止于聊天窗口。',
    lede: '常驻在线的个人搭档 Baka、什么都能直接框选追问的右侧文档代码舞台，以及本地知识库与全局效率套件，全部原生装进一个应用里。',
    baka: {
      eyebrow: '01 · Baka — 你的常驻个人搭档',
      h3: '把大目标交代给 Baka，只在真正需要你拍板时出手。',
      p: 'Baka 常驻在线、有记忆有个性。它会自动把复杂任务并行拆给多个后台专家会话一起干，默默巡检你关心的动态；需要你拿主意时直接弹出清晰的结构化行动卡片，一键放行——无论在桌面端，还是在六大手机聊天软件里。',
      highlights: [
        {
          title: '并行拆解给多个后台专家',
          detail: '把调研、写代码、跑验证拆给独立后台会话并发推进，不再守着单线程慢慢等。',
        },
        {
          title: '结构化行动卡片，一键拍板',
          detail: '不刷屏堆废话，只在关键节点给出选项清晰的决策卡片，点一下就能继续往下走。',
        },
        {
          title: '后台主动巡检 + 打通 6 大 IM 频道',
          detail: '支持定时巡检提醒，并在飞书、钉钉、微信、Slack、Discord、Telegram 随时响应你的消息。',
        },
      ],
      cardHeader: 'Baka · 等待你拍板',
      cardBadge: '3 个后台专家已完成',
      cardTitle: 'v0.4.0 候选版已就绪，现在发起发布吗？',
      cardBody: '安全与合规检查全部通过，变更日志已起草，桌面端与 iOS 构建均已绿灯。',
      cardActions: ['一键确认并推进', '先看完整差异'],
      channelsLabel: '6 大手机聊天频道随时在线',
      channels: ['飞书', '钉钉', '微信', 'Slack', 'Discord', 'Telegram'],
      watchDemo: '看 Baka 1080p 实录',
    },
    stage: {
      eyebrow: '02 · 右侧 Stage 舞台',
      h3: '半个 IDE + Office 阅览器，划选任何内容都能直接追问。',
      p: '原生渲染代码（支持跳转定义与查引用）、Git Diff 与 PR 行内审查、内嵌可编辑 Mermaid 的 Markdown、CSV / Excel 分页大表、原生 .docx、PDF 与 Agent 实时终端，工作流全程不用来回切窗口。',
      formats: [
        { name: '代码与跳转', detail: '跳转定义与查找引用' },
        { name: 'Git Diff 与 PR', detail: '行内审查与改动对比' },
        { name: 'Markdown 与流程图', detail: '内嵌可编辑 Mermaid' },
        { name: 'CSV / Excel 大表', detail: '流畅分页浏览数据' },
        { name: '原生 DOCX 与 PDF', detail: '无需切外部阅读器' },
        { name: 'Agent 实时终端', detail: '命令执行一目了然' },
      ],
      quoteCalloutLabel: '跨格式框选直问 — 划选代码行、PDF 段落或表格区域，自动附带精确页码与坐标',
      quotes: ['router.rs · 第 42–68 行', 'Q3-财报.pdf · 第 14 页', '营收预测.xlsx · B4:E19'],
      quoteAction: '带着精确坐标直接追问 →',
      watchDemo: '看 PDF 与 Excel 框选实录',
    },
    daily: {
      eyebrow: '03 · 本地 Notes 知识库 + 全局效率套件',
      h3: 'Agent 改笔记逐条审，Raycast 级效率工具随叫随到。',
      p: '把灵感和项目资料沉淀在本地知识库，随时一键呼出桌面悬浮效率启动器，顺手搞定每天的高频操作。',
      notesTitle: '本地 Notes 知识库（弹窗 Diff 审批）',
      notesBody: '支持白板、数学公式、Mermaid 与活的交互图表；Agent 修改笔记后会弹出清晰对比，由你逐条接受或拒绝。',
      notesTags: ['白板画布', '数学公式', 'Mermaid 与活图表', '逐条 Diff 审批'],
      launcherTitle: 'Raycast 级全局悬浮启动器',
      launcherBody: '全局快捷键随时呼出快问快答、剪贴板历史、语音听写，以及自带标注与贴图钉桌的原生截图工具。',
      launcherTags: ['快问快答', '剪贴板历史', '语音听写', '标注重绘与贴图钉桌'],
      watchNotesDemo: '看 Notes 红绿审批实录',
    },
  },
  beyond: {
    eyebrow: '真正的代差',
    h2: '为什么 Maka 跟普通聊天套壳完全不同。',
    lede: '零 WebView 原生动态界面与一句话换肤、永不卡顿的后台静默压缩与模型接力、零 Token 消耗的事件触发器，以及像素级终端与端到端加密的多机协同。',
    nativeUi: {
      eyebrow: '04 · 零 WebView 动态界面、一句话换肤与对话改设置',
      h3: '63 种原生交互组件，还能用一句话重绘整个应用。',
      p: '内置 63 种 GPU 原生组件——可拖滑块实时算的计算器、排序表、矢量图表（纯终端自动降级 Braille 点阵图）。嘴上说出风格，立刻生成明暗双色预览卡、一键换掉整窗皮肤；嘴上让 Agent 改设置，也会先弹出红绿对比审批卡，确认后再落盘。',
      themePrompt: '「给 Maka 配一套深夜咖啡馆风格，卡片带微立体层次，点缀暖琥珀主色。」',
      themeBadge: '整窗皮肤预览 · 明暗双色',
      applyLabel: '一键换肤',
      presets: [
        { name: '暖纸 Paper', bg: '#f3ebe0', fg: '#2b211b', accent: '#9a4a2a' },
        { name: '莫兰迪 Morandi', bg: '#262b28', fg: '#e6ece8', accent: '#8ca89a' },
        { name: '复古终端', bg: '#111611', fg: '#a8f0a8', accent: '#f5b841' },
        { name: '工程蓝图', bg: '#16253b', fg: '#e5f0ff', accent: '#58a6ff' },
      ],
      diffStatus: '对话修改设置始终先弹出红绿 Diff 审批卡，点确认才生效。',
      tags: ['63 种原生组件', '终端 Braille 点阵降级', '一句话整窗换肤', '分层提示词与自定义角色'],
      watchThemeDemo: '看一句话换肤实录',
      watchGenUiDemo: '看原生动态界面实录',
      watchSettingsDemo: '看对话改设置实录',
    },
    longRun: {
      eyebrow: '05 · 无感超长会话 + 零 Token 事件驱动自动化',
      h3: '长对话不再卡死转圈，平时零费用盯盘、真有事再叫醒 Agent。',
      p: '上下文快满前，Maka 会在后台提前静默压缩，完全不打断你手头节奏；Agent 还能按阶段自主切换更合适的大模型接力，压缩后依然能跨全部历史精准捞回原话和附件。自动化支持 JavaScript 与 Python 双语沙箱脚本触发器，平时零模型费用盯变化，真有事才拉起并发 Agent 干活。',
      handoffLabel: '后台静默预压缩 + 阶段自动换模型接力',
      handoffSteps: [
        { title: '强推理大模型', detail: '深挖代码结构、拍板关键方案' },
        { title: '后台静默预压缩', detail: '满窗前并行提前整理，全程零卡顿' },
        { title: '自主切换模型接力', detail: '带着精炼上下文无缝交棒下一阶段' },
        { title: '高速执行模型', detail: '快速编码落地，原话与附件随时可捞回' },
      ],
      autoLabel: '零 Token 事件驱动自动化（JS & Python 双语沙箱）',
      autoFlow: ['沙箱脚本盯变化（0 模型费）', '检测到真实事件', '唤醒并发 Agent 干活', '出结果再提醒你'],
      status: '即使经历多轮上下文压缩，依然能跨全历史捞回原始对话与附件。',
      watchCompactionDemo: '看压缩与换模型接力',
      watchAutomationDemo: '看零 Token 自动化实录',
    },
    openCollab: {
      eyebrow: '06 · 多方协作 Rooms、并行隔离 Worker 与开放不锁死',
      h3: '房间里群策群力，各家执行器同窗混跑，历史会话一键搬家。',
      p: '在多方协作 Room 里让人与多个 Agent 通过 @ 提及、引用与置顶高效协同，或在隔离 Git Worktree 中并行派发多个编码助手。支持一键无损导入历史会话，同一窗口混跑多家编码引擎，任务跑了一半也能随时插话纠偏。',
      highlights: [
        {
          title: '多方协作 Room 与并行隔离 Worktree',
          detail: '多个专家在独立分支并行干活互不干扰，不弄脏你的主工作区。',
        },
        {
          title: '同窗混跑各家执行器，随时插话纠偏',
          detail: '支持 70+ 模型 Provider，同窗口原生混跑 Claude Code、OpenAI Codex 与 Antigravity，执行中途随时转向。',
        },
        {
          title: '真实动手操作浏览器与桌面',
          detail: '全面兼容 MCP 工具与双向 ACP 协议，内置浏览器连接器与 macOS 桌面操作能力。',
        },
      ],
      imageAlt:
        'Apache Maka 原生桌面端实机画面，展示 Baka 在侧边栏与底部状态栏同时调度 Latency Audit 与 Changelog Audit 两位并行后台专家。',
      importStripLabel: '一键无损导入历史会话',
      importSources: ['Claude Code', 'OpenAI Codex', 'OpenCode'],
    },
    infra: {
      eyebrow: '07 · 原生多端（含像素级终端）· 加密多机协同与真沙箱',
      h3: '从桌面到像素级 GPU 终端，多机加密直连、内核级沙箱守护边界。',
      p: '同一套原生体验覆盖桌面、手机、网页与图形终端；用 P2P QUIC 把你的多台电脑连成一个安全整体，也可把中继与控制台完全自部署在自己手里。',
      surfaces: {
        title: '全端原生体验 — 连终端都是像素级图形界面',
        body: 'macOS / Windows / Linux 零 Electron 原生桌面端，关掉窗口后台任务照常推进；同时提供 iOS、自托管 Web，以及支持 WezTerm / Kitty / Ghostty 的像素级图形终端。',
        items: [
          'macOS / Windows / Linux 原生桌面（关窗不中断后台任务）',
          'WezTerm / Kitty / Ghostty 像素级图形终端工作台',
          'iOS 客户端与自托管 Web，实时同步同一套工作区',
        ],
      },
      security: {
        title: '端到端加密多机协同、可自部署与 OS 内核级真沙箱',
        body: 'P2P QUIC 穿透直连多台电脑，无需来回切 SSH 或远程桌面；支持自部署 Server 与密文 Relay（中继只透传密文），并由三端操作系统内核级沙箱牢牢看住每一条命令。',
        items: [
          'P2P QUIC 多机直连，一个窗口无缝操作另一台电脑的工作区',
          '支持自部署控制台 Server 与零知识密文 Relay，数据主权归你',
          '三端内核真沙箱：macOS Seatbelt、Linux bubblewrap + seccomp、Windows 独立低权账户',
        ],
      },
      strip: [
        '零 Electron',
        'WezTerm / Kitty / Ghostty 像素级终端',
        'P2P QUIC 与自部署密文 Relay',
        'Seatbelt · bubblewrap + seccomp · Windows 低权沙箱',
      ],
      watchTerminalDemo: '看像素级终端实录',
      watchDetachDemo: '看关窗后终端无缝接回',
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
