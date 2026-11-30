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

import type { SettingsProviderSummary as Summary } from '../../../../packages/plugin-sdk/src/index';
import { tr } from './locale';
import { providerLabel } from './settingsLabels';

type SectionId = 'popular' | 'customLocal' | 'all';
type Mode = 'method' | 'plan';
type Id = Summary['identity'];
type Ext = { id: string; name: string; enabled: boolean };
export type ProviderCatalogEntry = {
  id: string;
  section: SectionId;
  label: string;
  description: string;
  defaultProvider: Summary;
  variants: Summary[];
  aliases: string;
  externalRuntime?: Ext;
};
const API = 'maka.providers';
const CODEX = 'maka.codex';
const CHATGPT = `${CODEX}:chatgpt`;
const q = (s: string) => (s.includes(':') ? s : `${API}:${s}`);
const kv = (s: string) => Object.fromEntries(s.split(';').map((r) => r.split('|')));
const POP_RANK = new Map(
  'openai anthropic google deepseek openrouter maka.codex:chatgpt'
    .split(' ')
    .map((k, i) => [q(k), i === 5 ? 0 : i] as const),
);
const CUST_RANK = new Map(
  'openai-compatible openai-responses-compatible anthropic-compatible new-api sub2api ollama lm-studio localai magpie'
    .split(' ')
    .map((n, i) => [n, i] as const),
);
const SECTIONS: readonly SectionId[] = ['popular', 'customLocal', 'all'];
const EXT = kv(
  `${API}:openai|codex;${CHATGPT}|codex;${API}:anthropic|claude;${API}:google|antigravity`,
);
const VENDORS =
  `openai|popular|method|OpenAI|openai|openai|openai ${CHATGPT}|openai gpt chatgpt codex oauth subscription plus pro;ollama|customLocal|method|Ollama|ollama|ollama|ollama ollama-cloud|ollama local cloud;alibaba|all|plan|Alibaba Cloud|alibaba|alibaba-cn|alibaba alibaba-cn alibaba-coding-plan alibaba-coding-plan-cn alibaba-token-plan alibaba-token-plan-cn|qwen dashscope bailian aliyun tongyi alibaba coding plan token plan china cn;tencent|all|plan|Tencent Cloud|tencent-tokenhub|tencent-tokenhub|tencent-tokenhub tencent-coding-plan tencent-token-plan tencent-token-plan-enterprise tencent-token-plan-enterprise-intl|hunyuan tencent tokenhub coding plan token plan enterprise singapore china cn;xiaomi|all|plan|Xiaomi MiMo|xiaomi|xiaomi|xiaomi xiaomi-token-plan-cn xiaomi-token-plan-sgp xiaomi-token-plan-ams|mimo xiaomi token plan china singapore europe cn sgp ams;stepfun|all|plan|StepFun|stepfun-ai|stepfun|stepfun-ai stepfun stepfun-ai-step-plan stepfun-step-plan|stepfun step jieyue step plan china global cn;zai-zhipu|all|plan|Z.AI / Zhipu|zai|zhipu|zai zhipu zai-coding-plan zhipu-coding-plan|glm zhipu bigmodel zai z.ai coding plan china cn;volcengine|all|plan|Volcengine|volcengine-ark|volcengine-ark|volcengine-ark volcengine-coding-plan volcengine-agent-plan|doubao ark volcengine bytedance huoshan coding plan agent plan china cn;minimax|all|plan|MiniMax|MiniMax|MiniMax-cn|MiniMax MiniMax-cn minimax-coding-plan|minimax hailuo coding plan china cn;moonshot|all|plan|Moonshot AI|moonshot-global|moonshot|moonshot-global moonshot kimi-coding-plan|kimi moonshot coding plan china global cn;opencode|all|plan|OpenCode|opencode|opencode|opencode opencode-go|opencode zen go`
    .split(';')
    .map((r) => {
      const c = r.split('|');
      const v: readonly [string, SectionId, Mode, string, string, string, string[], string] = [
        c[0]!,
        c[1] as SectionId,
        c[2] as Mode,
        c[3]!,
        q(c[4]!),
        q(c[5]!),
        c[6]!.split(' ').map(q),
        c[7]!,
      ];
      return v;
    });
