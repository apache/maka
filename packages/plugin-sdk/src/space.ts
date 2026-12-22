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

import type { ServiceMethods } from './generated/methods.js';
import type {
  AudioLevel,
  MediaTrack,
  RoomMedia,
  SpaceMediaCommand,
  SpaceMediaEvent,
} from './rtc.js';

export type MemberRole = 'seat' | 'audience';

export type SpaceUiRuntime = 'nsh' | 'webview';

export type SpaceSeatKind = 'human' | 'agent';

export interface SpaceSeat {
  seatId: string;
  actorId: string;
  memberId: string;
  displayName: string;
  kind: SpaceSeatKind;
  isSelf?: boolean;
}

export interface SpaceLegalAction {
  action: string;
  description?: string;
  schema?: Record<string, unknown>;
  constraints?: Record<string, unknown>;
}

export interface SpaceProjection<View = unknown> {
  view: View;
  legalActions: SpaceLegalAction[];
  turn: string;
}

export interface SpaceEvent {
  kind: string;
  payload?: unknown;
  audience?: 'all' | readonly string[];
}

export interface SpaceDatagramPacket {
  recipients: 'all' | string[];
  bytes: Uint8Array;
}

export interface SpaceActionOutcome {
  ok?: boolean;
  result?: unknown;
  error?: string;
  events?: SpaceEvent[];
  wake?: string[];
}

export interface SpaceActionContext {
  roomId: string;
  spaceId: string;
  now(): number;
  emit(kind: string, payload?: unknown, audience?: 'all' | readonly string[]): void;
  sendDatagram(recipients: 'all' | readonly string[], bytes: Uint8Array): void;
}

export interface SpaceActionHandler<State, Input = Record<string, unknown>> {
  description: string;
  schema: Record<string, unknown>;
  handle(
    state: State,
    seat: SpaceSeat,
    input: Input,
    ctx: SpaceActionContext,
  ): SpaceActionOutcome | void;
}

export interface SpaceAgentConfig {
  wakeupOn?: string[];
}

export interface DelegatedAuthorityConfig {
  routes: {
    directAddrs: string[];
    relays: { url: string; quicPort?: number; certSha256?: string }[];
  };
}

export type PolicyParams = Record<string, unknown>;

export interface SpaceDefinition<
  State = unknown,
  Config = Record<string, unknown>,
  View = unknown,
> {
  id?: string;
  uiRuntime?: SpaceUiRuntime;
  uiEntry?: string;
  initialState(config: Config): State;
  projectForSeat(state: State, seat: SpaceSeat): SpaceProjection<View>;
  actions: Record<string, SpaceActionHandler<State, any>>;
  onJoin?(state: State, seat: SpaceSeat, ctx: SpaceActionContext): SpaceActionOutcome | void;
  onLeave?(state: State, seat: SpaceSeat, ctx: SpaceActionContext): SpaceActionOutcome | void;
  onDatagram?(state: State, seat: SpaceSeat, bytes: Uint8Array, ctx: SpaceActionContext): void;
  onBinaryTick?(state: State, previousAction: Uint8Array): Uint8Array;
  onPolicyTick?(observation: Uint8Array, params: Readonly<PolicyParams>): Uint8Array;
  policyParams?(state: State): PolicyParams;
  agent?: SpaceAgentConfig;
}

type Settings = ServiceMethods['settings'];
type ShareScope = Settings['createModelShareInvite']['input']['scope'];

export interface SpaceShareableModels {
  connections: {
    connectionId: string;
    connectionName: string;
    models: { id: string; label: string }[];
  }[];
  externalAgents: { id: string; name: string }[];
}

interface ShareLimits {
  tokenLimit?: number | null;
  expiresAtMs?: number | null;
}

export function validateSpaceShareLimits(input: ShareLimits): void {
  for (const key of ['tokenLimit', 'expiresAtMs'] as const) {
    const value = input[key];
    if (
      value != null &&
      (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0)
    ) {
      throw new Error(`${key} must be positive`);
    }
  }
}

export type SpaceCreateInvite = ShareLimits & { label?: string } & (
    | { scopes: ShareScope; models?: never }
    | { models: { connectionId: string; modelId: string }[]; scopes?: never }
  );

export interface SpaceShareSummary {
  shareId: string;
  label: string;
  tokenLimit: number | null;
  tokensUsed: number;
  expiresAtMs: number | null;
  status: Settings['createModelShareInvite']['output']['status'];
}

export interface SpaceShareSource extends SpaceShareSummary {
  sourceId: string;
  providerName: string;
  connectionStatus: Settings['connectModelShare']['output']['connectionStatus'];
}

