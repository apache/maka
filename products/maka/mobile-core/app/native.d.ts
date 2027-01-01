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
    command(name: 'captureTextFromCamera'): void;
    command(name: 'appendParagraph', text: string): void;
  }
}

declare module 'maka/host' {
  export interface UploadFile {
    readonly name: string;
    readonly mime: string;
    readonly size: number;
    present(): Promise<void>;
    dispose(): void;
  }
  export interface MediaPick {
    readonly video: boolean;
    readonly name: string;
    load(): Promise<{ name: string } | { duration: number; thumbnail: string | null }>;
    photo(): Blob;
    encode(): Promise<UploadFile>;
    shareOriginal(): Promise<void>;
    dispose(): void;
  }
  export const iosAttachments: {
    pickFiles(limit: number, inlineBytes: number): Promise<(File | UploadFile)[]>;
    referenceDrag(
      view: import('nsh').ViewRef,
      scope: string,
      key: string,
      event: ((key: string) => void) | undefined,
    ): Promise<void>;
    imageDrag(view: import('nsh').ViewRef, blobUrl: string): Promise<void>;
    pickMedia(camera: boolean, limit: number): Promise<MediaPick[]>;
    supportsDocument(mimeType: string): boolean;
    documentPreview(
      mimeType: string,
      name: string,
    ): {
      present(blobUrl: string): Promise<File | null>;
      presentGallery(
        blobUrl: string,
        index: number,
        count: number,
        request: (index: number | null) => void,
        loading: string,
      ): Promise<void>;
      supply(index: number, blobUrl: string, mimeType: string, name: string): Promise<void>;
      dispose(): void;
    } | null;
    workspaceExport(name: string): Promise<{
      append(dataBase64: string, length: number): Promise<void>;
      share(): Promise<void>;
      dispose(): void;
    }>;
    copyModelInvite(uri: string): Promise<void>;
    copyPng(blobUrl: string): Promise<void>;
    share(blobUrl: string, name: string): Promise<void>;
    scanTextAvailable(): Promise<boolean>;
    liveText(image: import('nsh').ViewRef): void;
    scanAvailable(): Promise<boolean>;
    scanDocument(): Promise<File | null>;
    cancelScan(): void;
    upload(
      rootId: string,
      generation: number,
      sessionId: string,
      attemptId: string,
      name: string,
      source: string | UploadFile,
    ): Promise<import('./state/attachments').UploadResult>;
    cancel(attemptId: string): void;
    cancelBeforeConfirm(attemptId: string): void;
    exportDiagnostics(): Promise<boolean>;
    exportText(format: 'md' | 'txt' | 'diagnostics', text: string): Promise<boolean>;
  };
}
