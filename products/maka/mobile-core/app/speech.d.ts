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

declare module 'nsh-extra' {
  export type SpeechErrorCode =
    | 'not-allowed'
    | 'no-speech'
    | 'audio-capture'
    | 'network'
    | 'language-not-supported'
    | 'model-unavailable'
    | 'busy'
    | 'unavailable'
    | 'failed';

  export interface SpeechOptions {
    lang?: string;
    interim?: boolean;
  }

  export interface SpeechSession {
    on(event: 'start', listener: () => void): () => void;
    on(event: 'result', listener: (result: { text: string; isFinal: boolean }) => void): () => void;
    on(
      event: 'end',
      listener: (end: { text: string; error?: SpeechErrorCode | string }) => void,
    ): () => void;
    stop(): void;
    abort(): void;
  }
  export const Speech: {
    available?(): Promise<boolean>;
    start(options?: SpeechOptions): SpeechSession;
  };
}

declare module 'maka/ios' {
  export const iosDictation: {
    open(
      rootId: string,
      generation: number,
      connectionId: string,
      revision: number,
    ): {
      run(started: () => void): Promise<string>;
      stop(): void;
      abort(): void;
    };
  };
}