export interface SpaceModelShareClient {
  listShareableModels(): Promise<SpaceShareableModels>;
  createInvite(input: SpaceCreateInvite): Promise<SpaceShareSummary & { inviteToken: string }>;
  updateShareLimit(input: ShareLimits & { shareId: string }): Promise<SpaceShareSummary>;
  acceptInvite(input: { inviteToken: string }): Promise<SpaceShareSource>;
  listShares(): Promise<{ shares: SpaceShareSummary[]; sources: SpaceShareSource[] }>;
  revokeShare(input: { shareId: string }): Promise<{ revoked: boolean }>;
}

export type SpaceModelShareCommand = {
  [K in keyof SpaceModelShareClient]: Parameters<SpaceModelShareClient[K]> extends [infer Input]
    ? { op: K; input: Input }
    : { op: K };
}[keyof SpaceModelShareClient];

export type SpaceModelShareResult = { type: 'model_share_result'; requestId: string } & (
  | { ok: true; data: Awaited<ReturnType<SpaceModelShareClient[keyof SpaceModelShareClient]>> }
  | { ok: false; error: string }
);

export type SpaceHostToGuestMessage<View = unknown> =
  | SpaceModelShareResult
  | { type: 'media_result'; requestId: string; result: unknown }
  | { type: 'media_result'; requestId: string; error: string }
  | { type: 'media_event'; event: SpaceMediaEvent }
  | {
      type: 'snapshot';
      spaceId: string;
      seat: SpaceSeat;
      members: SpaceSeat[];
      role?: MemberRole;
      audienceCount?: number;
      view: View;
      legalActions: SpaceLegalAction[];
      turn: string;
    }
  | {
      type: 'action_result';
      requestId?: string;
      ok: boolean;
      result?: unknown;
      error?: string;
      code?: SpaceActionErrorCode;
      currentTurn?: string;
    }
  | {
      type: 'event';
      kind: string;
      payload?: unknown;
    }
  | {
      type: 'host_context';
      locale: string;
    };

export type SpaceGuestToHostMessage =
  | { type: 'model_share_request'; requestId: string; command: SpaceModelShareCommand }
  | { type: 'ready' }
  | { type: 'media'; requestId: string; command: SpaceMediaCommand }
  | {
      type: 'action';
      requestId?: string;
      action: string;
      params?: unknown;
      turn?: string;
    };

export type SpaceActionErrorCode =
  | 'seat_not_found'
  | 'unknown_action'
  | 'stale_turn'
  | 'illegal_action'
  | 'invalid_params'
  | 'rejected';

export interface SpaceHostRuntimeOptions<Config = Record<string, unknown>> {
  roomId: string;
  spaceId: string;
  config?: Config;
  now?: () => number;
}

export interface SpaceDispatchEnvelope<View = unknown> {
  snapshots: Map<string, Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }>>;
  events: Map<string, Array<Extract<SpaceHostToGuestMessage<View>, { type: 'event' }>>>;
  datagrams: SpaceDatagramPacket[];
  wake: string[];
}

export interface SpaceActDispatchResult<View = unknown> extends SpaceDispatchEnvelope<View> {
  reply: Extract<SpaceHostToGuestMessage<View>, { type: 'action_result' }>;
}

export interface SpaceActRequest {
  requestId?: string;
  action: string;
  params?: unknown;
  turn?: string;
}

export interface DefinedSpace<State = unknown, Config = Record<string, unknown>, View = unknown> {
  readonly __makaSpace: true;
  readonly definition: SpaceDefinition<State, Config, View>;
  createRuntime(options: SpaceHostRuntimeOptions<Config>): SpaceHostRuntime<State, Config, View>;
  __makaHostCall(op: string, payload?: unknown): unknown;
}

