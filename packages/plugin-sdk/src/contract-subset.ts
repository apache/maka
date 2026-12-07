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

import type { contracts } from './contracts.js';
import type { ServiceMethods } from './generated/methods.js';
import type { Contract } from './generated/runtime.js';

export type ServiceContract = Contract & {
  interface: Extract<Contract['interface'], { kind: 'service' }>;
};

type ContractKeyFor<C extends ServiceContract> = {
  [K in keyof typeof contracts &
    keyof ServiceMethods]: (typeof contracts)[K]['name'] extends C['name']
    ? (typeof contracts)[K]['version'] extends C['version']
      ? K
      : never
    : never;
}[keyof typeof contracts & keyof ServiceMethods];

export type ContractMethodName<C extends ServiceContract> = [ContractKeyFor<C>] extends [never]
  ? string
  : Extract<keyof ServiceMethods[ContractKeyFor<C>], string>;

/**
 * Narrow a service contract to the exact methods an entry calls.
 * Host planning accepts any non-empty method subset (width subtyping) and
 * rejects runtime calls outside the declared subset.
 */
export function pickContract<
  C extends ServiceContract,
  M extends ContractMethodName<C> = ContractMethodName<C>,
>(contract: C, methods: readonly [M, ...M[]]): C {
  if (contract.interface.kind !== 'service') {
    throw new Error(`Contract "${contract.name}" is not a service contract.`);
  }
  if (methods.length === 0) {
    throw new Error(`pickContract("${contract.name}") requires at least one method.`);
  }
  const picked: Record<string, (typeof contract.interface.methods)[string]> = {};
  for (const name of methods) {
    if (!Object.hasOwn(contract.interface.methods, name)) {
      throw new Error(`Contract "${contract.name}" does not declare method "${name}".`);
    }
    picked[name] = contract.interface.methods[name];
  }
  return {
    ...contract,
    interface: {
      kind: 'service',
      methods: picked,
    },
  };
}
