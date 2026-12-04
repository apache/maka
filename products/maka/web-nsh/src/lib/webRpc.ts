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

import type { ServiceMethods } from '../../../../../packages/plugin-sdk/src/generated/methods.js';
import type { WebTicket } from './api';

type AgentMethods = ServiceMethods['agent'];
type AgentMethodsByMode<M extends string> = {
  [K in keyof AgentMethods]: AgentMethods[K] extends { mode: M } ? K : never;
}[keyof AgentMethods];
type AgentOutput<K extends keyof AgentMethods> = AgentMethods[K] extends { output: infer O }
  ? O
  : AgentMethods[K] extends { item: infer I }
    ? I
    : unknown;

const HOST_PROTOCOL_VERSION = 1;
const MAX_FRAME_BYTES = 32 * 1024 * 1024;
/** Host enforces 0 < len <= 64 KiB per Application resource chunk. */
export const RESOURCE_CHUNK_LIMIT = 64 * 1024;
/** Match native remote-client WebSocket write slices (well below Gateway 2 MiB max_message_size). */
export const WS_SEND_CHUNK_LIMIT = 64 * 1024;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

export type WebControlFrame =
  | { code: 'host_offline'; mirrorPath: string }
  | { code: 'host_revoked'; mirrorPath: string }
  | { code: 'stream_closed'; mirrorPath: string; ticketPath: string };

export class HostOfflineError extends Error {
  readonly code: 'host_offline' | 'host_revoked' | 'stream_closed' | 'disconnected';
  readonly mirrorPath?: string;

  constructor(
    code: 'host_offline' | 'host_revoked' | 'stream_closed' | 'disconnected',
    message: string,
    mirrorPath?: string,
  ) {
    super(message);
    this.name = 'HostOfflineError';
    this.code = code;
    this.mirrorPath = mirrorPath;
  }
}

/**
 * Thrown when a mutation was already confirmed on the Host, or the Host returned
 * an unresolved/unknown/unavailable/mismatched receipt, so the caller cannot assume
 * the action was not executed and should reconcile or refresh state before retrying.
 */
export class MutationUnsettledError extends Error {
  readonly reference: unknown;

  constructor(message: string, reference: unknown, cause?: unknown) {
    super(message, cause !== undefined ? { cause } : undefined);
    this.name = 'MutationUnsettledError';
    this.reference = reference;
  }
}

/**
 * Thrown when the Host definitively rejected a mutation (before execution,
 * via `not_executed`, `aborted`, `binding_retired`, or `returned/failure`).
 */
export class HostMutationRejectedError extends Error {
  readonly reference: unknown;

  constructor(message: string, reference?: unknown) {
    super(message);
    this.name = 'HostMutationRejectedError';
    this.reference = reference;
  }
}

export type MutationOperationReply = NonNullable<TransportReply['reply']>;

export function encodeFrame(value: unknown): Uint8Array {
  const payload = textEncoder.encode(JSON.stringify(value));
  if (payload.byteLength > MAX_FRAME_BYTES) {
    throw new Error('RPC frame exceeds maximum allowed size');
  }
  const out = new Uint8Array(4 + payload.byteLength);
  const view = new DataView(out.buffer);
  view.setUint32(0, payload.byteLength, false);
  out.set(payload, 4);
  return out;
}

/**
 * Splits a UTF-8 byte buffer into slices of at most `limit` bytes without ever
 * splitting a multi-byte UTF-8 code point across chunk boundaries.
 */
export function splitUtf8Chunks(
  bytes: Uint8Array,
  limit: number = RESOURCE_CHUNK_LIMIT,
): Uint8Array[] {
  if (bytes.byteLength === 0) return [];
  if (bytes.byteLength <= limit) return [bytes];

  const chunks: Uint8Array[] = [];
  let offset = 0;
  while (offset < bytes.byteLength) {
    let end = Math.min(offset + limit, bytes.byteLength);
    if (end < bytes.byteLength) {
      // Back up over UTF-8 continuation bytes (10xxxxxx) so we split on a code-point start.
      while (end > offset && (bytes[end]! & 0xc0) === 0x80) {
        end -= 1;
      }
      if (end === offset) {
        // Guard against malformed limit < 4 on a multi-byte sequence.
        end = Math.min(offset + limit, bytes.byteLength);
      }
    }
    chunks.push(bytes.subarray(offset, end));
    offset = end;
  }
  return chunks;
}