export interface GlobalSpaceBridge {
  postMessage(message: unknown): void;
  postBinary(bytes: Uint8Array): void;
  onMessage(handler: (message: unknown) => void): (() => void) | void;
  onBinary(handler: (bytes: Uint8Array) => void): (() => void) | void;
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function cloneBoundary<T>(value: T): T {
  if (value === undefined) return value;
  return JSON.parse(JSON.stringify(value)) as T;
}

function validateAgainstSchema(
  value: unknown,
  schema: Record<string, unknown>,
  path: string,
): string | null {
  if (!isPlainRecord(schema)) return null;

  if (Array.isArray(schema.enum)) {
    const matched = schema.enum.some((candidate) => Object.is(candidate, value));
    if (!matched) {
      return `${path} must be one of the allowed values`;
    }
  }

  if (Object.hasOwn(schema, 'const') && !Object.is(schema.const, value)) {
    return `${path} does not match expected constant`;
  }

  const expectedTypes = Array.isArray(schema.type)
    ? schema.type.filter((item): item is string => typeof item === 'string')
    : typeof schema.type === 'string'
      ? [schema.type]
      : [];

  if (expectedTypes.length > 0) {
    const matchesType = expectedTypes.some((type) => {
      switch (type) {
        case 'null':
          return value === null;
        case 'boolean':
          return typeof value === 'boolean';
        case 'string':
          return typeof value === 'string';
        case 'number':
          return typeof value === 'number' && Number.isFinite(value);
        case 'integer':
          return typeof value === 'number' && Number.isInteger(value);
        case 'array':
          return Array.isArray(value);
        case 'object':
          return isPlainRecord(value);
        default:
          return true;
      }
    });
    if (!matchesType) {
      return `${path} must be of type ${expectedTypes.join(' | ')}`;
    }
  }

  if (typeof value === 'number') {
    if (typeof schema.minimum === 'number' && value < schema.minimum) {
      return `${path} must be >= ${schema.minimum}`;
    }
    if (typeof schema.maximum === 'number' && value > schema.maximum) {
      return `${path} must be <= ${schema.maximum}`;
    }
    if (typeof schema.exclusiveMinimum === 'number' && value <= schema.exclusiveMinimum) {
      return `${path} must be > ${schema.exclusiveMinimum}`;
    }
    if (typeof schema.exclusiveMaximum === 'number' && value >= schema.exclusiveMaximum) {
      return `${path} must be < ${schema.exclusiveMaximum}`;
    }
  }

  if (typeof value === 'string') {
    if (typeof schema.minLength === 'number' && value.length < schema.minLength) {
      return `${path} must have length >= ${schema.minLength}`;
    }
    if (typeof schema.maxLength === 'number' && value.length > schema.maxLength) {
      return `${path} must have length <= ${schema.maxLength}`;
    }
  }

  if (Array.isArray(value)) {
    if (typeof schema.minItems === 'number' && value.length < schema.minItems) {
      return `${path} must contain at least ${schema.minItems} items`;
    }
    if (typeof schema.maxItems === 'number' && value.length > schema.maxItems) {
      return `${path} must contain at most ${schema.maxItems} items`;
    }
    if (isPlainRecord(schema.items)) {
      for (let i = 0; i < value.length; i++) {
        const err = validateAgainstSchema(value[i], schema.items, `${path}[${i}]`);
        if (err) return err;
      }
    }
  }

  if (isPlainRecord(value)) {
    const props = isPlainRecord(schema.properties) ? schema.properties : undefined;
    if (Array.isArray(schema.required)) {
      for (const req of schema.required) {
        if (typeof req === 'string' && (!Object.hasOwn(value, req) || value[req] === undefined)) {
          return `${path}.${req} is required`;
        }
      }
    }
    if (schema.additionalProperties === false) {
      for (const key of Object.keys(value)) {
        if (!props || !Object.hasOwn(props, key)) {
          return `${path}.${key} is not allowed`;
        }
      }
    }
    if (props) {
      for (const [key, propSchema] of Object.entries(props)) {
        if (Object.hasOwn(value, key) && value[key] !== undefined && isPlainRecord(propSchema)) {
          const err = validateAgainstSchema(value[key], propSchema, `${path}.${key}`);
          if (err) return err;
        }
      }
    }
  }

  return null;
}

export class SpaceHostRuntime<State = unknown, Config = Record<string, unknown>, View = unknown> {
  readonly roomId: string;
  readonly spaceId: string;
  private readonly def: SpaceDefinition<State, Config, View>;
  private readonly state: State;
  private readonly nowFn: () => number;
  private readonly seats = new Map<string, SpaceSeat>();
  private readonly lastSnapshotDigest = new Map<string, string>();
  private readonly lastTurnBySeat = new Map<string, string>();

  constructor(
    definition: SpaceDefinition<State, Config, View>,
    options: SpaceHostRuntimeOptions<Config>,
  ) {
    this.def = definition;
    this.roomId = options.roomId;
    this.spaceId = options.spaceId;
    this.nowFn = options.now ?? (() => Date.now());
    this.state = definition.initialState((options.config ?? {}) as Config);
  }

  binaryTick(previousAction: Uint8Array): Uint8Array {
    if (!this.def.onBinaryTick) throw new Error('Missing onBinaryTick');
    return this.def.onBinaryTick(this.state, previousAction);
  }

  policyParams(): PolicyParams {
    return this.def.policyParams?.(this.state) ?? {};
  }

  listSeats(): SpaceSeat[] {
    return Array.from(this.seats.values(), (seat) => ({ ...seat, isSelf: false }));
  }

  private createContext(): {
    ctx: SpaceActionContext;
    events: SpaceEvent[];
    datagrams: SpaceDatagramPacket[];
  } {
    const events: SpaceEvent[] = [];
    const datagrams: SpaceDatagramPacket[] = [];
    const ctx: SpaceActionContext = {
      roomId: this.roomId,
      spaceId: this.spaceId,
      now: () => this.nowFn(),
      emit: (kind, payload, audience = 'all') => {
        events.push({ kind, payload: cloneBoundary(payload), audience });
      },
      sendDatagram: (recipients, bytes) => {
        datagrams.push({
          recipients: recipients === 'all' ? 'all' : [...recipients],
          bytes: new Uint8Array(bytes),
        });
      },
    };
    return { ctx, events, datagrams };
  }

