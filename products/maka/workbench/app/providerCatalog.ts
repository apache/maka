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
type Id = Summary['identity'];
type List = readonly Summary[];
type Ext = { id: string; name: string; enabled: boolean };
export type ProviderCatalogEntry = {
  id: string;
  section: SectionId;
  label: string;
  description: string;
  defaultProvider: Summary;
  variants: Summary[];
  externalRuntime?: Ext;
};
type InternalEntry = ProviderCatalogEntry & { aliases: string };
const API = 'maka.providers';
const CHATGPT = 'maka.codex:chatgpt';
const q = (s: string) => (s.includes(':') ? s : `${API}:${s}`);
const kv = (s: string) => new Map(s.split(';').map((r) => r.split('|') as [string, string]));
const rm = (s: string, f = (k: string) => k) => new Map(s.split(' ').map((k, i) => [f(k), i]));
const POP = new Map([...rm('openai anthropic google deepseek openrouter', q), [CHATGPT, 0]]);
const CUST = rm(
  'openai-compatible openai-responses-compatible anthropic-compatible new-api sub2api ollama lm-studio localai magpie',
);
const SECTIONS: readonly SectionId[] = ['popular', 'customLocal', 'all'];
const EXT = kv(
  `${API}:openai|codex;${CHATGPT}|codex;${API}:anthropic|claude;${API}:google|antigravity`,
);
const V_RAW = `openai|popular|method|OpenAI|openai|openai|openai ${CHATGPT}|openai gpt chatgpt codex oauth subscription plus pro;ollama|customLocal|method|Ollama|ollama|ollama|ollama ollama-cloud|ollama local cloud;alibaba|all|plan|Alibaba Cloud|alibaba|alibaba-cn|alibaba alibaba-cn alibaba-coding-plan alibaba-coding-plan-cn alibaba-token-plan alibaba-token-plan-cn|qwen dashscope bailian aliyun tongyi alibaba coding plan token plan china cn;tencent|all|plan|Tencent Cloud|tencent-tokenhub|tencent-tokenhub|tencent-tokenhub tencent-coding-plan tencent-token-plan tencent-token-plan-enterprise tencent-token-plan-enterprise-intl|hunyuan tencent tokenhub coding plan token plan enterprise singapore china cn;xiaomi|all|plan|Xiaomi MiMo|xiaomi|xiaomi|xiaomi xiaomi-token-plan-cn xiaomi-token-plan-sgp xiaomi-token-plan-ams|mimo xiaomi token plan china singapore europe cn sgp ams;stepfun|all|plan|StepFun|stepfun-ai|stepfun|stepfun-ai stepfun stepfun-ai-step-plan stepfun-step-plan|stepfun step jieyue step plan china global cn;zai-zhipu|all|plan|Z.AI / Zhipu|zai|zhipu|zai zhipu zai-coding-plan zhipu-coding-plan|glm zhipu bigmodel zai z.ai coding plan china cn;volcengine|all|plan|Volcengine|volcengine-ark|volcengine-ark|volcengine-ark volcengine-coding-plan volcengine-agent-plan|doubao ark volcengine bytedance huoshan coding plan agent plan china cn;minimax|all|plan|MiniMax|MiniMax|MiniMax-cn|MiniMax MiniMax-cn minimax-coding-plan|minimax hailuo coding plan china cn;moonshot|all|plan|Moonshot AI|moonshot-global|moonshot|moonshot-global moonshot kimi-coding-plan|kimi moonshot coding plan china global cn;opencode|all|plan|OpenCode|opencode|opencode|opencode opencode-go|opencode zen go`;
const VENDORS = V_RAW.split(';').map((r) => r.split('|'));
const vVars = (v: string[]) => v[6]!.split(' ').map(q);
const V_MAP = new Map(VENDORS.flatMap((v) => vVars(v).map((k) => [k, v] as const)));
const ALIASES = kv(
  'anthropic|claude anthropic;google|gemini google palm;deepseek|deepseek r1 v3;openrouter|openrouter router gateway;openai-compatible|openai chat completions custom relay proxy vllm llama.cpp /v1/chat/completions;openai-responses-compatible|openai responses custom relay proxy /v1/responses;anthropic-compatible|anthropic claude messages custom relay proxy /v1/messages;lm-studio|lm studio lmstudio local;localai|localai local;magpie|magpie local;new-api|new api one-api relay gateway;sub2api|sub2api relay gateway;xai|grok xai x.ai',
);
const V_KW = kv(
  `${API}:openai|api key gpt;${CHATGPT}|chatgpt codex oauth subscription plus pro;${API}:ollama|local runtime;${API}:ollama-cloud|cloud api key`,
);
const R_KW = kv('p|;g|global international;c|china cn;s|singapore sgp;e|europe eu ams');
const S_RAW =
  'alibaba|Standard|g;alibaba-cn|Standard|c;alibaba-coding-plan|Coding Plan|g;alibaba-coding-plan-cn|Coding Plan|c;alibaba-token-plan|Token Plan|g;alibaba-token-plan-cn|Token Plan|c;tencent-tokenhub|TokenHub|p;tencent-coding-plan|Coding Plan|c;tencent-token-plan|Token Plan|p;tencent-token-plan-enterprise|Token Plan Enterprise|c;tencent-token-plan-enterprise-intl|Token Plan Enterprise|s;xiaomi|Standard|p;xiaomi-token-plan-cn|Token Plan|c;xiaomi-token-plan-sgp|Token Plan|s;xiaomi-token-plan-ams|Token Plan|e;stepfun|Standard|c;stepfun-ai|Standard|g;stepfun-step-plan|Step Plan|c;stepfun-ai-step-plan|Step Plan|g;zai|Z.AI|p;zai-coding-plan|Z.AI Coding Plan|p;zhipu|Zhipu AI|c;zhipu-coding-plan|Zhipu AI Coding Plan|c;volcengine-ark|Ark|c;volcengine-coding-plan|Ark Coding Plan|c;volcengine-agent-plan|Ark Agent Plan|c;MiniMax|Standard|g;MiniMax-cn|Standard|c;minimax-coding-plan|Coding Plan|p;moonshot|Standard|c;moonshot-global|Standard|g;kimi-coding-plan|Kimi Coding Plan|p;opencode|OpenCode Zen|p;opencode-go|OpenCode Go|p';
