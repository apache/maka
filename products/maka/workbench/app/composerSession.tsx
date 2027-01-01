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

import { AttachmentPicker } from 'maka/host';
import { platform, type JSX } from 'nsh';
import type {
  ComposerAttachments,
  ComposerIntake,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { projectUploadRow, type AttachmentDraft } from './attachmentDraft';
import type { Host } from './host';
import { immutableAsset } from './immutableAsset';
import { FONT_SIZES, PILL, lookRadius, useResolvedTheme } from '@maka-agent/ui';

/** Keep the native upload owner and receipt lifecycle inside the session. */
export function projectComposerAttachments(
  draft: AttachmentDraft,
  host: Host,
): ComposerAttachments<JSX.Element> {
  return {
    sessionId: draft.sessionId,
    files: draft.files,
    rows: () => draft.rows().map(projectUploadRow),
    ids: draft.ids,
    picker: draft.picker,
    restoring: draft.restoring,
    error: draft.error,
    notice: draft.notice,
    recovering: draft.recovering,
    imageUri: (read) => host.assetUri(immutableAsset('attachment-image', read)),
    renderPicker: (input) => {
      const theme = () => useResolvedTheme();
      const isTouch = () => platform.idiom === 'phone' || platform.idiom === 'pad';
      const inputStyle = () => ({
        fontSize: isTouch() ? 16 : FONT_SIZES.body,
        lineHeight: theme().terminal ? 16 : isTouch() ? 22 : 20,
      });
      return (
        <AttachmentPicker
          client={draft.client}
          {...input}
          textStyle={{ ...inputStyle(), color: theme().colors.secondary }}
          borderColor={theme().colors.line}
          buttonRadius={theme().terminal ? 0 : lookRadius(theme().look, PILL)}
          onStatus={draft.status}
        />
      );
    },
    intake: (input: ComposerIntake, onText?: (text: string) => void) =>
      draft.observeIntake(draft.client.beginIntake(input), onText),
    open: draft.open,
    remove: draft.remove,
    reportError: draft.reportError,
    notify: draft.notify,
    clearNotice: draft.clearNotice,
  };
}