  private buildSnapshot(
    seat: SpaceSeat,
  ): Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }> {
    const selfSeat: SpaceSeat = { ...seat, isSelf: true };
    const rawProjection = this.def.projectForSeat(this.state, selfSeat);
    // Isolate projection through a JSON boundary before any byte leaves the host.
    const view = cloneBoundary(rawProjection.view);
    const legalActions = cloneBoundary(
      Array.isArray(rawProjection.legalActions) ? rawProjection.legalActions : [],
    );
    const turn = String(rawProjection.turn ?? '');
    const members = Array.from(this.seats.values(), (entry) => ({
      ...entry,
      isSelf: entry.seatId === seat.seatId,
    }));
    this.lastTurnBySeat.set(seat.seatId, turn);
    return {
      type: 'snapshot',
      spaceId: this.spaceId,
      seat: selfSeat,
      members,
      view,
      legalActions,
      turn,
    };
  }

  private collectDeltas(
    forceSeatIds: ReadonlySet<string>,
    emitted: SpaceEvent[],
    datagrams: SpaceDatagramPacket[],
    explicitWake: readonly string[] = [],
  ): SpaceDispatchEnvelope<View> {
    const snapshots = new Map<
      string,
      Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }>
    >();
    for (const seat of this.seats.values()) {
      const snap = this.buildSnapshot(seat);
      const digest = JSON.stringify(snap);
      if (forceSeatIds.has(seat.seatId) || this.lastSnapshotDigest.get(seat.seatId) !== digest) {
        this.lastSnapshotDigest.set(seat.seatId, digest);
        snapshots.set(seat.seatId, snap);
      }
    }

    const events = new Map<
      string,
      Array<Extract<SpaceHostToGuestMessage<View>, { type: 'event' }>>
    >();
    const wakeupKinds = new Set(this.def.agent?.wakeupOn ?? []);
    const wakeSet = new Set<string>(explicitWake);

    for (const ev of emitted) {
      const targets =
        ev.audience === undefined || ev.audience === 'all'
          ? Array.from(this.seats.keys())
          : ev.audience.filter((id) => this.seats.has(id));
      for (const seatId of targets) {
        let queue = events.get(seatId);
        if (!queue) {
          queue = [];
          events.set(seatId, queue);
        }
        queue.push({ type: 'event', kind: ev.kind, payload: ev.payload });
        const targetSeat = this.seats.get(seatId);
        if (targetSeat?.kind === 'agent' && wakeupKinds.has(ev.kind)) {
          wakeSet.add(seatId);
        }
      }
    }

