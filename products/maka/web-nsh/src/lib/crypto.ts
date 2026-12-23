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

import * as ed from '@noble/ed25519';
import { sha512 } from '@noble/hashes/sha2.js';

ed.etc.sha512Sync = (...messages: Uint8Array[]) => sha512(ed.etc.concatBytes(...messages));

const ENROLLMENT_DOMAIN = 'maka.server.enrollment.v1\0';

export function bytesToHex(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i++) {
    out += bytes[i]!.toString(16).padStart(2, '0');
  }
  return out;
}

export function enrollmentSigningPayload(inviteToken: string): Uint8Array<ArrayBuffer> {
  const encoded = new TextEncoder().encode(`${ENROLLMENT_DOMAIN}device\n${inviteToken}`);
  return new Uint8Array(encoded);
}

/** Pure-JS Ed25519 enrollment fallback for non-HTTPS private networks (e.g. Tailscale/WireGuard HTTP). */
export function createDeviceEnrollmentProofPureJs(inviteToken: string): {
  peerId: string;
  proof: string;
} {
  const privateKey = ed.utils.randomPrivateKey();
  const publicKey = ed.getPublicKey(privateKey);
  const signature = ed.sign(enrollmentSigningPayload(inviteToken), privateKey);
  return {
    peerId: bytesToHex(publicKey),
    proof: bytesToHex(signature),
  };
}

export async function createDeviceEnrollmentProof(inviteToken: string): Promise<{
  peerId: string;
  proof: string;
}> {
  const subtle = (
    globalThis.crypto as
      | {
          subtle?: {
            generateKey(
              alg: string,
              extractable: boolean,
              usages: string[],
            ): Promise<{ publicKey: unknown; privateKey: unknown }>;
            exportKey(format: string, key: unknown): Promise<ArrayBuffer>;
            sign(alg: string, key: unknown, data: Uint8Array): Promise<ArrayBuffer>;
          };
        }
      | undefined
  )?.subtle;
  if (subtle) {
    try {
      const keyPair = await subtle.generateKey('Ed25519', true, ['sign', 'verify']);
      const rawPublic = new Uint8Array(await subtle.exportKey('raw', keyPair.publicKey));
      const payload = enrollmentSigningPayload(inviteToken);
      const signature = new Uint8Array(await subtle.sign('Ed25519', keyPair.privateKey, payload));
      return {
        peerId: bytesToHex(rawPublic),
        proof: bytesToHex(signature),
      };
    } catch {
      // Fall back to pure-JS Ed25519 if the browser's WebCrypto lacks Ed25519 support.
    }
  }
  return createDeviceEnrollmentProofPureJs(inviteToken);
}

export function buildServerInviteLink(params: {
  controlPeerId?: string | null;
  controlRelays?: Array<{
    url: string;
    quicPort?: number | null;
    certSha256?: string | null;
  }>;
  relayGrants?: Record<string, string>;
  serverUrl: string;
  serverUrls?: string[];
  token: string;
  certSha256?: string | null;
  role?: 'host' | 'device' | 'any';
}): string {
  const query = new URLSearchParams();
  if (params.controlPeerId && params.controlRelays && params.controlRelays.length > 0) {
    query.set('controlPeerId', params.controlPeerId);
    query.set('controlRelays', JSON.stringify(params.controlRelays));
    if (params.relayGrants && Object.keys(params.relayGrants).length > 0) {
      query.set('relayGrants', JSON.stringify(params.relayGrants));
    }
  }
  query.set('url', params.serverUrl);
  for (const alt of params.serverUrls ?? []) {
    if (alt && alt !== params.serverUrl) query.append('alt', alt);
  }
  query.set('invite', params.token);
  if (params.certSha256) query.set('pin', params.certSha256);
  if (params.role) query.set('role', params.role);
  return `maka://server/v1?${query.toString()}`;
}

function isNonLoopbackHttp(serverUrl: string): boolean {
  try {
    const parsed = new URL(serverUrl);
    if (parsed.protocol !== 'http:') return false;
    const host = parsed.hostname.toLowerCase();
    return host !== 'localhost' && host !== '127.0.0.1' && host !== '[::1]' && host !== '::1';
  } catch {
    return false;
  }
}

export function buildHostJoinCommand(params: {
  serverUrl: string;
  token: string;
  rootPath?: string;
  certSha256?: string | null;
  label?: string;
}): string {
  const root = params.rootPath?.trim() || '~/.maka/root';
  const parts = [
    'maka host join',
    shellQuote(params.serverUrl),
    '--token',
    shellQuote(params.token),
    '--root',
    shellQuote(root),
  ];
  if (params.label?.trim()) {
    parts.push('--name', shellQuote(params.label.trim()));
  }
  if (params.certSha256) {
    parts.push('--cert-sha256', shellQuote(params.certSha256));
  }
  if (isNonLoopbackHttp(params.serverUrl)) {
    parts.push('--allow-insecure-http');
  }
  return parts.join(' ');
}

function shellQuote(value: string): string {
  if (/^(?:~\/)?[a-zA-Z0-9_./:@%+-]+$/.test(value)) return value;
  return `'${value.replace(/'/g, "'\\''")}'`;
}