const SPECS = new Map(S_RAW.split(';').map((r) => [r.split('|')[0]!, r.split('|').slice(1)]));
export const providerIdentityKeyFromIdentity = (id: Id) =>
  JSON.stringify([id.packageId, id.entryId, id.scope, id.name]);
export const providerIdentityKey = (p: Summary) => providerIdentityKeyFromIdentity(p.identity);
const isPkg = (id: Id, p: string) =>
  id.scope === 'profile' && id.packageId === p && id.entryId === p;
const isApi = (id: Id) => isPkg(id, API);
const isBuiltin = (id: Id) => isApi(id) || isPkg(id, 'maka.codex');
const bKey = (id: Id) => `${id.packageId}:${id.name}`;
const vendorOf = (id: Id) => (isBuiltin(id) ? V_MAP.get(bKey(id)) : undefined);
const isCn = (loc: string) => loc === 'zh-CN' || loc.toLowerCase().startsWith('zh-hans');
export const requiresSubscriptionRiskAck = (id: Id) => isBuiltin(id) && bKey(id) === CHATGPT;
export const subscriptionRiskDetail = () =>
  tr(
    'This uses personal subscription OAuth rather than the official API, which may trigger rate limits or account restrictions under provider terms. Use an API key for production or heavy workloads.',
  );
export const providerVendorTitle = (id: Id) => vendorOf(id)?.[3] ?? null;
export const providerVendorMode = (id: Id) => (vendorOf(id)?.[2] as 'method' | 'plan') ?? null;
export const providerExternalRuntimeId = (id: Id) =>
  isBuiltin(id) ? (EXT.get(bKey(id)) ?? null) : null;