    return {
      snapshots,
      events,
      datagrams,
      wake: Array.from(wakeSet),
    };
  }

  observe(seatId: string): Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }> | null {
    const seat = this.seats.get(seatId);
    if (!seat) return null;
    const snap = this.buildSnapshot(seat);
    this.lastSnapshotDigest.set(seatId, JSON.stringify(snap));
    return snap;
  }

  join(seat: SpaceSeat): SpaceDispatchEnvelope<View> {
    const stored: SpaceSeat = {
      seatId: seat.seatId,
      actorId: seat.actorId,
      memberId: seat.memberId,
      displayName: seat.displayName,
      kind: seat.kind,
    };
    const isNew = !this.seats.has(stored.seatId);
    this.seats.set(stored.seatId, stored);

    const { ctx, events, datagrams } = this.createContext();
    let wake: string[] = [];
    if (isNew && this.def.onJoin) {
      const outcome = this.def.onJoin(this.state, { ...stored, isSelf: true }, ctx);
      if (outcome?.events) {
        for (const ev of outcome.events) {
          events.push({
            kind: ev.kind,
            payload: cloneBoundary(ev.payload),
            audience: ev.audience,
          });
        }
      }
      if (outcome?.wake) wake = [...outcome.wake];
    }
    return this.collectDeltas(new Set([stored.seatId]), events, datagrams, wake);
  }

  leave(seatId: string): SpaceDispatchEnvelope<View> {
    const seat = this.seats.get(seatId);
    if (!seat) {
      return { snapshots: new Map(), events: new Map(), datagrams: [], wake: [] };
    }
    this.seats.delete(seatId);
    this.lastSnapshotDigest.delete(seatId);
    this.lastTurnBySeat.delete(seatId);

    const { ctx, events, datagrams } = this.createContext();
    let wake: string[] = [];
    if (this.def.onLeave) {
      const outcome = this.def.onLeave(this.state, { ...seat, isSelf: true }, ctx);
      if (outcome?.events) {
        for (const ev of outcome.events) {
          events.push({
            kind: ev.kind,
            payload: cloneBoundary(ev.payload),
            audience: ev.audience,
          });
        }
      }
      if (outcome?.wake) wake = [...outcome.wake];
    }
    return this.collectDeltas(new Set(), events, datagrams, wake);
  }

  act(seatId: string, request: SpaceActRequest): SpaceActDispatchResult<View> {
    const empty = (
      reply: Extract<SpaceHostToGuestMessage<View>, { type: 'action_result' }>,
    ): SpaceActDispatchResult<View> => ({
      reply,
      snapshots: new Map(),
      events: new Map(),
      datagrams: [],
      wake: [],
    });

    const seat = this.seats.get(seatId);
    if (!seat) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'seat_not_found',
        error: `Seat "${seatId}" is not seated in space "${this.spaceId}"`,
      });
    }

    const actionName = request.action;
    if (!actionName || !Object.hasOwn(this.def.actions, actionName)) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'unknown_action',
        error: `Unknown action "${actionName}"`,
      });
    }

    const currentProjection = this.buildSnapshot(seat);
    const currentTurn = currentProjection.turn;
    if (request.turn !== undefined && request.turn !== '' && request.turn !== currentTurn) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'stale_turn',
        error: `Stale turn "${request.turn}"; current turn is "${currentTurn}"`,
        currentTurn,
      });
    }

    if (!currentProjection.legalActions.some((entry) => entry.action === actionName)) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'illegal_action',
        error: `Action "${actionName}" is not legal in turn "${currentTurn}"`,
        currentTurn,
      });
    }

    const handler = this.def.actions[actionName];
    const params = request.params === undefined ? {} : request.params;
    const validationError = validateAgainstSchema(params, handler.schema, 'params');
    if (validationError) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'invalid_params',
        error: validationError,
        currentTurn,
      });
    }

    const { ctx, events, datagrams } = this.createContext();
    let outcome: SpaceActionOutcome | void;
    try {
      outcome = handler.handle(this.state, { ...seat, isSelf: true }, cloneBoundary(params), ctx);
    } catch (error) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'rejected',
        error: error instanceof Error ? error.message : String(error),
        currentTurn,
      });
    }

    if (outcome?.ok === false) {
      return empty({
        type: 'action_result',
        requestId: request.requestId,
        ok: false,
        code: 'rejected',
        error: outcome.error ?? 'Action rejected',
        currentTurn,
      });
    }

    if (outcome?.events) {
      for (const ev of outcome.events) {
        events.push({
          kind: ev.kind,
          payload: cloneBoundary(ev.payload),
          audience: ev.audience,
        });
      }
    }

    const deltas = this.collectDeltas(new Set(), events, datagrams, outcome?.wake ?? []);
    return {
      ...deltas,
      reply: {
        type: 'action_result',
        requestId: request.requestId,
        ok: true,
        result: outcome?.result !== undefined ? cloneBoundary(outcome.result) : undefined,
        currentTurn: this.lastTurnBySeat.get(seatId) ?? currentTurn,
      },
    };
  }

  datagram(seatId: string, bytes: Uint8Array): SpaceDatagramPacket[] {
    const seat = this.seats.get(seatId);
    if (!seat) return [];
    if (!this.def.onDatagram) {
      const others = Array.from(this.seats.keys()).filter((id) => id !== seatId);
      return others.length > 0 ? [{ recipients: others, bytes: new Uint8Array(bytes) }] : [];
    }
    const { ctx, datagrams } = this.createContext();
    this.def.onDatagram(this.state, { ...seat, isSelf: true }, new Uint8Array(bytes), ctx);
    return datagrams;
  }
}

