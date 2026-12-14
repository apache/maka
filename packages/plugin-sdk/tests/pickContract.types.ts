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

import {
  contracts,
  decisionsApiImport,
  decisionsApiStatusImport,
  pickContract,
  type ServiceContract,
} from '@maka-agent/plugin-sdk';

export const agentSubset = pickContract(contracts.agent, ['watch', 'sessionRead']);
export const watchMethod = agentSubset.interface.methods.watch;
export const narrowedFurther = pickContract(agentSubset, ['watch']);

// @ts-expect-error omitted method must not exist on narrowed built-in contract type
export const omittedOnAgent = agentSubset.interface.methods.create;

// @ts-expect-error re-picking a method already dropped from agentSubset must be rejected
export const repickDropped = pickContract(agentSubset, ['create']);

const customLiteral = {
  name: 'example.Custom',
  version: 1,
  transport: 'remote',
  interface: {
    kind: 'service',
    methods: {
      alpha: {
        mode: 'query',
        input: { type: 'object' },
        output: { type: 'object' },
        resources: {},
      },
      beta: {
        mode: 'query',
        input: { type: 'object' },
        output: { type: 'object' },
        resources: {},
      },
    },
  },
} as const;

export const customPicked = pickContract(customLiteral, ['alpha']);
export const alphaMethod = customPicked.interface.methods.alpha;

// @ts-expect-error omitted method must not exist on narrowed custom literal contract
export const omittedCustom = customPicked.interface.methods.beta;

// @ts-expect-error unknown key on custom literal contract must be rejected
export const unknownCustom = pickContract(customLiteral, ['gamma']);

export function pickDynamicUnion(key: 'alpha' | 'beta') {
  const picked = pickContract(customLiteral, [key]);
  // @ts-expect-error dynamic union key must be optional on the narrowed result
  const unsafeMode: string = picked.interface.methods.alpha.mode;
  return { picked, unsafeMode };
}

export function pickTupleUnion(flag: boolean) {
  const names = flag ? (['alpha'] as const) : (['beta'] as const);
  const picked = pickContract(customLiteral, names);
  // @ts-expect-error branch-only key must not be directly accessible without narrowing
  const unsafeMode: string = picked.interface.methods.alpha.mode;
  return { picked, unsafeMode };
}

export function pickWithVariadicRest(extra: 'beta'[]) {
  const picked = pickContract(customLiteral, ['alpha', ...extra]);
  const definiteMode: string = picked.interface.methods.alpha.mode;
  // @ts-expect-error variadic rest element may be empty and must be optional
  const unsafeRestMode: string = picked.interface.methods.beta.mode;
  return { picked, definiteMode, unsafeRestMode };
}

export function pickFromWideContract(contract: ServiceContract) {
  return pickContract(contract, ['dynamicMethod']);
}

// @ts-expect-error empty method list must be rejected
export const invalidEmpty = pickContract(contracts.agent, []);

// Large real-world subset (60 Agent methods) must typecheck without hitting TS2589.
export const largeAgentSubset = pickContract(contracts.agent, [
  'activateCheckpoint',
  'agentRole',
  'attachmentImage',
  'attachmentIsImage',
  'automaticMemory',
  'botOutbox',
  'catalog',
  'changeGoal',
  'changeMemory',
  'changeSession',
  'changeSessionWorkspace',
  'checklist',
  'checkpointReceipt',
  'codeDefinition',
  'codeHover',
  'codeReferences',
  'compact',
  'compactionPrompt',
  'computerApps',
  'context',
  'continuationAvailability',
  'continueRun',
  'create',
  'declineProjectMcp',
  'deleteGitHubToken',
  'deleteRole',
  'deliverRootOperation',
  'diagnostics',
  'directories',
  'editQueue',
  'execution',
  'executorSetup',
  'executors',
  'externalAgents',
  'externalUsageLimits',
  'extractMemories',
  'fileCandidates',
  'fork',
  'forkReceipt',
  'gitCompare',
  'gitCompareDiff',
  'gitDiff',
  'gitRevisions',
  'gitStatus',
  'gitWorkspaceDiff',
  'githubCommentPullRequest',
  'githubPullRequestDetail',
  'githubPullRequestFileDiff',
  'githubPullRequests',
  'githubReplyComment',
  'githubSubmitReview',
  'globalInstructions',
  'goal',
  'history',
  'historyCheckpointHead',
  'historyCheckpointLoadReceipt',
  'historyImages',
  'historyLandmarks',
  'historyPrompt',
  'historyRequests',
]);
export const largeAgentAsContract: { contract: ServiceContract } = { contract: largeAgentSubset };

// @ts-expect-error unknown method name must be rejected
export const invalidMethod = pickContract(contracts.agent, ['nonexistentAgentMethod']);

export const decisionsStatusOnly: { contract: ServiceContract } = decisionsApiStatusImport;
export const decisionsRuntime: { contract: ServiceContract } = decisionsApiImport;
// @ts-expect-error status-only probe import must not expose evaluate
export const statusRejectsEvaluate = pickContract(decisionsApiStatusImport.contract, ['evaluate']);
// @ts-expect-error runtime import must not expose admin save
export const runtimeRejectsSave = pickContract(decisionsApiImport.contract, ['save']);