const V_MAP = new Map(VENDORS.flatMap((v) => v[6].map((k) => [k, v] as const)));
const ALIASES = kv(
  'anthropic|claude anthropic;google|gemini google palm;deepseek|deepseek r1 v3;openrouter|openrouter router gateway;openai-compatible|openai chat completions custom relay proxy vllm llama.cpp /v1/chat/completions;openai-responses-compatible|openai responses custom relay proxy /v1/responses;anthropic-compatible|anthropic claude messages custom relay proxy /v1/messages;lm-studio|lm studio lmstudio local;localai|localai local;magpie|magpie local;new-api|new api one-api relay gateway;sub2api|sub2api relay gateway;xai|grok xai x.ai',
);
const V_KW = kv(
  `${API}:openai|api key gpt;${CHATGPT}|chatgpt codex oauth subscription plus pro;${API}:ollama|local runtime;${API}:ollama-cloud|cloud api key`,
);
const R_KW = kv('p|;g|global international;c|china cn;s|singapore sgp;e|europe eu ams');
const SPECS = new Map(
  'alibaba|Standard|g;alibaba-cn|Standard|c;alibaba-coding-plan|Coding Plan|g;alibaba-coding-plan-cn|Coding Plan|c;alibaba-token-plan|Token Plan|g;alibaba-token-plan-cn|Token Plan|c;tencent-tokenhub|TokenHub|p;tencent-coding-plan|Coding Plan|c;tencent-token-plan|Token Plan|p;tencent-token-plan-enterprise|Token Plan Enterprise|c;tencent-token-plan-enterprise-intl|Token Plan Enterprise|s;xiaomi|Standard|p;xiaomi-token-plan-cn|Token Plan|c;xiaomi-token-plan-sgp|Token Plan|s;xiaomi-token-plan-ams|Token Plan|e;stepfun|Standard|c;stepfun-ai|Standard|g;stepfun-step-plan|Step Plan|c;stepfun-ai-step-plan|Step Plan|g;zai|Z.AI|p;zai-coding-plan|Z.AI Coding Plan|p;zhipu|Zhipu AI|c;zhipu-coding-plan|Zhipu AI Coding Plan|c;volcengine-ark|Ark|c;volcengine-coding-plan|Ark Coding Plan|c;volcengine-agent-plan|Ark Agent Plan|c;MiniMax|Standard|g;MiniMax-cn|Standard|c;minimax-coding-plan|Coding Plan|p;moonshot|Standard|c;moonshot-global|Standard|g;kimi-coding-plan|Kimi Coding Plan|p;opencode|OpenCode Zen|p;opencode-go|OpenCode Go|p'
    .split(';')
    .map((r) => [r.split('|')[0]!, r.split('|').slice(1)]),
);

export const providerIdentityKeyFromIdentity = (id: Id) =>
  JSON.stringify([id.packageId, id.entryId, id.scope, id.name]);
export const providerIdentityKey = (p: Summary) => providerIdentityKeyFromIdentity(p.identity);
const isApi = (id: Id) => id.scope === 'profile' && id.packageId === API && id.entryId === API;
const isBuiltin = (id: Id) =>
  isApi(id) || (id.scope === 'profile' && id.packageId === CODEX && id.entryId === CODEX);
const bKey = (id: Id) => `${id.packageId}:${id.name}`;
const vendorOf = (id: Id) => (isBuiltin(id) ? V_MAP.get(bKey(id)) : undefined);
const isCn = (loc: string) => loc === 'zh-CN' || loc.toLowerCase().startsWith('zh-hans');
export const requiresSubscriptionRiskAck = (id: Id) => isBuiltin(id) && bKey(id) === CHATGPT;
export const providerVendorTitle = (id: Id) => vendorOf(id)?.[3] ?? null;
export const providerVendorMode = (id: Id) => vendorOf(id)?.[2] ?? null;
export const providerExternalRuntimeId = (id: Id) =>
  isBuiltin(id) ? (EXT[bKey(id)] ?? null) : null;

export function variantOptionLabel(p: Summary): string {
  const id = p.identity;
  const k = isBuiltin(id) ? bKey(id) : '';
  if (k === `${API}:openai`) return tr('API key');
  if (k === CHATGPT) return tr('ChatGPT sign-in');
  if (k === `${API}:ollama`) return tr('Local runtime');
  if (k === `${API}:ollama-cloud`) return tr('Cloud API key');
  const sp = isApi(id) ? SPECS.get(id.name) : undefined;
  if (!sp) return providerLabel(p.label);
  const plan = sp[0] === 'Standard' ? tr('Standard') : sp[0]!;
  if (sp[1] === 'g') return tr('{plan} (Global)', { plan });
  if (sp[1] === 'c') return tr('{provider} (China)', { provider: plan });
  if (sp[1] === 's') return tr('{plan} (Singapore)', { plan });
  return sp[1] === 'e' ? tr('{plan} (Europe)', { plan }) : plan;
}