export function variantOptionLabel(p: Summary): string {
  const k = isBuiltin(p.identity) ? bKey(p.identity) : '';
  if (k === `${API}:openai`) return tr('API key');
  if (k === CHATGPT) return tr('ChatGPT sign-in');
  if (k === `${API}:ollama`) return tr('Local runtime');
  if (k === `${API}:ollama-cloud`) return tr('Cloud API key');
  const sp = isApi(p.identity) ? SPECS.get(p.identity.name) : undefined;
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
  const cl = p.customEndpoint || (isApi(id) && CUST.has(id.name));
  const sec: SectionId =
    auth || (isBuiltin(id) && POP.has(bKey(id))) ? 'popular' : cl ? 'customLocal' : 'all';
  const lbl = providerLabel(p.label);
  const ep = (x: string) => `${tr('Custom endpoint')} · /v1/${x}`;
  if (isApi(id)) {
    const n = id.name;
    if (n === 'openai-compatible')
      return [sec, tr('OpenAI Chat Completions'), ep('chat/completions') + ' · OpenAI Realtime'];
    if (n === 'modelbest') return [sec, lbl, tr('Live interaction')];
    if (n === 'openai-responses-compatible') return [sec, tr('OpenAI Responses'), ep('responses')];
    if (n === 'anthropic-compatible') return [sec, tr('Anthropic Messages'), ep('messages')];
    if (/^(ollama|lm-studio|localai|magpie)$/.test(n)) return [sec, lbl, tr('Local runtime')];
    if (n === 'new-api' || n === 'sub2api') return [sec, lbl, tr('Self-hosted gateway')];
  }
  const d = auth ? tr('Account sign-in') : p.customEndpoint ? tr('Custom endpoint') : tr('API key');
  return [sec, lbl, d];
}
function foldedDesc(vid: string, vars: Summary[], def: Summary, ext?: Ext) {
  if (vid === 'openai') {
    const has = (k: string) => vars.some((i) => bKey(i.identity) === k);
    const pts = [has(`${API}:openai`) && tr('API key'), has(CHATGPT) && tr('ChatGPT sign-in')];
    return [...pts, ext?.name].filter(Boolean).join(' · ') || tr('Account sign-in');
  }
  if (vid !== 'ollama') return vars.length > 1 ? tr('API key & subscription plans') : tr('API key');
  if (vars.length > 1) return `${tr('Local runtime')} · ${tr('Cloud API key')}`;
  return def.identity.name === 'ollama-cloud' ? tr('API key') : tr('Local runtime');
}
export function providerVendorVariants(id: Id, list: List) {
  const v = vendorOf(id);
  if (!v) return [];
  const map = new Map(list.filter((i) => isBuiltin(i.identity)).map((i) => [bKey(i.identity), i]));
  const out = vVars(v).flatMap((k) => (map.has(k) ? [map.get(k)!] : []));
  return out.length > 1 ? out : [];
}
function buildEntries(list: List, loc: string, ext: readonly Ext[]) {
  const extMap = new Map(ext.map((r) => [r.id, r]));
  const buckets = new Map<string, Map<string, Summary>>();
  const out: InternalEntry[] = [];
  for (const p of list) {
    const v = vendorOf(p.identity);
    if (v) buckets.set(v[0]!, (buckets.get(v[0]!) ?? new Map()).set(bKey(p.identity), p));
    else {
      const [section, label, base] = standaloneMeta(p);
      const er = extMap.get(providerExternalRuntimeId(p.identity) ?? '');
      const aliases = isApi(p.identity) ? (ALIASES.get(p.identity.name) ?? '') : '';
      const description = er ? `${base} · ${er.name}` : base;
      const e = { id: providerIdentityKey(p), section, label, description, aliases };
      out.push({ ...e, defaultProvider: p, variants: [p], externalRuntime: er });
    }
  }
  for (const v of VENDORS) {
    const m = buckets.get(v[0]!);
    if (!m?.size) continue;
    const variants = vVars(v).flatMap((k) => (m.has(k) ? [m.get(k)!] : []));
    const pick = (k: string) => variants.find((i) => bKey(i.identity) === k);
    const def = pick(q(isCn(loc) ? v[5]! : v[4]!)) ?? pick(q(v[4]!)) ?? variants[0]!;
    const er = extMap.get(providerExternalRuntimeId(def.identity) ?? '');
    const description = foldedDesc(v[0]!, variants, def, er);
    const e = { id: `vendor:${v[0]}`, section: v[1] as SectionId, label: v[3]!, description };
    out.push({ ...e, aliases: v[7]!, defaultProvider: def, variants, externalRuntime: er });
  }
  return out;
}
const byLabel = (a: ProviderCatalogEntry, b: ProviderCatalogEntry, loc: string) =>
  a.label.localeCompare(b.label, loc) || a.id.localeCompare(b.id);
