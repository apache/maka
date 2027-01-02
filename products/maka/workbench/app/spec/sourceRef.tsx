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

import { Scroll, Text, View, type JSX } from 'nsh';
import {
  Button,
  FONT_SIZES,
  ModalDialog,
  ModalFooter,
  ModalHeader,
  proportionalLineHeight,
  resolveSecondaryTextStyle,
  SpecSourceActionsProvider,
  useResolvedTheme,
  useSpecSourceActions,
  type SpecSourceActions,
} from '@maka-agent/ui';
import { tr } from '../locale';
import { type SpecSourceRef } from './sourceRefCore.ts';

export {
  basenameOfPath,
  buildFileLinkTarget,
  buildSessionLinkTarget,
  canOpenSpecSourceRef,
  dispatchSpecSourceRef,
  formatSpecSourceRefLabel,
  normalizeSourceRefPath,
  parseSpecSourceRef,
  toZeroBasedDiffAnchor,
  toZeroBasedFileAnchor,
  toZeroBasedIndex,
  type NormalizedSourceRefPath,
  type SpecSourceRef,
  type ZeroBasedDiffAnchor,
  type ZeroBasedFileAnchor,
} from './sourceRefCore.ts';

export { SpecSourceActionsProvider, useSpecSourceActions, type SpecSourceActions };

function ToolSourceOverlay(props: {
  refData: Extract<SpecSourceRef, { kind: 'tool' }>;
  close: () => void;
}) {
  const theme = () => useResolvedTheme();
  const title = props.refData.label ?? props.refData.toolName ?? tr('Details');
  const subtitle = props.refData.callId ? `#${props.refData.callId}` : props.refData.path;
  return (
    <ModalDialog size="sm" role="alertdialog" dismissOnBackdrop onCancel={props.close}>
      <ModalHeader title={title} description={subtitle} />
      <View style={{ gap: 8, paddingTop: 4, minHeight: 0 }}>
        <If when={Boolean(props.refData.summary)}>
          <Text
            style={{
              fontSize: theme().typography.fontSizes.body,
              lineHeight: proportionalLineHeight(
                theme().typography.fontSizes.body,
                theme().terminal,
              ),
              color: theme().colors.text,
            }}
          >
            {props.refData.summary}
          </Text>
        </If>
        <If when={Boolean(props.refData.detail)}>
          <Scroll style={{ maxHeight: 360 }}>
            <Text
              style={{
                ...resolveSecondaryTextStyle(theme()),
                fontFamily: 'monospace',
                fontSize: FONT_SIZES.caption,
                lineHeight: proportionalLineHeight(FONT_SIZES.caption, theme().terminal),
                color: theme().colors.secondary,
              }}
            >
              {props.refData.detail}
            </Text>
          </Scroll>
        </If>
      </View>
      <ModalFooter>
        <Button size="sm" emphasis="default" label={tr('Close')} onPress={props.close} />
      </ModalFooter>
    </ModalDialog>
  );
}

export function renderToolSourceOverlay(
  refData: Extract<SpecSourceRef, { kind: 'tool' }>,
  close: () => void,
): JSX.Element {
  return <ToolSourceOverlay refData={refData} close={close} />;
}
