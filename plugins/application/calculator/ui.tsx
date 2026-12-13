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

import { Clipboard, cleanup, computed, effect, signal, Storage, type JSX } from 'nsh';
import type { ApplicationHost } from 'maka/host';
import type { UiEmbeddedViewProps, UiModule } from '../../../packages/plugin-sdk/src/workbench.js';
import {
  quickToolView,
  type QuickToolInput,
} from '../../../packages/plugin-sdk/src/workbench-views.js';
import { localizedKeywords, tr } from '../../../products/maka/workbench/app/locale';
import { calculate, calculatorQuery } from './calculate';
import { convertCurrency, formatCurrencyDetail, parseCurrencyQuery } from './currency';
import { createExchangeRatesStore, type ExchangeRatesStore } from './rates';

const calcKeywords = () =>
  localizedKeywords(['calc', 'calculator'], 'launcher.keywords.calculator');

function Calculator(props: { input: QuickToolInput; rates: ExchangeRatesStore }) {
  const { input, rates } = props;
  const expression = computed(() =>
    calculatorQuery(input.query(), input.activeEntry(), calcKeywords()),
  );
  const result = computed(() => calculate(expression()));
  const currency = computed(() => (result() === null ? parseCurrencyQuery(expression()) : null));
  const rateState = signal(rates.getState());

  cleanup(rates.subscribe((next) => rateState.set(next)));

  // Strictly lazy: only hydrate storage or fetch rates when the query is a cross-currency conversion.
  effect(() => {
    const query = currency();
    if (query !== null && query.from !== query.to) {
      void rates.ensureLoaded();
    }
  });

  input.attach({
    items() {
      const value = result();
      if (value !== null) {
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
      }

      const query = currency();
      if (query === null) return [];

      if (query.from === query.to) {
        const sameCurrency = convertCurrency(query, null);
        if (sameCurrency === null) return [];
        return [
          {
            id: 'result',
            title: sameCurrency.formatted,
            detail: sameCurrency.detail,
            icon: 'calculator',
            source: tr('Calculator'),
            action: tr('Copy and close'),
            match: 0,
            run: () =>
              void Clipboard.writeText(sameCurrency.formatted).then(input.close, input.report),
          },
        ];
      }

      const state = rateState();
      if (state.snapshot !== null) {
        const converted = convertCurrency(query, state.snapshot);
        if (converted === null) return [];
        return [
          {
            id: 'result',
            title: converted.formatted,
            detail: converted.detail,
            icon: 'calculator',
            source: tr('Calculator'),
            action: tr('Copy and close'),
            match: 0,
            run: () =>
              void Clipboard.writeText(converted.formatted).then(input.close, input.report),
          },
        ];
      }

      if (state.status === 'error') {
        return [
          {
            id: 'currency-error',
            title: tr('Exchange rates unavailable'),
            detail: tr('Press Enter to retry'),
            icon: 'calculator',
            source: tr('Calculator'),
            action: tr('Retry'),
            match: 0,
            run: () => void rates.retry(),
          },
        ];
      }

      return [
        {
          id: 'currency-loading',
          title: tr('Fetching exchange rates…'),
          detail: formatCurrencyDetail(query),
          icon: 'calculator',
          source: tr('Calculator'),
          action: tr('Refresh'),
          match: 0,
          run: () => void rates.ensureLoaded(),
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

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  const host = context.application as ApplicationHost | undefined;
  const rates = createExchangeRatesStore({
    storage: Storage,
    fetcher: () => {
      if (typeof host?.exchangeRates !== 'function') {
        return Promise.reject(new Error('Exchange rate service is unavailable in this host.'));
      }
      return host.exchangeRates();
    },
  });
  return {
    exports: {
      tool: {
        kind: 'view',
        contract: quickToolView.id,
        render: ({ input }: UiEmbeddedViewProps<QuickToolInput, JSX.Element>) => (
          <Calculator input={input} rates={rates} />
        ),
      },
    },
  };
};