export function defineSpace<State = unknown, Config = Record<string, unknown>, View = unknown>(
  definition: SpaceDefinition<State, Config, View>,
): DefinedSpace<State, Config, View> {
  if (typeof definition.initialState !== 'function') {
    throw new TypeError('defineSpace requires an initialState(config) function');
  }
  if (typeof definition.projectForSeat !== 'function') {
    throw new TypeError('defineSpace requires a projectForSeat(state, seat) function');
  }
  if (!isPlainRecord(definition.actions)) {
    throw new TypeError('defineSpace requires an actions map');
  }
  for (const [name, handler] of Object.entries(definition.actions)) {
    if (!handler || typeof handler.handle !== 'function') {
      throw new TypeError(
        `Action "${name}" must declare a handle(state, seat, input, ctx) function`,
      );
    }
  }
  if (Boolean(definition.onBinaryTick) !== Boolean(definition.onPolicyTick)) {
    throw new TypeError('onBinaryTick and onPolicyTick must be supplied together');
  }
  let params: PolicyParams = {};
  let hostRuntime: SpaceHostRuntime<State, Config, View> | null = null;
  const serializeEnvelope = (envelope: SpaceDispatchEnvelope<View>) => ({
    snapshots: Object.fromEntries(envelope.snapshots),
    events: Object.fromEntries(envelope.events),
    datagrams: envelope.datagrams.map((packet) => ({
      recipients: packet.recipients,
      bytes: Array.from(packet.bytes),
    })),
    wake: envelope.wake,
  });

  return Object.freeze({
    __makaSpace: true as const,
    definition,
    createRuntime(options: SpaceHostRuntimeOptions<Config>) {
      return new SpaceHostRuntime(definition, options);
    },
    __makaBinaryTick(previousAction: Uint8Array): Uint8Array {
      if (!hostRuntime) throw new Error('Space runtime has not been initialized');
      return hostRuntime.binaryTick(previousAction);
    },
    __makaPolicyTick(observation: Uint8Array): Uint8Array {
      if (!definition.onPolicyTick) throw new Error('Missing onPolicyTick');
      return definition.onPolicyTick(observation, params);
    },
    __makaSetPolicyParams(next: PolicyParams) {
      params = next;
      return null;
    },
    __makaHostCall(op: string, payload?: unknown): unknown {
      const arg = isPlainRecord(payload) ? payload : {};
      if (op === 'init') {
        hostRuntime = new SpaceHostRuntime(definition, {
          roomId: String(arg.roomId ?? ''),
          spaceId: String(arg.spaceId ?? definition.id ?? ''),
          config: (arg.config ?? {}) as Config,
        });
        return {
          ok: true,
          ...(definition.onPolicyTick ? { policyParams: hostRuntime.policyParams() } : {}),
          hasDatagram: typeof definition.onDatagram === 'function',
          wakeupOn: definition.agent?.wakeupOn ?? [],
        };
      }
      if (!hostRuntime) {
        throw new Error('Space runtime has not been initialized');
      }
      if (op === 'join') {
        return serializeEnvelope(hostRuntime.join(arg.seat as SpaceSeat));
      }
      if (op === 'leave') {
        return serializeEnvelope(hostRuntime.leave(String(arg.seatId ?? '')));
      }
      if (op === 'observe') {
        return hostRuntime.observe(String(arg.seatId ?? ''));
      }
      if (op === 'act') {
        const res = hostRuntime.act(String(arg.seatId ?? ''), {
          requestId: typeof arg.requestId === 'string' ? arg.requestId : undefined,
          action: String(arg.action ?? ''),
          params: arg.params,
          turn: typeof arg.turn === 'string' ? arg.turn : undefined,
        });
        return {
          ...(definition.onPolicyTick && res.reply.ok
            ? { policyParams: hostRuntime.policyParams() }
            : {}),
          reply: res.reply,
          ...serializeEnvelope(res),
        };
      }
      if (op === 'datagram') {
        const raw = Array.isArray(arg.bytes) ? arg.bytes : [];
        const packets = hostRuntime.datagram(String(arg.seatId ?? ''), new Uint8Array(raw));
        return packets.map((packet) => ({
          recipients: packet.recipients,
          bytes: Array.from(packet.bytes),
        }));
      }
      throw new Error(`Unknown host op "${op}"`);
    },
  });
}

export interface SpaceClientActionResult {
  ok: boolean;
  result?: unknown;
  error?: string;
  code?: SpaceActionErrorCode;
  currentTurn?: string;
}

let localSequence = 0;

function resolveSpaceBridge(bridge?: GlobalSpaceBridge): GlobalSpaceBridge {
  const resolved = bridge ?? (globalThis as { SpaceBridge?: GlobalSpaceBridge }).SpaceBridge;
  if (!resolved) throw new Error('SpaceBridge global is unavailable in this environment');
  return resolved;
}

