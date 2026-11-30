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

import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

const root = new URL('../app/', import.meta.url);
const mod = `export const tr=(k,v)=>v?k.replace(/\\{(\\w+)\\}/g,(_,n)=>v[n]):k;`;
const hooks = registerHooks({
  resolve(spec, ctx, next) {
    if (ctx.parentURL?.startsWith(root.href) && spec === './locale')
      return { url: `data:text/javascript,${encodeURIComponent(mod)}`, shortCircuit: true };
    const rel = ctx.parentURL?.startsWith(root.href) && spec.startsWith('.');
    return rel && !/\.\w+$/.test(spec) ? next(`${spec}.ts`, ctx) : next(spec, ctx);
  },
});
const cat = await import(new URL('providerCatalog.ts', root));
const { providerLabel } = await import(new URL('settingsLabels.ts', root));
hooks.deregister();

const eq = assert.deepEqual;
const EXT = ['codex|Codex', 'claude|Claude Code', 'antigravity|Antigravity'].map((r) => {
  const [id, name] = r.split('|');
  return { id, name, enabled: false };
});
const ROWS =
  'chatgpt|ChatGPT Subscription|i|maka.codex;openai|OpenAI;anthropic|Anthropic;google|Google Gemini;deepseek|DeepSeek;openrouter|OpenRouter;openai-compatible|Chat Completions|c;openai-responses-compatible|Responses|c;anthropic-compatible|Anthropic Messages|c;new-api|New API|c;ollama|Ollama;ollama-cloud|Ollama Cloud;magpie|Magpie;alibaba|Alibaba;alibaba-cn|Alibaba (China);alibaba-coding-plan|Alibaba Coding Plan;alibaba-coding-plan-cn|Alibaba Coding Plan (China);alibaba-token-plan|Alibaba Token Plan;alibaba-token-plan-cn|Alibaba Token Plan (China);MiniMax|MiniMax;MiniMax-cn|MiniMax 中国站;minimax-coding-plan|MiniMax Coding Plan;moonshot|Moonshot;moonshot-global|Moonshot Global;kimi-coding-plan|Kimi Coding Plan;zai|Z.AI;zhipu|Zhipu AI (China);zai-coding-plan|Z.AI Coding Plan;mistral|Mistral;acme-sso|Acme SSO|i|acme.plugin;acme-relay|Acme Relay|c|acme.plugin;acme-api|Acme API||acme.plugin';
const SAMPLE = ROWS.split(';').map((row) => {
  const [name, label, f = '', pkg = 'maka.providers'] = row.split('|');
  const i = f.includes('i');
  const id = { packageId: pkg, entryId: pkg, scope: 'profile', name };
  const auth = [{ label: i ? `Sign in with ${label}` : 'API key', interactive: i }];
  return { identity: id, label, customEndpoint: f.includes('c'), authentication: auth };
});
const idOf = (n) => SAMPLE.find((p) => p.identity.name === n).identity;
const defs = (sec) => sec.entries.map((e) => e.defaultProvider.identity.name);

test('taxonomy, folded vendors & external agents, and ranked search', () => {
  const s = cat.groupCatalogSections(SAMPLE, 'en', EXT);
  const c1 = 'openai-compatible openai-responses-compatible anthropic-compatible';
  eq(
    s.map((x) => x.id),
    ['popular', 'customLocal', 'all'],
  );
  eq(defs(s[0]), 'openai anthropic google deepseek openrouter acme-sso'.split(' '));
  eq(defs(s[1]), `${c1} new-api ollama magpie acme-relay`.split(' '));
  eq(
    s[2].entries.map((e) => e.label),
    'Acme API|Alibaba Cloud|MiniMax|Mistral|Moonshot AI|Z.AI / Zhipu'.split('|'),
  );
  const d0 = s[0].entries.slice(0, 3).map((e) => e.description);
  const d1 = s[1].entries.map((e) => e.description);
  eq(d0, ['API key · ChatGPT sign-in · Codex', 'API key · Claude Code', 'API key · Antigravity']);
  eq(cat.groupCatalogSections(SAMPLE, 'en')[0].entries[0].description, 'API key · ChatGPT sign-in');
  const eps = ['/v1/chat/completions', '/v1/responses', '/v1/messages'];
  assert.ok(eps.every((p, i) => d1[i].includes(p)));
  eq(d1[4], 'Local runtime · Cloud API key');
  const m = (ns, fn) => ns.split(' ').map((n) => fn(idOf(n)));
  const extR = m('openai anthropic google deepseek', cat.providerExternalRuntimeId);
  eq(extR, ['codex', 'claude', 'antigravity', null]);
  eq(providerLabel('MiniMax 中国站'), 'MiniMax (China)');
  eq(cat.providerVendorTitle(idOf('chatgpt')), 'OpenAI');
  eq(m('chatgpt ollama-cloud alibaba', cat.providerVendorMode), ['method', 'method', 'plan']);
  eq(m('chatgpt openai', cat.requiresSubscriptionRiskAck), [true, false]);
  const vc = m('openai ollama alibaba', (i) => cat.providerVendorVariants(i, SAMPLE).length);
  eq(vc, [2, 2, 6]);
  const keys = s.flatMap((x) => x.entries.flatMap((e) => e.variants.map(cat.providerIdentityKey)));
  const cn = cat.groupCatalogSections(SAMPLE, 'zh-CN')[2].entries;
  const cnDef = (id) => cn.find((e) => e.id === id).defaultProvider.identity.name;
  eq([keys.length, new Set(keys).size], [SAMPLE.length, SAMPLE.length]);
  eq([cnDef('vendor:alibaba'), cnDef('vendor:minimax')], ['alibaba-cn', 'MiniMax-cn']);
  eq(cat.groupCatalogSections([SAMPLE[10]], 'en')[0].id, 'customLocal');
  eq(cat.popularCatalogEntries([SAMPLE[10]], 'en').length, 0);

  const find = (q, loc = 'en') => cat.searchCatalogEntries(SAMPLE, q, loc, EXT);
  const top3 = find('open').slice(0, 3);
  const l3 = top3.map((x) => x.entry.label);
  eq(l3, ['OpenAI', 'OpenAI Chat Completions', 'OpenAI Responses']);
  const cases =
    'openai=openai=;gpt=openai=;chatgpt=chatgpt=;oauth=chatgpt=;subscription=chatgpt=;codex=openai=codex;claude=anthropic=;claude code=anthropic=claude;antigravity=google=antigravity;ollama=ollama=;ollama cloud=ollama-cloud=;vllm=openai-compatible=;qwen=alibaba=;moonshot=moonshot-global=;alibaba=alibaba-cn==zh-CN;alibaba global=alibaba==zh-CN;alibaba cn=alibaba-cn=;zhipu=zhipu=;kimi=kimi-coding-plan=';
  for (const row of cases.split(';')) {
    const [q, exp, exId, loc] = row.split('=');
    const x = find(q, loc || 'en')[0];
    eq([x?.target.identity.name, x?.targetExternal ?? ''], [exp, exId], q);
  }
  assert.ok('o g a an c co'.split(' ').every((q) => find(q).every((hit) => !hit.targetExternal)));
  const byId = (q, id) => find(q).find((x) => x.entry.id === id)?.target.identity.name;
  eq(byId('cloud', 'vendor:ollama'), 'ollama-cloud');
  eq(byId('coding plan', 'vendor:alibaba'), 'alibaba-coding-plan');
});
