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

/** Application authoring types. Runtime admission remains in Rust. */
export type * from './generated/runtime.js';
export type { ServiceMethods } from './generated/methods.js';
export { contracts } from './contracts.js';
export {
  pickContract,
  type ContractMethodName,
  type PickedContract,
  type ServiceContract,
} from './contract-subset.js';
export {
  decisionsApiImport,
  decisionsApiStatusImport,
  probeDecisionModel,
} from './decisions.js';
export { configurations } from './configurations.js';
export type * from './workbench.js';
export type * from './stage.js';
export { defineUiViewContract } from './workbench.js';
export * as rtc from './rtc.js';
export type * from './rtc.js';
export {
  SpaceClientBridge,
  SpaceHostRuntime,
  createSpaceClient,
  createSpaceModelShareClient,
  type SpaceCreateInvite,
  type SpaceModelShareClient,
  type SpaceModelShareCommand,
  type SpaceModelShareResult,
  type SpaceShareableModels,
  type SpaceShareSummary,
  type SpaceShareSource,
  defineSpace,
  type DefinedSpace,
  type DelegatedAuthorityConfig,
  type PolicyParams,
  type GlobalSpaceBridge,
  type MemberRole,
  type SpaceActDispatchResult,
  type SpaceActRequest,
  type SpaceActionContext,
  type SpaceActionErrorCode,
  type SpaceActionHandler,
  type SpaceActionOutcome,
  type SpaceAgentConfig,
  type SpaceClientActionResult,
  type SpaceDatagramPacket,
  type SpaceDefinition,
  type SpaceDispatchEnvelope,
  type SpaceEvent,
  type SpaceGuestToHostMessage,
  type SpaceHostRuntimeOptions,
  type SpaceHostToGuestMessage,
  type SpaceLegalAction,
  type SpaceProjection,
  type SpaceSeat,
  type SpaceSeatKind,
  type SpaceUiRuntime,
} from './space.js';
export {
  SPACE_BRIDGE_ENVELOPE_MARKER,
  SPACE_WEB_SCHEME,
  SpaceAssetAssembler,
  buildSpaceWebUrl,
  buildWebViewSpaceBridgeScript,
  decodeBytesBase64,
  encodeBytesBase64,
  encodeHostToWebViewBinary,
  encodeHostToWebViewContext,
  encodeHostToWebViewMessage,
  parseWebViewToHostEnvelope,
  type SpaceAssetChunkFrame,
  type SpaceWebViewBridge,
  type SpaceWebViewGuestEvent,
  type SpaceWebViewHostContext,
  type SpaceWebViewHostEnvelope,
} from './space-webview-bridge.js';
export {
  GpuDevice,
  GpuScene,
  createBoxMesh,
  createCapsuleMesh,
  createSphereMesh,
  createTileGridMesh,
  mat4Identity,
  mat4LookAt,
  mat4Multiply,
  mat4Ortho,
  mat4Perspective,
  mat4TRS,
  type GpuBinaryData,
  type GpuBindGroupDescriptor,
  type GpuBindGroupEntry,
  type GpuBufferUsage,
  type GpuCommand,
  type GpuCommandBatch,
  type GpuCompareFunction,
  type GpuComputeOp,
  type GpuFrameDescriptor,
  type GpuPassDescriptor,
  type GpuRenderOp,
  type GpuRenderPipelineDescriptor,
  type GpuTextureFormat,
  type GpuTextureUsage,
  type GpuTopology,
  type GpuVertexAttribute,
  type GpuVertexBufferLayout,
  type GpuVertexFormat,
  type Mat4,
  type OrthographicCamera,
  type PerspectiveCamera,
  type RgbaColor,
  type SceneAmbientLight,
  type SceneCamera,
  type SceneDirectionalLight,
  type SceneMeshData,
  type SceneMeshTransform,
  type SceneSprite,
  type Vec3,
} from './gpu.js';
export {
  SUPPORTED_LOCALES,
  createI18n,
  formatMessage,
  formatNumber,
  negotiateLocale,
  negotiateSingleLocale,
  normalizeLocaleTag,
  pluralCategory,
  resolveDisplayText,
  resolveLocale,
  resolveLocalizedPresentation,
  type LocaleCatalogBundle,
  type LocaleMessages,
  type PartialLocaleMessages,
  type PluralCategory,
  type SupportedLocaleInfo,
  type SupportedLocaleTag,
} from './i18n.js';