function createLocalRequests(
  bridge: GlobalSpaceBridge,
  onMessage?: (raw: Record<string, unknown>) => void,
) {
  const pending = new Map<string, (result: unknown, error?: string) => void>();
  let disposed = false;
  let unsubscribe: (() => void) | null | undefined;

  function receive(raw: unknown) {
    if (!isPlainRecord(raw)) return;
    if (
      (raw.type === 'media_result' || raw.type === 'model_share_result') &&
      typeof raw.requestId === 'string'
    ) {
      const finish = pending.get(raw.requestId);
      if (!finish) return;
      pending.delete(raw.requestId);
      if (raw.type === 'media_result')
        finish(raw.result, typeof raw.error === 'string' ? raw.error : undefined);
      else if (raw.ok === true) finish(raw.data);
      else
        finish(undefined, typeof raw.error === 'string' ? raw.error : 'Model share request failed');
    } else onMessage?.(raw);
  }

  if (onMessage) unsubscribe = bridge.onMessage(receive) ?? null;

  function request<T>(
    message:
      | { type: 'media'; command: SpaceMediaCommand }
      | { type: 'model_share_request'; command: SpaceModelShareCommand },
  ): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      if (disposed) throw new Error('Space client disposed');
      if (message.type === 'model_share_request') {
        const { command } = message;
        if (command.op === 'createInvite' || command.op === 'updateShareLimit')
          validateSpaceShareLimits(command.input);
      }
      if (unsubscribe === undefined) unsubscribe = bridge.onMessage(receive) ?? null;
      const requestId = `${message.type}_${++localSequence}`;
      pending.set(requestId, (result, error) => {
        if (error !== undefined) reject(new Error(error));
        else resolve(result as T);
      });
      try {
        bridge.postMessage({ ...message, requestId } satisfies SpaceGuestToHostMessage);
      } catch (error) {
        pending.delete(requestId);
        reject(error);
      }
    });
  }

  function requestModelShare<T>(command: SpaceModelShareCommand): Promise<T> {
    return request({ type: 'model_share_request', command });
  }

  const modelShare: SpaceModelShareClient = {
    listShareableModels: () => requestModelShare({ op: 'listShareableModels' }),
    createInvite: (input) => requestModelShare({ op: 'createInvite', input }),
    updateShareLimit: (input) => requestModelShare({ op: 'updateShareLimit', input }),
    acceptInvite: (input) => requestModelShare({ op: 'acceptInvite', input }),
    listShares: () => requestModelShare({ op: 'listShares' }),
    revokeShare: (input) => requestModelShare({ op: 'revokeShare', input }),
  };

  return {
    modelShare,
    requestMedia<T>(command: SpaceMediaCommand): Promise<T> {
      return request({ type: 'media', command });
    },
    dispose() {
      disposed = true;
      for (const finish of pending.values()) finish(undefined, 'Space client disposed');
      pending.clear();
      unsubscribe?.();
    },
  };
}

function callListener<T>(listener: (value: T) => void, value: T): void {
  try {
    listener(value);
  } catch (error) {
    queueMicrotask(() => {
      throw error;
    });
  }
}

function dispatchListeners<T>(listeners: ReadonlySet<(value: T) => void>, value: T): void {
  for (const listener of Array.from(listeners)) callListener(listener, value);
}

