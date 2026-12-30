#!/usr/bin/env node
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

import { join } from 'node:path';
import { FORGE_STORE_MAX_SIZE, installForge } from '../ci/setup.mjs';

const installed = await installForge({
  ci: false,
  targets: process.env.RUST_TARGETS || 'wasm32-unknown-unknown',
});
console.log(`Forge ${installed.version} installed in ${installed.home}`);
console.log(`Shared build store: ${join(installed.home, 'store')}`);
console.log('Build with Forge: just build-forge (or MAKA_USE_FORGE=1 just build)');
console.log(`Or put Forge first on PATH: export PATH="${installed.bin}:$PATH"`);
console.log(
  `Cap shared cache size: "${installed.forge}" store gc --max-size ${FORGE_STORE_MAX_SIZE}`,
);
