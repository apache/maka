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

export { createSpaceClient } from './space.js';

interface Track {
  trackId: string;
  owner: string;
  muted: boolean;
}

export interface AudioTrack extends Track {
  kind: 'audio';
}

export interface VideoTrack extends Track {
  kind: 'video';
}

export type MediaTrack = AudioTrack | VideoTrack;

export interface Microphone {
  id: string;
  name: string;
}

export type SpaceMediaCommand =
  | { op: 'listMicrophones' }
  | { op: 'publishTrack'; kind: 'audio'; deviceId?: string }
  | { op: 'publishTrack'; kind: 'video' }
  | { op: 'unpublishTrack'; trackId: string }
  | { op: 'setTrackMuted'; trackId: string; muted: boolean }
  | { op: 'subscribeTrack'; trackId: string }
  | { op: 'listTracks' };

export interface AudioLevel {
  type: 'audioLevel';
  trackId: string;
  level: number;
}

export type SpaceMediaEvent = AudioLevel | { type: 'tracksChanged'; tracks: MediaTrack[] };

export interface RoomMedia {
  listMicrophones(): Promise<Microphone[]>;
  publishTrack<K extends MediaTrack['kind']>(
    kind: K,
    ...args: K extends 'audio' ? [deviceId?: string] : []
  ): Promise<Extract<MediaTrack, { kind: K }>>;
  unpublishTrack(trackId: string): Promise<void>;
  setTrackMuted(trackId: string, muted: boolean): Promise<void>;
  subscribeTrack(trackId: string): Promise<void>;
  listTracks(): Promise<MediaTrack[]>;
  onAudioLevel(listener: (event: AudioLevel) => void): () => void;
  onTracksChanged(listener: (tracks: MediaTrack[]) => void): () => void;
}
