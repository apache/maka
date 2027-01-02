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

import { tr, searchLabels, type MessageKey } from './locale';

const definitions: Record<string, readonly (readonly [string, MessageKey, string])[]> = {
  general: [
    ['interface-scale', 'Interface scale', '界面缩放 zoom scale'],
    ['personalization', 'Personalization', '个性偏好'],
    ['conversations', 'Conversations', '对话'],
    ['prediction-settings', 'Prediction settings…', '预测设置…'],
    ['automatic-shell-titles', 'Automatic shell titles', '自动生成 Shell 标题'],
    ['bash-tool-shell', 'Bash tool shell', 'Bash 工具 shell'],
    ['instructions', 'Instructions', '指令'],
    ['compaction-prompt', 'Compaction prompt', '压缩提示词'],
    ['updates', 'Updates', '软件更新'],
    ['whats-new', "What's New", '更新日志 更新内容 新功能 版本说明 changelog release notes'],
    ['composer', 'Composer', '输入栏'],
    ['usage-limits', 'Usage limits', '使用额度'],
    ['role-picker', 'Role selector', '角色选择器 agent role'],
    ['context-usage', 'Context usage', '上下文占用'],
    [
      'baka-worker-pills',
      'Show tasks above composer',
      'baka tasks pills composer sidebar hidden active 输入框上方 显示任务 侧栏 活跃 任务',
    ],
    ['appearance-language', 'Appearance & language', '外观 语言'],
    ['appearance', 'Appearance', '外观 亮色 深色'],
    ['theme', 'Theme', '主题 配色'],
    ['app-icon', 'appIcon.title', 'Dock taskbar icon 应用图标'],
    ['tray-icon', 'Menu bar icon', 'tray status bar 菜单栏图标 托盘图标'],
    [
      'tray-menu',
      'Menu bar menu',
      'tray status bar menu customize left click right click quick launcher 菜单栏菜单 自定义菜单栏 托盘菜单 左键 右键',
    ],
    ['text-size', 'Text size', 'font font-size 字体 字号'],
    ['text-weight', 'Text weight', 'font font-weight weight bold light 字体 字重 粗细'],
    ['chat-line-spacing', 'Chat body line spacing', 'line height 行高 行距'],
    [
      'export-image-theme',
      'Message image export theme',
      'screenshot image export picture theme light dark 截图 截屏 消息截图 导出 图片 浅色 深色 主题',
    ],
    ['language', 'Language', '语言 中文 英文'],
    ['default-input-method', 'Default input method', 'input method ime keyboard 输入法 默认输入法'],
    ['default-sandbox-policy', 'Default sandbox policy', 'sandbox 沙盒 权限'],
    [
      'auto-dismiss-pending-choices',
      'Auto-dismiss pending choices',
      'baka baka choice expire dismiss auto close 选择卡 过期 自动关闭',
    ],
    ['workspace-instructions', 'Workspace instructions', '工作区指令'],
    ['global-instructions', 'Global instructions', '全局指令'],
    [
      'prompt-templates',
      'Prompt templates',
      '快捷提示词 提示词模板 模板 slash template prompt shortcut',
    ],
    ['message-predictions', 'Message predictions', '消息预测'],
  ],
  connections: [
    ['default-model', 'Default model', '默认模型'],
    ['image-generation', 'Image generation', '图像生成 生图 画图 image gen'],
    ['decision-model', 'Decision model', '决策模型 decisions api'],
    ['recommend-tools', 'Recommend tools', '推荐工具 decision model'],
    ['recommend-skills', 'Recommend skills', '推荐 Skill decision model'],
    ['connections', 'Connections', '模型连接 providers'],
    [
      'builtin-local-models',
      'Built-in Local Models',
      '内置本地模型 离线模型 开源模型 端侧大模型 qwen3 local llm gguf metal',
    ],
    ['external-agents', 'External agents', '外部 Agent 外部代理 ACP'],
  ],
  memory: [['baka-memories', 'Baka memories', 'Baka 记忆 置顶 自动 提取 recall memory']],
  roles: [],
  skills: [['skills', 'Skills', '技能']],
  mcp: [
    ['mcp-servers', 'MCP servers', 'MCP 服务器'],
    ['project-mcp-trust', 'Project MCP trust', '项目信任'],
  ],
  'web-search': [
    ['search-connection', 'Search connection', '搜索连接'],
    ['api-key', 'API key', 'API 密钥'],
    ['test-search-connection', 'Test search connection', '测试搜索连接'],
    ['search-request', 'Search request', '搜索请求'],
    ['http-method', 'HTTP method', 'HTTP 方法'],
    ['extra-url-parameters-json', 'Extra URL parameters (JSON)', '额外 URL 参数（JSON）'],
    ['search-authentication', 'Search authentication', '搜索认证'],
    ['search-result-mapping', 'Search result mapping', '搜索结果字段映射'],
    ['web-tools', 'Web tools', '网页搜索 联网'],
    ['preferred-search-source', 'Preferred search source', '首选搜索源'],
    ['custom-search-provider', 'Custom search provider', '自定义搜索提供商'],
  ],
  network: [
    ['proxy-authentication', 'Proxy authentication', '代理认证'],
    ['proxy-username', 'Proxy username', '代理用户名'],
    ['proxy-password', 'Proxy password', '代理密码'],
    ['proxy-bypass-rules', 'Proxy bypass rules', '代理绕过规则'],
    ['proxy', 'Proxy', '网络代理'],
    ['protocol', 'Protocol', '代理协议'],
    ['proxy-host', 'Proxy host', '代理主机'],
    ['proxy-port', 'Proxy port', '代理端口'],
  ],
  storage: [
    ['storage', 'Storage', '存储 磁盘 空间 清理 cleanup disk space'],
    ['conversations-media', 'Conversations & media', '对话 会话 媒体 附件 归档'],
    ['isolated-workspaces', 'Isolated workspaces', '工作区 worktree subagent'],
    ['history-checkpoints', 'History checkpoints', '检查点 checkpoint 快照'],
    ['search-memory', 'Search & memory', '搜索索引 记忆 recall memory'],
    ['plugins-data', 'Plugins & data', '插件 数据 残留'],
    ['system-cache', 'System & cache', '系统 缓存 数据库 compact vacuum 更新'],
  ],
  imports: [
    [
      'imports',
      'Import',
      '导入 对话 会话 历史 迁移 claude codex opencode antigravity deepseek harness dsh maka 0.2 import',
    ],
    [
      'sources',
      'Conversation sources',
      '来源 目录 文件夹 claude codex opencode antigravity deepseek harness dsh maka 0.2 sources',
    ],
  ],
  'remote-access': [
    ['builtin-details', 'Server ports, TLS & webhook', '端口 证书 Webhook 本机服务器参数'],
    ['connected-relays', 'Connected relays', '已连接的中继'],
    ['configuration', 'Configuration', '配置'],
    ['connect-computer', 'Connect to another computer', '连接到另一台电脑 加入服务器'],
    ['enable-remote-access', 'Enable public relay', '启用公网中继 外网访问'],
    ['relay-only-disable-direct-p2p', 'Relay only (disable direct P2P)', '仅中继（禁用 P2P 直连）'],
    ['relays', 'Public relay', '中继 公网中继 relay URL 外网访问'],
    ['paired-devices', 'Connected devices', '已连接的设备 paired'],
    ['pair-new-device', 'Connect a phone or browser', '连接手机 二维码 配对 pair'],
    ['connection-status', 'Connection status', '远程连接状态'],
    ['remote-access', 'Remote Access', '远程连接 远程访问'],
    ['host-peer-id', 'Host Peer ID', '主机标识 Peer ID'],
    ['invite-computer', 'Add another computer', '添加其他电脑 邀请链接 CLI'],
    ['maka-server', 'Other computers', '其他电脑 跨电脑 Maka Server'],
    ['manual-websocket', 'Connect computer manually (WebSocket)', '手动连接电脑 WebSocket'],
    ['model-sharing', 'Model & external agent sharing', '模型共享 外部 Agent 共享'],
    ['expose-maka-server', 'Allow other devices to connect', '开启远程连接 允许其他设备连接'],
  ],
  plugins: [
    ['installed', 'Installed', '已安装 已安装插件 installed'],
    ['maka-plugins', 'Maka plugins', '已安装插件'],
    ['quick-tools', 'Quick tools', '快捷工具插件'],
    ['marketplace', 'Marketplace', '插件市场 市场 市集 安装 marketplace install'],
    ['search-plugins', 'Search plugins', '搜索插件 插件市场 市场 安装 marketplace'],
  ],
  'clipboard-history': [
    ['entries-kept', 'Entries kept', '剪贴板 历史条数'],
    ['clear-history', 'Clear history', '清除历史'],
  ],
  'file-search': [
    ['add-a-search-folder', 'Add a search folder', '添加搜索文件夹'],
    ['search-folders', 'Search folders', '文件搜索 目录'],
  ],
  dictation: [
    ['enable-dictation', 'Enable dictation', '语音 听写 voice speech'],
    ['listen-when-quick-tools-opens', 'Listen when Quick Tools opens', '打开快捷面板时听写'],
    ['hold-input-to-dictate', 'Hold input to dictate', '按住 输入框 语音 听写 长按 hold'],
    ['microphone', 'Microphone', '麦克风'],
    [
      'dictation-mode',
      'Transcription mode',
      '本地语音 离线 端侧 语音模式 on-device local asr whisper',
    ],
    ['dictation-connection', 'Connection', '语音转写 连接 听写模型 asr whisper'],
    ['dictation-allow-loopback', 'Allow local connections', '本机 本地 听写 loopback'],
    ['dictation-model', 'Model', '语音转写 模型 whisper'],
    [
      'dictation-local-model',
      'Local model',
      '本地模型 离线模型 whisper qwen3 0.6b 1.7b metal gpu cpu',
    ],
    ['dictation-polish', 'Post-processing', '润色 去口癖 改口 标点 纠偏 polish post-processing'],
    [
      'dictation-polish-dictionary',
      'Custom dictionary',
      '词典 术语 专有名词 缩写 dictionary glossary terms',
    ],
    [
      'dictation-local-assets',
      'Local voice assets',
      '本地模型 语音资产 下载 磁盘空间 whisper qwen3 0.6b 1.7b metal onnx runtime',
    ],
  ],
  screenshot: [
    ['color', 'Color', '颜色'],
    ['line-width', 'Line width', '粗细'],
    ['save-to', 'Save to', '保存到'],
    ['snap-to-boxes-in-the-picture', 'Snap to boxes in the picture', '吸附画面中的矩形'],
    ['saving', 'Saving', '截图 保存'],
    ['marks', 'Marks', '标注'],
    ['snapping', 'Snapping', '吸附'],
  ],
};

export function settingsItems(page: string) {
  return (definitions[page] ?? []).map(([id, key, aliases]) => ({
    id,
    title: tr(key),
    keywords: [...searchLabels(key), ...aliases.split(' ')],
  }));
}
