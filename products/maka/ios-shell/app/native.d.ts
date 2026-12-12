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

/// <reference path="./share.d.ts" />
/// <reference path="./speech.d.ts" />

import 'maka/host';
import 'nsh';

declare module 'nsh' {
  interface InputRef {
    command(name: 'appendParagraph', text: string): void;
  }
}

declare module 'maka/host' {
  export const iosAttachments: {
    upload(
      rootId: string,
      generation: number,
      sessionId: string,
      attemptId: string,
      name: string,
      blobUrl: string,
    ): Promise<import('./state/attachments').UploadResult>;
    cancel(attemptId: string): void;
    cancelBeforeConfirm(attemptId: string): void;
  };
}
