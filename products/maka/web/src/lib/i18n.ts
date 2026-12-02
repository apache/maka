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

const ZH: Record<string, string> = {
  'Maka Server': 'Maka Server',
  'Access token': '访问令牌',
  'Join with invite': '邀请链接加入',
  Token: '令牌',
  Invite: '邀请',
  'Sign in': '登录',
  'Signing in…': '登录中…',
  Join: '加入',
  'Joining…': '加入中…',
  'Stay signed in': '在此浏览器保持登录',
  'Invitation link or token': '邀请链接或令牌',
  'Device name': '设备名称',
  'Invalid token or unauthorized.': '令牌无效或未授权。',
  'Unable to reach Maka Server.': '无法连接到 Maka Server。',
  Retry: '重试',
  'This invite link is for {target}. Open that server to join.':
    '此邀请链接属于 {target}，请打开该服务器后再加入。',
  Computers: '电脑',
  Search: '搜索',
  Fleet: '机群管理',
  'Shared config': '共享配置',
  Online: '在线',
  Offline: '离线',
  Admin: '管理员',
  Control: '管理设备',
  Device: '设备',
  'Sign out': '退出登录',
  Theme: '外观',
  System: '跟随系统',
  Light: '浅色',
  Dark: '深色',
  Projects: '项目',
  'All projects': '全部项目',
  Conversations: '对话',
  'No computers enrolled yet.': '还没有加入任何电脑。',
  'No mirrored conversations yet.': '暂无镜像对话。',
  'Load more': '加载更多',
  'Synced {time}': '已同步 {time}',
  '{computer} is offline': '{computer} 已离线',
  'Read-only mirror': '只读镜像',
  'Pending approvals': '待处理审批',
  You: '你',
  Assistant: '助手',
  Copy: '复制',
  Copied: '已复制',
  Back: '返回',
  'Search across computers': '跨电脑搜索',
  'No matching conversations.': '没有匹配的对话。',
  'New invite': '新建邀请',
  'Create invite': '生成邀请',
  'Creating…': '生成中…',
  Role: '角色',
  Host: '电脑 (Host)',
  Any: '通用',
  Label: '备注',
  'Expires in': '有效期',
  'Max uses': '最多使用次数',
  'Allow revoking devices': '允许吊销其他设备',
  '1 hour': '1 小时',
  '24 hours': '24 小时',
  '7 days': '7 天',
  'Invite link': '邀请链接',
  'Host join command': '电脑加入命令',
  'Scan with Maka on iPhone': '用 iPhone 上的 Maka 扫码',
  Done: '完成',
  Cancel: '取消',
  Devices: '设备',
  Revoke: '吊销',
  'Revoking…': '吊销中…',
  'Revoke {name}?': '吊销 {name}？',
  'Active connections will be disconnected immediately.': '在线连接将被立即断开。',
  Revoked: '已吊销',
  'No devices enrolled.': '暂无已加入的设备。',
  'Last seen {time}': '上次在线 {time}',
  'Joined {time}': '加入于 {time}',
  'Never seen': '尚未上报',
  'Revision {rev}': '版本 {rev}',
  Publish: '发布',
  'Publishing…': '发布中…',
  Reload: '重新加载',
  'Config published.': '共享配置已发布。',
  'Config changed on server (revision {rev}). Reload to merge.':
    '服务端配置已更新到版本 {rev}，可载入远端版本或基于最新版本重新发布。',
  'This invite belongs to {origin}. Open that server to join.':
    '此邀请属于 {origin}，请打开该服务器页面加入。',
  'Open {origin}': '打开 {origin}',
  'Load server copy': '载入远端版本',
  'Publish as rev {rev}': '基于版本 {rev} 发布',
  'State root directory': '状态目录 (--root)',
  'Invalid JSON': 'JSON 格式无效',
  Presets: '预设',
  Skills: '技能',
  Connections: '连接模板',
  Aliases: '模型别名',
  Close: '关闭',
  'Open menu': '打开导航',
  'A message exceeds the mirror page limit.': '单条消息超过镜像分页大小限制。',
  'Could not load offline conversations.': '无法加载离线镜像对话。',
  Live: '实时',
  'Connecting…': '连接中…',
  New: '新建',
  'New conversation': '新建对话',
  'New room': '新建房间',
  Agent: '智能体',
  Room: '协作房间',
  Title: '标题',
  'Optional title': '可选标题',
  Workspace: '工作区',
  Model: '模型',
  'Default model': '默认模型',
  Create: '创建',
  'Creating conversation…': '创建中…',
  'No conversations yet.': '暂无对话。',
  'Message or run a task…': '发消息或交代任务…',
  'Message {title}…': '给 {title} 发消息…',
  'Message room…': '在房间发送消息…',
  Send: '发送',
  Stop: '停止',
  Thinking: '思考过程',
  Allow: '允许',
  Deny: '拒绝',
  'Approval required': '需要审批',
  'Permission request': '权限申请',
  Question: '需要确认',
  Submit: '提交',
  'No models configured on this computer.': '该电脑尚未配置可用模型。',
  'No workspace available on this computer.': '该电脑上没有可用工作区。',
  'Working…': '运行中…',
  'Allow resend': '允许重发',
  'Clear draft': '清空草稿',
  'Connection interrupted after sending. Check above before resending.':
    '发送后连接中断，请先确认上方历史是否已送达再决定是否重发。',
};

export function detectLocale(): Locale {
  const saved = localStorage.getItem('maka.web.locale');
  if (saved === 'en' || saved === 'zh-CN') return saved;
  return navigator.language.toLowerCase().startsWith('zh') ? 'zh-CN' : 'en';
}

export function translate(
  locale: Locale,
  key: string,
  params?: Record<string, string | number>,
): string {
  const template = locale === 'zh-CN' ? (ZH[key] ?? key) : key;
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (_, name: string) =>
    params[name] !== undefined ? String(params[name]) : `{${name}}`,
  );
}