/**
 * Decodes 4-byte big-endian length-prefixed UTF-8 JSON frames across arbitrary
 * WebSocket binary chunk boundaries (split or coalesced).
 */
export class FrameDecoder {
  private buffer = new Uint8Array(0);

  push(chunk: Uint8Array): unknown[] {
    if (chunk.byteLength > 0) {
      const merged = new Uint8Array(this.buffer.byteLength + chunk.byteLength);
      merged.set(this.buffer, 0);
      merged.set(chunk, this.buffer.byteLength);
      this.buffer = merged;
    }

    const frames: unknown[] = [];
    let offset = 0;
    while (this.buffer.byteLength - offset >= 4) {
      const view = new DataView(
        this.buffer.buffer,
        this.buffer.byteOffset + offset,
        this.buffer.byteLength - offset,
      );
      const length = view.getUint32(0, false);
      if (length > MAX_FRAME_BYTES) {
        this.buffer = new Uint8Array(0);
        throw new Error(`RPC frame length ${length} exceeds limit`);
      }
      if (this.buffer.byteLength - offset - 4 < length) break;
      const body = this.buffer.subarray(offset + 4, offset + 4 + length);
      frames.push(JSON.parse(textDecoder.decode(body)));
      offset += 4 + length;
    }
    if (offset > 0) {
      this.buffer = this.buffer.slice(offset);
    }
    return frames;
  }
}

export function parseWebControl(raw: string): WebControlFrame | null {
  try {
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (
      parsed &&
      (parsed.code === 'host_offline' ||
        parsed.code === 'host_revoked' ||
        parsed.code === 'stream_closed') &&
      typeof parsed.mirrorPath === 'string'
    ) {
      return parsed as WebControlFrame;
    }
  } catch {
    // Ignore malformed text frames.
  }
  return null;
}

export interface WebSocketLike {
  binaryType: string;
  readonly readyState: number;
  send(data: Uint8Array | ArrayBuffer | string): void;
  close(code?: number, reason?: string): void;
  addEventListener(type: string, listener: (event: unknown) => void): void;
  removeEventListener?(type: string, listener: (event: unknown) => void): void;
}

export interface TicketRequester {
  requestWebTicket(rootId: string): Promise<WebTicket>;
}

export interface WebRpcOptions {
  /** Base HTTP(S) origin used to construct ws(s):// URLs. Defaults to window.location.origin. */
  origin?: string;
  /** Custom WebSocket factory (used in tests). */
  createWebSocket?: (url: string) => WebSocketLike;
  /** Called immediately when the Host disconnects or is revoked on the anchor channel. */
  onDisconnect?: (error: HostOfflineError) => void;
}

interface ConnectedPayload {
  version: number;
  epoch: string;
  session: string;
  source: Record<string, unknown>;
  consumers: Record<string, unknown>;
  catalogue: {
    endpoints: Record<string, { registration_epoch?: string | null }>;
  };
}

interface HostResponseEnvelope {
  kind: string;
  value?: unknown;
  reason?: string;
}

interface TransportReply {
  kind: string;
  value?: unknown;
  reference?: unknown;
  result?: { Ok: unknown } | { Err: string };
  reply?: {
    reference?: unknown;
    receipt:
      | {
          kind: 'recorded';
          outcome:
            | {
                kind: 'returned';
                result:
                  | { kind: 'success'; value: unknown }
                  | { kind: 'failure'; diagnostic: string };
              }
            | { kind: 'not_executed'; proof?: unknown }
            | { kind: 'unresolved' }
            | { kind: 'unknown'; diagnostic: string };
        }
      | { kind: 'not_recorded' }
      | { kind: 'unavailable'; diagnostic: string };
  };
  reason?: string;
}

function toWebSocketUrl(origin: string, path: string): string {
  const url = new URL(path, origin);
  url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
  return url.toString();
}