function standaloneMeta(p: Summary): [SectionId, string, string] {
  const id = p.identity;
  const auth = !p.customEndpoint && p.authentication.some((m) => m.interactive);
  const cl = p.customEndpoint || (isApi(id) && CUST_RANK.has(id.name));
  const sec: SectionId =
    auth || (isBuiltin(id) && POP_RANK.has(bKey(id))) ? 'popular' : cl ? 'customLocal' : 'all';
  if (isApi(id)) {
    const n = id.name;
    const ep = (path: string) => `${tr('Custom endpoint')} · ${path}`;
    if (n === 'openai-compatible')
      return [sec, tr('OpenAI Chat Completions'), ep('/v1/chat/completions')];
    if (n === 'openai-responses-compatible')
      return [sec, tr('OpenAI Responses'), ep('/v1/responses')];
    if (n === 'anthropic-compatible') return [sec, tr('Anthropic Messages'), ep('/v1/messages')];
    if (/^(ollama|lm-studio|localai|magpie)$/.test(n))
      return [sec, providerLabel(p.label), tr('Local runtime')];
    if (n === 'new-api' || n === 'sub2api')
      return [sec, providerLabel(p.label), tr('Self-hosted gateway')];
  }
  const d = auth ? tr('Account sign-in') : p.customEndpoint ? tr('Custom endpoint') : tr('API key');
  return [sec, providerLabel(p.label), d];
}
function foldedDesc(vid: string, vars: Summary[], def: Summary, ext?: Ext) {
  if (vid === 'openai') {
    const has = (k: string) => vars.some((i) => bKey(i.identity) === k);
    const pts = [
      has(`${API}:openai`) && tr('API key'),
      has(CHATGPT) && tr('ChatGPT sign-in'),
      ext?.name,
    ];
    return pts.filter(Boolean).join(' · ') || tr('Account sign-in');
  }
  if (vid === 'ollama')
    return vars.length > 1
      ? `${tr('Local runtime')} · ${tr('Cloud API key')}`
      : def.identity.name === 'ollama-cloud'
        ? tr('API key')
        : tr('Local runtime');
  return vars.length > 1 ? tr('API key & subscription plans') : tr('API key');
}
export function providerVendorVariants(id: Id, list: readonly Summary[]) {
  const v = vendorOf(id);
  if (!v) return [];
  const map = new Map(list.filter((i) => isBuiltin(i.identity)).map((i) => [bKey(i.identity), i]));
  const out = v[6].flatMap((k) => (map.has(k) ? [map.get(k)!] : []));
  return out.length > 1 ? out : [];
}
function buildEntries(list: readonly Summary[], loc: string, ext: readonly Ext[]) {
  const extMap = new Map(ext.map((r) => [r.id, r]));
  const buckets = new Map<string, Map<string, Summary>>();
  const out: ProviderCatalogEntry[] = [];
  for (const p of list) {
    const v = vendorOf(p.identity);
    if (v) {
      const m = buckets.get(v[0]) ?? new Map();
      m.set(bKey(p.identity), p);
      buckets.set(v[0], m);
      continue;
    }
    const [section, label, base] = standaloneMeta(p);
    const externalRuntime = extMap.get(providerExternalRuntimeId(p.identity) ?? '');
    const description = externalRuntime ? `${base} · ${externalRuntime.name}` : base;
    const aliases = ALIASES[p.identity.name] ?? '';
    const baseItem = { id: providerIdentityKey(p), section, label, description, aliases };
    out.push({ ...baseItem, defaultProvider: p, variants: [p], externalRuntime });
  }
  for (const v of VENDORS) {
    const m = buckets.get(v[0]);
    if (!m?.size) continue;
    const variants = v[6].flatMap((k) => (m.has(k) ? [m.get(k)!] : []));
    const find = (k: string) => variants.find((i) => bKey(i.identity) === k);
    const defaultProvider = find(isCn(loc) ? v[5] : v[4]) ?? find(v[4]) ?? variants[0]!;
    const externalRuntime = extMap.get(providerExternalRuntimeId(defaultProvider.identity) ?? '');
    const description = foldedDesc(v[0], variants, defaultProvider, externalRuntime);
    const baseItem = {
      id: `vendor:${v[0]}`,
      section: v[1],
      label: v[3],
      description,
      aliases: v[7],
    };
    out.push({ ...baseItem, defaultProvider, variants, externalRuntime });
  }
  return out;
}
const byLabel = (a: ProviderCatalogEntry, b: ProviderCatalogEntry, loc: string) =>
  a.label.localeCompare(b.label, loc) || a.id.localeCompare(b.id);