export function groupCatalogSections(list: List, loc = 'en', ext: readonly Ext[] = []) {
  const map = new Map<SectionId, ProviderCatalogEntry[]>();
  for (const e of buildEntries(list, loc, ext))
    map.set(e.section, [...(map.get(e.section) ?? []), e]);
  const title = (id: SectionId) =>
    id === 'popular' ? tr('Popular') : id === 'all' ? tr('All providers') : tr('Custom & local');
  const rank = (s: SectionId, e: ProviderCatalogEntry) => {
    const id = e.defaultProvider.identity;
    if (s === 'popular')
      return e.id === 'vendor:openai' ? 0 : isBuiltin(id) ? (POP.get(bKey(id)) ?? 5) : 6;
    return s === 'customLocal'
      ? (CUST.get(e.id === 'vendor:ollama' ? 'ollama' : isApi(id) ? id.name : '') ?? 9)
      : 0;
  };
  return SECTIONS.flatMap((id) => {
    const entries = map.get(id);
    if (!entries?.length) return [];
    entries.sort((a, b) => rank(id, a) - rank(id, b) || byLabel(a, b, loc));
    return [{ id, label: title(id), entries }];
  });
}
export const popularCatalogEntries = (list: List, loc = 'en', ext: readonly Ext[] = []) =>
  groupCatalogSections(list, loc, ext).find((s) => s.id === 'popular')?.entries ?? [];
function variantText(v: Summary) {
  const id = v.identity;
  const sp = isApi(id) ? SPECS.get(id.name) : undefined;
  const x = `${V_KW.get(bKey(id)) ?? ''} ${sp?.[0] ?? ''} ${sp ? (R_KW.get(sp[1]!) ?? '') : ''}`;
  const lbl = `${v.label} ${providerLabel(v.label)} ${variantOptionLabel(v)}`;
  return `${id.name} ${lbl} ${x} ${id.packageId} ${id.entryId}`.toLowerCase();
}
function resolveTarget(e: ProviderCatalogEntry, norm: string, terms: string[], loc: string) {
  if (e.variants.length <= 1 || e.id === `vendor:${norm}`) return e.defaultProvider;
  const cn = isCn(loc);
  let [best, bestSc, bestCn, defSc] = [e.defaultProvider, -1, 0, 0];
  for (const v of e.variants) {
    const text = variantText(v);
    const toks = text.split(/[\s./:()-]+/).filter(Boolean);
    const [slug, opt] = [v.identity.name.toLowerCase(), variantOptionLabel(v).toLowerCase()];
    let sc = slug === norm ? 20 : slug.startsWith(norm) || opt.startsWith(norm) ? 8 : 0;
    for (const t of terms)
      sc +=
        +toks.includes(t) * 6 + +text.includes(t) * 2 + +slug.includes(t) * 2 + +opt.includes(t);
    const cm = +(cn === (SPECS.get(v.identity.name)?.[1] === 'c'));
    if (v === e.defaultProvider) defSc = sc;
    if (sc > bestSc || (sc === bestSc && cm > bestCn)) [best, bestSc, bestCn] = [v, sc, cm];
  }
  return bestSc <= 0 || bestSc === defSc ? e.defaultProvider : best;
}
export function searchCatalogEntries(list: List, q: string, loc = 'en', ext: readonly Ext[] = []) {
  const norm = q.trim().toLowerCase();
  const terms = norm.split(/\s+/).filter(Boolean);
  if (!terms.length) return [];
  const cc = /claude[- ]code/.test(norm) || (terms.includes('claude') && terms.includes('code'));
  return buildEntries(list, loc, ext)
    .flatMap((entry) => {
      const [title, er] = [entry.label.toLowerCase(), entry.externalRuntime];
      const en = er?.name.toLowerCase() ?? '';
      const hay = [title, entry.description.toLowerCase(), entry.aliases.toLowerCase()];
      hay.push(...entry.variants.map(variantText), ...(er ? [`${er.id} ${en}`] : []));
      if (!terms.every((t) => hay.some((c) => c.includes(t)))) return [];
      const extHit = er && (terms.includes(er.id) || (norm.length >= 4 && en.startsWith(norm)));
      const targetExternal = er && (er.id === 'claude' ? cc : extHit) ? er.id : null;
      const keys = entry.variants.map((v) => v.identity.name.toLowerCase());
      if (entry.aliases) keys.push(...entry.aliases.toLowerCase().split(/\s+/));
      if (er) keys.push(er.id, en);
      const tHit = terms.every((t) => title.includes(t));
      const kPre = keys.some((k) => k.startsWith(norm));
      const r = [title.startsWith(norm), tHit, keys.includes(norm), kPre].indexOf(true);
      const target = targetExternal
        ? entry.defaultProvider
        : resolveTarget(entry, norm, terms, loc);
      return [{ rank: r < 0 ? 4 : r, entry, target, targetExternal }];
    })
    .sort((a, b) => a.rank - b.rank || byLabel(a.entry, b.entry, loc));
}