function randomUuid(): string {
  if (typeof globalThis.crypto?.randomUUID === 'function') {
    return globalThis.crypto.randomUUID();
  }
  const bytes = new Uint8Array(16);
  globalThis.crypto.getRandomValues(bytes);
  bytes[6] = (bytes[6]! & 0x0f) | 0x40;
  bytes[8] = (bytes[8]! & 0x3f) | 0x80;
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

function referencesMatch(expected: unknown, actual: unknown): boolean {
  if (expected === undefined || actual === undefined) return true;
  return JSON.stringify(expected) === JSON.stringify(actual);
}

class FramedSocket {
  private readonly ws: WebSocketLike;
  private readonly decoder = new FrameDecoder();
  private readonly queue: unknown[] = [];
  private readonly waiters: {
    resolve: (value: unknown) => void;
    reject: (error: Error) => void;
  }[] = [];
  private closedError: Error | null = null;
  private onControl?: (frame: WebControlFrame) => void;
  private onCloseCallback?: (error: Error) => void;

  private constructor(ws: WebSocketLike) {
    this.ws = ws;
    ws.binaryType = 'arraybuffer';

    ws.addEventListener('message', (rawEvent) => {
      const data = (rawEvent as { data: unknown }).data;
      if (typeof data === 'string') {
        const control = parseWebControl(data);
        if (control) {
          const err = new HostOfflineError(
            control.code,
            control.code === 'host_revoked'
              ? 'Computer access was revoked.'
              : control.code === 'host_offline'
                ? 'Computer went offline.'
                : 'Connection to computer closed.',
            control.mirrorPath,
          );
          this.onControl?.(control);
          this.failAll(err);
        }
        return;
      }

      const handleBytes = (bytes: Uint8Array) => {
        try {
          for (const frame of this.decoder.push(bytes)) {
            const waiter = this.waiters.shift();
            if (waiter) waiter.resolve(frame);
            else this.queue.push(frame);
          }
        } catch (cause) {
          this.failAll(cause instanceof Error ? cause : new Error(String(cause)));
        }
      };

      if (data instanceof ArrayBuffer) {
        handleBytes(new Uint8Array(data));
      } else if (ArrayBuffer.isView(data)) {
        handleBytes(new Uint8Array(data.buffer, data.byteOffset, data.byteLength));
      } else if (typeof Blob !== 'undefined' && data instanceof Blob) {
        void data.arrayBuffer().then((buf) => handleBytes(new Uint8Array(buf)));
      }
    });

    ws.addEventListener('error', () => {
      this.failAll(new HostOfflineError('disconnected', 'WebSocket connection failed.'));
    });

    ws.addEventListener('close', () => {
      this.failAll(new HostOfflineError('disconnected', 'Connection to computer closed.'));
    });
  }

  static open(url: string, factory: (url: string) => WebSocketLike): Promise<FramedSocket> {
    return new Promise((resolve, reject) => {
      const ws = factory(url);
      ws.binaryType = 'arraybuffer';
      let settled = false;
      const onOpen = () => {
        if (settled) return;
        settled = true;
        resolve(new FramedSocket(ws));
      };
      const onFail = () => {
        if (settled) return;
        settled = true;
        reject(new HostOfflineError('disconnected', 'Could not open WebSocket to computer.'));
      };
      ws.addEventListener('open', onOpen);
      ws.addEventListener('error', onFail);
      ws.addEventListener('close', onFail);
      if (ws.readyState === 1) onOpen();
    });
  }

  setLifecycleHandlers(
    onControl: (frame: WebControlFrame) => void,
    onClose: (error: Error) => void,
  ) {
    this.onControl = onControl;
    this.onCloseCallback = onClose;
  }

  private failAll(error: Error) {
    if (this.closedError) return;
    this.closedError = error;
    while (this.waiters.length > 0) {
      this.waiters.shift()!.reject(error);
    }
    this.onCloseCallback?.(error);
  }

  private sendBytes(bytes: Uint8Array) {
    if (this.closedError) throw this.closedError;
    if (bytes.byteLength <= WS_SEND_CHUNK_LIMIT) {
      this.ws.send(bytes);
      return;
    }
    for (let offset = 0; offset < bytes.byteLength; offset += WS_SEND_CHUNK_LIMIT) {
      const end = Math.min(offset + WS_SEND_CHUNK_LIMIT, bytes.byteLength);
      this.ws.send(bytes.subarray(offset, end));
    }
  }

  send(value: unknown) {
    this.sendBytes(encodeFrame(value));
  }

  sendUtf8Resource(bytes: Uint8Array) {
    for (const chunk of splitUtf8Chunks(bytes, RESOURCE_CHUNK_LIMIT)) {
      const framed = new Uint8Array(4 + chunk.byteLength);
      new DataView(framed.buffer).setUint32(0, chunk.byteLength, false);
      framed.set(chunk, 4);
      this.sendBytes(framed);
    }
  }

  sendBinaryResource(bytes: Uint8Array) {
    for (let offset = 0; offset < bytes.byteLength; offset += RESOURCE_CHUNK_LIMIT) {
      const chunk = bytes.subarray(
        offset,
        Math.min(offset + RESOURCE_CHUNK_LIMIT, bytes.byteLength),
      );
      const framed = new Uint8Array(4 + chunk.byteLength);
      new DataView(framed.buffer).setUint32(0, chunk.byteLength, false);
      framed.set(chunk, 4);
      this.sendBytes(framed);
    }
  }

  read<T>(): Promise<T> {
    if (this.queue.length > 0) {
      return Promise.resolve(this.queue.shift() as T);
    }
    if (this.closedError) {
      return Promise.reject(this.closedError);
    }
    return new Promise<T>((resolve, reject) => {
      this.waiters.push({
        resolve: (value) => resolve(value as T),
        reject,
      });
    });
  }

  close() {
    // Reject any pending readers immediately rather than waiting for an asynchronous WS close event.
    this.failAll(new HostOfflineError('disconnected', 'Closed by client.'));
    try {
      this.ws.close(1000, 'done');
    } catch {
      // Socket already closed.
    }
  }
}

export class MakaWebRpcClient {
  readonly rootId: string;
  private readonly tickets: TicketRequester;
  private readonly origin: string;
  private readonly wsFactory: (url: string) => WebSocketLike;
  private readonly connected: ConnectedPayload;
  private readonly anchor: FramedSocket;
  private readonly activeSockets = new Set<FramedSocket>();
  private closed = false;

  private constructor(
    rootId: string,
    tickets: TicketRequester,
    origin: string,
    wsFactory: (url: string) => WebSocketLike,
    connected: ConnectedPayload,
    anchor: FramedSocket,
    onDisconnect?: (error: HostOfflineError) => void,
  ) {
    this.rootId = rootId;
    this.tickets = tickets;
    this.origin = origin;
    this.wsFactory = wsFactory;
    this.connected = connected;
    this.anchor = anchor;

    anchor.setLifecycleHandlers(
      (control) => {
        if (this.closed) return;
        this.closed = true;
        this.closeActive();
        onDisconnect?.(
          new HostOfflineError(
            control.code,
            control.code === 'host_revoked'
              ? 'Computer access was revoked.'
              : 'Computer went offline.',
            control.mirrorPath,
          ),
        );
      },
      (err) => {
        if (this.closed) return;
        this.closed = true;
        this.closeActive();
        onDisconnect?.(
          err instanceof HostOfflineError ? err : new HostOfflineError('disconnected', err.message),
        );
      },
    );
  }

  static async connect(
    tickets: TicketRequester,
    rootId: string,
    options: WebRpcOptions = {},
  ): Promise<MakaWebRpcClient> {
    const locOrigin = (globalThis as unknown as { location?: { origin?: string } }).location
      ?.origin;
    const origin = options.origin ?? locOrigin ?? 'http://127.0.0.1';
    const wsFactory =
      options.createWebSocket ?? ((url: string) => new WebSocket(url) as unknown as WebSocketLike);
    const anchor = await MakaWebRpcClient.openTicketSocket(tickets, rootId, origin, wsFactory);
    try {
      anchor.send({
        version: HOST_PROTOCOL_VERSION,
        epoch: null,
        client_instance: null,
        request: { kind: 'connect' },
      });
      const response = await anchor.read<HostResponseEnvelope>();
      if (response.kind === 'peer_access_revoked') {
        throw new HostOfflineError('host_revoked', 'Computer access was revoked.');
      }
      if (response.kind !== 'connected' || !response.value) {
        throw new Error('Host did not establish an application session.');
      }
      const connected = response.value as ConnectedPayload;
      if (connected.version !== HOST_PROTOCOL_VERSION) {
        throw new Error(`Unsupported Host protocol version ${connected.version}`);
      }
      return new MakaWebRpcClient(
        rootId,
        tickets,
        origin,
        wsFactory,
        connected,
        anchor,
        options.onDisconnect,
      );
    } catch (cause) {
      anchor.close();
      throw cause;
    }
  }

  private static async openTicketSocket(
    tickets: TicketRequester,
    rootId: string,
    origin: string,
    wsFactory: (url: string) => WebSocketLike,
  ): Promise<FramedSocket> {
    const ticket = await tickets.requestWebTicket(rootId);
    if (ticket.status === 'host_offline') {
      throw new HostOfflineError('host_offline', 'Computer is offline.', ticket.mirrorPath);
    }
    return FramedSocket.open(toWebSocketUrl(origin, ticket.websocketPath), wsFactory);
  }

  hasEndpoint(endpoint: string): boolean {
    const desc = this.connected.catalogue.endpoints[endpoint];
    return Boolean(desc?.registration_epoch && this.connected.consumers[endpoint]);
  }

  private async openCallChannel(
    endpoint: string,
    method: string,
    input: unknown,
    utf8Attachments?: Record<string, string>,
    binaryAttachments?: Record<string, Uint8Array>,
    requestId?: string,
  ): Promise<FramedSocket> {
    if (this.closed) {
      throw new HostOfflineError('disconnected', 'Connection to computer is closed.');
    }
    const desc = this.connected.catalogue.endpoints[endpoint];
    const consumer = this.connected.consumers[endpoint];
    if (!desc?.registration_epoch || !consumer) {
      throw new Error(`Host endpoint "${endpoint}" is unavailable.`);
    }

    const socket = await MakaWebRpcClient.openTicketSocket(
      this.tickets,
      this.rootId,
      this.origin,
      this.wsFactory,
    );
    // Re-check after awaiting the ticket/WebSocket handshake so late sockets never leak.
    if (this.closed) {
      socket.close();
      throw new HostOfflineError('disconnected', 'Connection to computer is closed.');
    }
    this.activeSockets.add(socket);

    try {
      socket.send({
        version: HOST_PROTOCOL_VERSION,
        epoch: this.connected.epoch,
        client_instance: null,
        request: { kind: 'call', session: this.connected.session },
      });
      const accepted = await socket.read<HostResponseEnvelope>();
      if (this.closed) {
        throw new HostOfflineError('disconnected', 'Connection to computer is closed.');
      }
      if (accepted.kind === 'peer_access_revoked') {
        throw new HostOfflineError('host_revoked', 'Computer access was revoked.');
      }
      if (accepted.kind !== 'accepted') {
        throw new Error('Host did not accept application call channel.');
      }

      socket.send({
        endpoint,
        registration_epoch: desc.registration_epoch,
        source: {
          deployment: this.connected.source,
          consumer,
          mount: this.connected.session,
          request: requestId ?? randomUuid(),
        },
        method,
        input,
      });
      const descriptors: Record<string, unknown> = {};
      const allEntries: [string, 'utf8' | 'bytes', Uint8Array][] = [];
      if (utf8Attachments) {
        for (const [slot, text] of Object.entries(utf8Attachments)) {
          allEntries.push([slot, 'utf8', textEncoder.encode(text)]);
        }
      }
      if (binaryAttachments) {
        for (const [slot, bytes] of Object.entries(binaryAttachments)) {
          allEntries.push([slot, 'bytes', bytes]);
        }
      }
      // Match Rust BTreeMap<String, _> byte/code-point ordering across all locales.
      allEntries.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
      for (const [slot, encoding, bytes] of allEntries) {
        descriptors[slot] = {
          encoding,
          resource: {
            name: encoding === 'utf8' ? 'maka.text.utf8' : 'maka.bytes',
            version: 1,
          },
          length: bytes.byteLength,
          metadata: null,
        };
      }
      socket.send(descriptors);

      const ready = await socket.read<TransportReply>();
      if (this.closed) {
        throw new HostOfflineError('disconnected', 'Connection to computer is closed.');
      }
      if (ready.kind !== 'ready') {
        throw new Error(ready.reason ?? `Host call rejected (${ready.kind})`);
      }
      for (const [, encoding, bytes] of allEntries) {
        if (bytes.byteLength === 0) continue;
        if (encoding === 'utf8') socket.sendUtf8Resource(bytes);
        else socket.sendBinaryResource(bytes);
      }
      return socket;
    } catch (cause) {
      this.activeSockets.delete(socket);
      socket.close();
      throw cause;
    }
  }

  async query<T>(endpoint: string, method: string, input: unknown): Promise<T> {
    const socket = await this.openCallChannel(endpoint, method, input);
    try {
      for (;;) {
        const reply = await socket.read<TransportReply>();
        if (reply.kind === 'progress') continue;
        if (reply.kind === 'finished' && reply.result) {
          if ('Ok' in reply.result) return reply.result.Ok as T;
          throw new Error(reply.result.Err);
        }
        if (reply.kind === 'aborted' || reply.kind === 'binding_retired') {
          throw new Error(reply.reason ?? 'Host call aborted.');
        }
        throw new Error(`Unexpected query reply: ${reply.kind}`);
      }
    } finally {
      this.activeSockets.delete(socket);
      socket.close();
    }
  }

  /**
   * Reads a previously prepared operation's receipt through the Host's `receipts.read`
   * endpoint without re-executing the original mutation.
   */
  async readReceipt(reference: unknown): Promise<MutationOperationReply | null> {
    if (!this.hasEndpoint('receipts')) return null;
    const reply = await this.query<MutationOperationReply>('receipts', 'read', reference);
    if (!reply || !referencesMatch(reference, reply.reference)) {
      throw new MutationUnsettledError('Host returned a mismatched operation receipt.', reference);
    }
    return reply;
  }

  /**
   * Executes a mutation and returns the Host's raw `OperationReply` (reference + receipt),
   * preserving `requestId` and invoking `onPrepared(reference)` before confirming so callers
   * can reconcile unsettled operations without re-dispatching.
   */
  async mutateWithReceipt(
    endpoint: string,
    method: string,
    input: unknown,
    options?: {
      onProgress?: (value: unknown) => void;
      utf8Attachments?: Record<string, string>;
      binaryAttachments?: Record<string, Uint8Array>;
      requestId?: string;
      onPrepared?: (reference: unknown) => void;
    },
  ): Promise<MutationOperationReply> {
    const socket = await this.openCallChannel(
      endpoint,
      method,
      input,
      options?.utf8Attachments,
      options?.binaryAttachments,
      options?.requestId,
    );
    let preparedReference: unknown;
    let confirmed = false;
    try {
      for (;;) {
        const reply = await socket.read<TransportReply>();
        if (reply.kind === 'prepared') {
          preparedReference = reply.reference;
          options?.onPrepared?.(preparedReference);
          confirmed = true;
          socket.send({
            kind: 'confirm',
            recovery: {
              kind: 'maka_remote_mutation',
              version: 1,
              endpoint,
              method,
              reference: preparedReference ?? null,
            },
          });
          continue;
        }
        if (reply.kind === 'progress') {
          options?.onProgress?.(reply.value);
          continue;
        }
        if (reply.kind === 'mutation' && reply.reply) {
          if (!referencesMatch(preparedReference, reply.reply.reference)) {
            throw new MutationUnsettledError(
              'Host returned a mismatched operation receipt.',
              preparedReference,
            );
          }
          return reply.reply;
        }
        if (reply.kind === 'finished' && reply.result) {
          if ('Ok' in reply.result) {
            return {
              reference: preparedReference,
              receipt: {
                kind: 'recorded',
                outcome: {
                  kind: 'returned',
                  result: { kind: 'success', value: reply.result.Ok },
                },
              },
            };
          }
          throw new HostMutationRejectedError(reply.result.Err, preparedReference);
        }
        if (reply.kind === 'aborted' || reply.kind === 'binding_retired') {
          throw new HostMutationRejectedError(
            reply.reason ?? 'Host mutation aborted.',
            preparedReference,
          );
        }
        throw new Error(`Unexpected mutation reply: ${reply.kind}`);
      }
    } catch (cause) {
      if (
        confirmed &&
        !(cause instanceof MutationUnsettledError) &&
        !(cause instanceof HostMutationRejectedError) &&
        cause instanceof HostOfflineError
      ) {
        throw new MutationUnsettledError(
          'Connection closed after submitting action; outcome is unknown.',
          preparedReference,
          cause,
        );
      }
      throw cause;
    } finally {
      this.activeSockets.delete(socket);
      socket.close();
    }
  }

  async mutate<T>(
    endpoint: string,
    method: string,
    input: unknown,
    onProgress?: (value: unknown) => void,
    utf8Attachments?: Record<string, string>,
    binaryAttachments?: Record<string, Uint8Array>,
    requestId?: string,
    onPrepared?: (reference: unknown) => void,
  ): Promise<T> {
    const reply = await this.mutateWithReceipt(endpoint, method, input, {
      onProgress,
      utf8Attachments,
      binaryAttachments,
      requestId,
      onPrepared,
    });
    const receipt = reply.receipt;
    if (receipt.kind === 'recorded') {
      if (receipt.outcome.kind === 'returned') {
        if (receipt.outcome.result.kind === 'success') {
          return receipt.outcome.result.value as T;
        }
        throw new HostMutationRejectedError(receipt.outcome.result.diagnostic, reply.reference);
      }
      if (receipt.outcome.kind === 'not_executed') {
        throw new HostMutationRejectedError('Action was not executed by Host.', reply.reference);
      }
      if (receipt.outcome.kind === 'unknown') {
        throw new MutationUnsettledError(receipt.outcome.diagnostic, reply.reference);
      }
      throw new MutationUnsettledError('Action outcome is unresolved.', reply.reference);
    }
    if (receipt.kind === 'unavailable') {
      throw new MutationUnsettledError(receipt.diagnostic, reply.reference);
    }
    throw new MutationUnsettledError('Action was not recorded by Host.', reply.reference);
  }

  subscribe<T>(
    endpoint: string,
    method: string,
    input: unknown,
    onItem: (value: T) => void,
    onError?: (error: Error) => void,
  ): () => void {
    let cancelled = false;
    let activeSocket: FramedSocket | null = null;

    void (async () => {
      try {
        const socket = await this.openCallChannel(endpoint, method, input);
        activeSocket = socket;
        if (cancelled) {
          try {
            socket.send({ kind: 'cancel' });
          } catch {
            // Ignore close race.
          }
          this.activeSockets.delete(socket);
          socket.close();
          return;
        }

        const first = await socket.read<TransportReply>();
        if (first.kind !== 'subscribed') {
          throw new Error(first.reason ?? `Expected subscribed reply, got ${first.kind}`);
        }

        while (!cancelled) {
          socket.send({ kind: 'pull' });
          const next = await socket.read<TransportReply>();
          if (cancelled) break;
          if (next.kind === 'item') {
            onItem(next.value as T);
            continue;
          }
          if (next.kind === 'finished') {
            if (next.result && 'Err' in next.result) {
              throw new Error(next.result.Err);
            }
            break;
          }
          if (next.kind === 'aborted' || next.kind === 'binding_retired') {
            throw new Error(next.reason ?? 'Subscription ended.');
          }
          throw new Error(`Unexpected subscription reply: ${next.kind}`);
        }
      } catch (cause) {
        if (!cancelled) {
          onError?.(cause instanceof Error ? cause : new Error(String(cause)));
        }
      } finally {
        if (activeSocket) {
          this.activeSockets.delete(activeSocket);
          activeSocket.close();
        }
      }
    })();

    return () => {
      cancelled = true;
      if (activeSocket) {
        try {
          activeSocket.send({ kind: 'cancel' });
        } catch {
          // Ignore close race.
        }
        this.activeSockets.delete(activeSocket);
        activeSocket.close();
      }
    };
  }

  private closeActive() {
    for (const sock of this.activeSockets) {
      sock.close();
    }
    this.activeSockets.clear();
  }

  agentQuery<K extends AgentMethodsByMode<'query'>>(
    method: K,
    input: AgentMethods[K]['input'],
  ): Promise<AgentOutput<K>> {
    return this.query<AgentOutput<K>>('agent', method, input);
  }

  agentMutate<K extends AgentMethodsByMode<'mutation'>>(
    method: K,
    input: AgentMethods[K]['input'],
    onProgress?: (value: unknown) => void,
    utf8Attachments?: Record<string, string>,
    binaryAttachments?: Record<string, Uint8Array>,
  ): Promise<AgentOutput<K>> {
    return this.mutate<AgentOutput<K>>(
      'agent',
      method,
      input,
      onProgress,
      utf8Attachments,
      binaryAttachments,
    );
  }

  agentSubscribe<K extends AgentMethodsByMode<'subscription'>>(
    method: K,
    input: AgentMethods[K]['input'],
    onItem: (value: AgentOutput<K>) => void,
    onError?: (error: Error) => void,
  ): () => void {
    return this.subscribe<AgentOutput<K>>('agent', method, input, onItem, onError);
  }

  close() {
    if (this.closed) return;
    this.closed = true;
    this.closeActive();
    this.anchor.close();
  }
}
