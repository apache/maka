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

export type ServiceInterface = Extract<Contract['interface'], { kind: 'service' }>;
export type ServiceMethod = Exclude<ServiceInterface['methods'][string], undefined>;

export type ServiceContract = Contract & {
  interface: {
    kind: 'service';
    methods: Record<string, ServiceMethod | undefined>;
  };
};

type Exact<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;

type IsUnion<T, U = T> = T extends unknown ? ([U] extends [T] ? false : true) : never;

type DefiniteKey<K> = string extends K ? never : IsUnion<K> extends true ? never : K;

type DefiniteTupleKeys<
  T extends readonly string[],
  Acc extends string = never,
> = T extends readonly [infer Head extends string, ...infer Tail extends readonly string[]]
  ? DefiniteTupleKeys<Tail, Acc | DefiniteKey<Head>>
  : T extends readonly [...infer Init extends readonly string[], infer Last extends string]
    ? DefiniteTupleKeys<Init, Acc | DefiniteKey<Last>>
    : Acc;

type ContractKeyFor<C extends ServiceContract> = {
  [K in keyof typeof contracts & keyof ServiceMethods]: Exact<
    C['name'],
    (typeof contracts)[K]['name']
  > extends true
    ? Exact<C['version'], (typeof contracts)[K]['version']> extends true
      ? K
      : never
    : never;
}[keyof typeof contracts & keyof ServiceMethods];

export type ContractMethodName<C extends ServiceContract> =
  string extends keyof C['interface']['methods']
    ? [ContractKeyFor<C>] extends [never]
      ? string
      : Extract<keyof ServiceMethods[ContractKeyFor<C>], string>
    : Extract<keyof C['interface']['methods'], string>;

type MethodValue<
  C extends ServiceContract,
  K extends string,
> = K extends keyof C['interface']['methods']
  ? Exclude<C['interface']['methods'][K], undefined>
  : ServiceMethod;

type PickedSingleContract<C extends ServiceContract, T extends readonly string[]> = Omit<
  C,
  'interface'
> & {
  interface: {
    kind: 'service';
    methods: {
      [K in DefiniteTupleKeys<T>]: MethodValue<C, K>;
    } & {
      [K in Exclude<T[number], DefiniteTupleKeys<T>>]?: MethodValue<C, K>;
    };
  };
};

export type PickedContract<
  C extends ServiceContract,
  T extends readonly [string, ...string[]],
> = T extends readonly string[] ? PickedSingleContract<C, T> : never;

/**
 * Narrow a service contract to the exact methods an entry calls.
 * Host planning accepts any non-empty method subset (width subtyping) and
 * rejects runtime calls outside the declared subset.
 */
export function pickContract<
  C extends ServiceContract,
  const T extends readonly [ContractMethodName<C>, ...ContractMethodName<C>[]],
>(contract: C, methods: T): PickedContract<C, T> {
  if (contract.interface.kind !== 'service') {
    throw new Error(`Contract "${contract.name}" is not a service contract.`);
  }
  if (methods.length === 0) {
    throw new Error(`pickContract("${contract.name}") requires at least one method.`);
  }
  const entries: Array<[string, ServiceMethod]> = [];
  for (const name of methods) {
    if (!Object.hasOwn(contract.interface.methods, name)) {
      throw new Error(`Contract "${contract.name}" does not declare method "${name}".`);
    }
    const method = contract.interface.methods[name];
    if (!method) {
      throw new Error(`Contract "${contract.name}" does not declare method "${name}".`);
    }
    entries.push([name, method]);
  }
  return {
    ...contract,
    interface: {
      kind: 'service',
      methods: Object.fromEntries(entries),
    },
  } as unknown as PickedContract<C, T>;
}