import type {
  HostRequest,
  CallerIntent,
  HostObservation,
  OperationReply,
  ResourceMetadata,
  StateRecord,
  StatePage,
} from './generated/runtime.js';

export interface HostFetchResponse {
  status: number;
  ok: boolean;
  headers: Record<string, string>;
  body: string;
}

export type HostWebSocketMessage =
  | { kind: 'text'; data: string }
  | { kind: 'binary'; data: string }
  | { kind: 'closed'; code: number | null; reason: string | null };

export type HostProcessEvent =
  | { kind: 'stdout' | 'stderr'; data: string; binary: boolean }
  | { kind: 'exit'; code: number | null; success: boolean };

export type HostSubscriptionStep = { done: false; value: unknown } | { done: true };

export type HostMutationStep =
  | { kind: 'progress'; value: unknown }
  | { kind: 'finished'; reply: OperationReply };

/**
 * Host capability handle provided both per-request (`context`) and for the
 * lifetime of a plugin activation (`activate(configuration, host)`).
 */
export interface RequestContext {
  invoke(request: Extract<HostRequest, { operation: 'stateRead' }>): Promise<StateRecord | null>;
  invoke(request: Extract<HostRequest, { operation: 'stateScan' }>): Promise<StatePage>;
  invoke(request: Extract<HostRequest, { operation: 'stateWrite' }>): Promise<StateRecord[]>;
  /** Seal final state writes; return this same value from the callback. No later Host requests. */
  invoke<T>(
    request: Extract<HostRequest, { operation: 'completeState' }> & { value: T },
  ): Promise<T>;
  invoke(request: Extract<HostRequest, { operation: 'emit' }>): Promise<null>;
  invoke(request: Extract<HostRequest, { operation: 'waitCancelled' }>): Promise<null>;
  invoke(request: Extract<HostRequest, { operation: 'mutate' }>): Promise<OperationReply>;
  invoke(
    request: Extract<HostRequest, { operation: 'subscribe' }>,
  ): Promise<{ subscriptionId: number }>;
  invoke(
    request: Extract<HostRequest, { operation: 'subscriptionNext' }>,
  ): Promise<HostSubscriptionStep>;
  invoke(request: Extract<HostRequest, { operation: 'subscriptionClose' }>): Promise<null>;
  invoke(
    request: Extract<HostRequest, { operation: 'beginMutation' }>,
  ): Promise<{ mutationId: number }>;
  invoke(request: Extract<HostRequest, { operation: 'mutationNext' }>): Promise<HostMutationStep>;
  invoke(request: Extract<HostRequest, { operation: 'mutationCancel' }>): Promise<null>;
  invoke(request: Extract<HostRequest, { operation: 'recover' }>): Promise<OperationReply>;
  invoke(
    request: Extract<HostRequest, { operation: 'lookupIntent' }>,
  ): Promise<CallerIntent | null>;
  invoke(request: Extract<HostRequest, { operation: 'metadata' }>): Promise<ResourceMetadata>;
  invoke(request: Extract<HostRequest, { operation: 'read' }>): Promise<number[]>;
  invoke(request: Extract<HostRequest, { operation: 'fetch' }>): Promise<HostFetchResponse>;
  invoke(
    request: Extract<HostRequest, { operation: 'webSocketConnect' }>,
  ): Promise<{ socketId: number; protocol: string | null }>;
  invoke(request: Extract<HostRequest, { operation: 'webSocketSend' }>): Promise<null>;
  invoke(
    request: Extract<HostRequest, { operation: 'webSocketRecv' }>,
  ): Promise<HostWebSocketMessage>;
  invoke(request: Extract<HostRequest, { operation: 'webSocketClose' }>): Promise<null>;
  invoke(
    request: Extract<HostRequest, { operation: 'processSpawn' }>,
  ): Promise<{ processId: number; pid: number }>;
  invoke(request: Extract<HostRequest, { operation: 'processWrite' }>): Promise<null>;
  invoke(request: Extract<HostRequest, { operation: 'processRead' }>): Promise<HostProcessEvent>;
  invoke(request: Extract<HostRequest, { operation: 'processKill' }>): Promise<null>;
  invoke(request: HostRequest): Promise<unknown>;
}

export type HostInstanceContext = RequestContext;

export type HostService = Record<
  string,
  (input: unknown, observation: HostObservation, context: RequestContext) => unknown
>;

export { nativeImplementations } from './native.js';
export * from './workbench-views.js';
