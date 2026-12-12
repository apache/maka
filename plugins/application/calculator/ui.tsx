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

import { Clipboard, computed, type JSX } from 'nsh';
import type { UiEmbeddedViewProps, UiModule } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { calculate, calculatorQuery } from './calculate';

const calcKeywords = () =>
  localizedKeywords(['calc', 'calculator'], 'launcher.keywords.calculator');

function Calculator(props: { input: QuickToolInput }) {
  const { input } = props;
  const expression = computed(() =>
    calculatorQuery(input.query(), input.activeEntry(), calcKeywords()),
  );
  const result = computed(() => calculate(expression()));
  input.attach({
    items() {
      const value = result();
      if (value === null) return [];
      return [
        {
          id: 'result',
          title: value,
          detail: expression(),
          icon: 'calculator',
          source: tr('Calculator'),
          action: tr('Copy and close'),
          match: 0,
          run: () => void Clipboard.writeText(value).then(input.close, input.report),
        },
      ];
    },
    entries: () => [
      {
        id: 'calc',
        title: tr('Calculator'),
        icon: 'calculator',
        keywords: calcKeywords(),
        placeholder: '24 * 7, 10 km to mi',
      },
    ],
    emptyMessage: () =>
      input.activeEntry() === 'calc' && expression() === ''
        ? tr('Type an expression, e.g. 24 * 7 or 10 km to mi')
        : '',
  });
  return null;
}

export const activate: UiModule<JSX.Element>['activate'] = () => {
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) => (
          <Calculator input={input} />
        ),
      },
    },
  };
};