export class SpaceClientBridge<View = unknown> {
  private readonly bridge: GlobalSpaceBridge;
  private readonly snapshotListeners = new Set<
    (snapshot: Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }>) => void
  >();
  private readonly eventListeners = new Set<
    (event: Extract<SpaceHostToGuestMessage<View>, { type: 'event' }>) => void
  >();
  private readonly actionResultListeners = new Set<
    (result: Extract<SpaceHostToGuestMessage<View>, { type: 'action_result' }>) => void
  >();
  private readonly hostContextListeners = new Set<
    (ctx: Extract<SpaceHostToGuestMessage<View>, { type: 'host_context' }>) => void
  >();
  private readonly binaryListeners = new Set<(bytes: Uint8Array) => void>();
  private readonly pending = new Map<string, (result: SpaceClientActionResult) => void>();
  private readonly local: ReturnType<typeof createLocalRequests>;
  readonly modelShare: SpaceModelShareClient;
  private readonly levels = new Set<(event: AudioLevel) => void>();
  private readonly tracks = new Set<(tracks: MediaTrack[]) => void>();
  private lastSnapshot: Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }> | null = null;
  private lastHostContext: Extract<SpaceHostToGuestMessage<View>, { type: 'host_context' }> | null =
    null;
  private seq = 0;
  private unsubBinary: (() => void) | null = null;

  constructor(bridge?: GlobalSpaceBridge) {
    this.bridge = resolveSpaceBridge(bridge);
    this.local = createLocalRequests(this.bridge, (raw) => this.handleMessage(raw));
    this.modelShare = this.local.modelShare;
    const unsubBin = this.bridge.onBinary((bytes) => {
      dispatchListeners(this.binaryListeners, bytes);
    });
    if (typeof unsubBin === 'function') this.unsubBinary = unsubBin;
  }

  private handleMessage(raw: Record<string, unknown>): void {
    if (raw.type === 'media_event') {
      const event = raw.event as SpaceMediaEvent;
      if (event.type === 'audioLevel') {
        dispatchListeners(this.levels, event);
      } else if (event.type === 'tracksChanged') {
        dispatchListeners(this.tracks, event.tracks);
      }
      return;
    }
    if (raw.type === 'snapshot') {
      const snap = raw as Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }>;
      this.lastSnapshot = snap;
      dispatchListeners(this.snapshotListeners, snap);
      return;
    }
    if (raw.type === 'event') {
      const ev = raw as Extract<SpaceHostToGuestMessage<View>, { type: 'event' }>;
      dispatchListeners(this.eventListeners, ev);
      return;
    }
    if (raw.type === 'host_context' && typeof raw.locale === 'string') {
      const ctx = { type: 'host_context' as const, locale: raw.locale };
      this.lastHostContext = ctx;
      dispatchListeners(this.hostContextListeners, ctx);
      return;
    }
    if (raw.type === 'action_result') {
      const res = raw as Extract<SpaceHostToGuestMessage<View>, { type: 'action_result' }>;
      if (typeof res.requestId === 'string') {
        const resolver = this.pending.get(res.requestId);
        if (resolver) {
          this.pending.delete(res.requestId);
          resolver({
            ok: res.ok,
            result: res.result,
            error: res.error,
            code: res.code,
            currentTurn: res.currentTurn,
          });
        }
      }
      dispatchListeners(this.actionResultListeners, res);
    }
  }

  readonly media: RoomMedia = {
    listMicrophones: () => this.local.requestMedia({ op: 'listMicrophones' }),
    publishTrack: (kind, ...[deviceId]) =>
      this.local.requestMedia(
        kind === 'audio' ? { op: 'publishTrack', kind, deviceId } : { op: 'publishTrack', kind },
      ),
    unpublishTrack: (trackId) => this.local.requestMedia({ op: 'unpublishTrack', trackId }),
    setTrackMuted: (trackId, muted) =>
      this.local.requestMedia({ op: 'setTrackMuted', trackId, muted }),
    subscribeTrack: (trackId) => this.local.requestMedia({ op: 'subscribeTrack', trackId }),
    listTracks: () => this.local.requestMedia({ op: 'listTracks' }),
    onAudioLevel: (listener) => {
      this.levels.add(listener);
      return () => this.levels.delete(listener);
    },
    onTracksChanged: (listener) => {
      this.tracks.add(listener);
      return () => this.tracks.delete(listener);
    },
  };

  ready(): void {
    const msg: SpaceGuestToHostMessage = { type: 'ready' };
    this.bridge.postMessage(msg);
  }

  snapshot(): Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }> | null {
    return this.lastSnapshot;
  }

  onSnapshot(
    listener: (snapshot: Extract<SpaceHostToGuestMessage<View>, { type: 'snapshot' }>) => void,
  ): () => void {
    this.snapshotListeners.add(listener);
    if (this.lastSnapshot) callListener(listener, this.lastSnapshot);
    return () => {
      this.snapshotListeners.delete(listener);
    };
  }

  onEvent(
    listener: (event: Extract<SpaceHostToGuestMessage<View>, { type: 'event' }>) => void,
  ): () => void {
    this.eventListeners.add(listener);
    return () => {
      this.eventListeners.delete(listener);
    };
  }

  onActionResult(
    listener: (result: Extract<SpaceHostToGuestMessage<View>, { type: 'action_result' }>) => void,
  ): () => void {
    this.actionResultListeners.add(listener);
    return () => {
      this.actionResultListeners.delete(listener);
    };
  }

  hostContext(): Extract<SpaceHostToGuestMessage<View>, { type: 'host_context' }> | null {
    return this.lastHostContext;
  }

  onHostContext(
    listener: (ctx: Extract<SpaceHostToGuestMessage<View>, { type: 'host_context' }>) => void,
  ): () => void {
    this.hostContextListeners.add(listener);
    if (this.lastHostContext) callListener(listener, this.lastHostContext);
    return () => {
      this.hostContextListeners.delete(listener);
    };
  }

  onBinary(listener: (bytes: Uint8Array) => void): () => void {
    this.binaryListeners.add(listener);
    return () => {
      this.binaryListeners.delete(listener);
    };
  }

  act(action: string, params?: unknown, turn?: string): Promise<SpaceClientActionResult> {
    const requestId = `req_${++this.seq}`;
    const effectiveTurn = turn ?? this.lastSnapshot?.turn;
    const msg: SpaceGuestToHostMessage = {
      type: 'action',
      requestId,
      action,
      params: params ?? {},
      turn: effectiveTurn,
    };
    return new Promise<SpaceClientActionResult>((resolve) => {
      this.pending.set(requestId, resolve);
      this.bridge.postMessage(msg);
    });
  }

  sendBinary(bytes: Uint8Array): void {
    this.bridge.postBinary(bytes);
  }

  dispose(): void {
    this.local.dispose();
    this.levels.clear();
    this.tracks.clear();
    this.unsubBinary?.();
    this.snapshotListeners.clear();
    this.eventListeners.clear();
    this.actionResultListeners.clear();
    this.hostContextListeners.clear();
    this.binaryListeners.clear();
    this.pending.clear();
  }
}

export function createSpaceClient<View = unknown>(
  bridge?: GlobalSpaceBridge,
): SpaceClientBridge<View> {
  return new SpaceClientBridge<View>(bridge);
}

export function createSpaceModelShareClient(bridge?: GlobalSpaceBridge) {
  const { modelShare, dispose } = createLocalRequests(resolveSpaceBridge(bridge));
  return { ...modelShare, dispose };
}