export function groupCatalogSections(
  list: readonly Summary[],
  loc = 'en',
  ext: readonly Ext[] = [],
) {
  const map = new Map<SectionId, ProviderCatalogEntry[]>();
  for (const e of buildEntries(list, loc, ext))
    map.set(e.section, [...(map.get(e.section) ?? []), e]);
  const titles = {
    popular: tr('Popular'),
    customLocal: tr('Custom & local'),
    all: tr('All providers'),
  };
  const rank = (s: SectionId, e: ProviderCatalogEntry) => {
    const id = e.defaultProvider.identity;
    if (s === 'popular')
      return e.id === 'vendor:openai' ? 0 : isBuiltin(id) ? (POP_RANK.get(bKey(id)) ?? 5) : 6;
    return s === 'customLocal'
      ? (CUST_RANK.get(e.id === 'vendor:ollama' ? 'ollama' : isApi(id) ? id.name : '') ?? 9)
      : 0;
  };
  return SECTIONS.flatMap((id) => {
    const entries = map.get(id);
    if (!entries?.length) return [];
    entries.sort((a, b) => rank(id, a) - rank(id, b) || byLabel(a, b, loc));
    return [{ id, label: titles[id], entries }];
  });
}
export const popularCatalogEntries = (
  list: readonly Summary[],
  loc = 'en',
  ext: readonly Ext[] = [],
) => groupCatalogSections(list, loc, ext).find((s) => s.id === 'popular')?.entries ?? [];
function variantText(v: Summary) {
  const id = v.identity;
  const sp = isApi(id) ? SPECS.get(id.name) : undefined;
  const x = `${V_KW[bKey(id)] ?? ''} ${sp?.[0] ?? ''} ${sp ? (R_KW[sp[1]!] ?? '') : ''}`;
  return `${id.name} ${v.label} ${providerLabel(v.label)} ${variantOptionLabel(v)} ${x} ${id.packageId} ${id.entryId}`.toLowerCase();
}
function resolveTarget(entry: ProviderCatalogEntry, norm: string, terms: string[], loc: string) {
  if (entry.variants.length <= 1 || entry.id === `vendor:${norm}`) return entry.defaultProvider;
  const cn = isCn(loc);
  let [best, bestScore, bestCn, defScore] = [entry.defaultProvider, -1, 0, 0];
  for (const v of entry.variants) {
    const text = variantText(v);
    const toks = text.split(/[\s./:()-]+/).filter(Boolean);
    const slug = v.identity.name.toLowerCase();
    const opt = variantOptionLabel(v).toLowerCase();
    let sc = slug === norm ? 20 : slug.startsWith(norm) || opt.startsWith(norm) ? 8 : 0;
    for (const t of terms)
      sc +=
        +toks.includes(t) * 6 + +text.includes(t) * 2 + +slug.includes(t) * 2 + +opt.includes(t);
    const cm = +(cn === (SPECS.get(v.identity.name)?.[1] === 'c'));
    if (v === entry.defaultProvider) defScore = sc;
    if (sc > bestScore || (sc === bestScore && cm > bestCn))
      [best, bestScore, bestCn] = [v, sc, cm];
  }
  return bestScore <= 0 || bestScore === defScore ? entry.defaultProvider : best;
}
export function searchCatalogEntries(
  list: readonly Summary[],
  query: string,
  loc = 'en',
  ext: readonly Ext[] = [],
) {
  const norm = query.trim().toLowerCase();
  const terms = norm.split(/\s+/).filter(Boolean);
  if (!terms.length) return [];
  return buildEntries(list, loc, ext)
    .flatMap((entry) => {
      const title = entry.label.toLowerCase();
      const er = entry.externalRuntime;
      const en = er?.name.toLowerCase() ?? '';
      const hay = [title, entry.description.toLowerCase(), entry.aliases.toLowerCase()];
      hay.push(...entry.variants.map(variantText), ...(er ? [`${er.id} ${en}`] : []));
      if (!terms.every((t) => hay.some((c) => c.includes(t)))) return [];
      const claude =
        /claude[- ]code/.test(norm) || (terms.includes('claude') && terms.includes('code'));
      const hit =
        er &&
        (er.id === 'claude'
          ? claude
          : terms.includes(er.id) || (norm.length >= 4 && en.startsWith(norm)));
      const targetExternal = hit ? er.id : null;
      const keys = entry.variants.map((v) => v.identity.name.toLowerCase());
      if (entry.aliases) keys.push(...entry.aliases.toLowerCase().split(/\s+/));
      if (er) keys.push(er.id, en);
      const rank = title.startsWith(norm)
        ? 0
        : terms.every((t) => title.includes(t))
          ? 1
          : keys.includes(norm)
            ? 2
            : keys.some((k) => k.startsWith(norm))
              ? 3
              : 4;
      const target = targetExternal
        ? entry.defaultProvider
        : resolveTarget(entry, norm, terms, loc);
      return [{ rank, entry, target, targetExternal }];
    })
    .sort((a, b) => a.rank - b.rank || byLabel(a.entry, b.entry, loc));
}
