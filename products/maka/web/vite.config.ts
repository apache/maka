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

import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { defineConfig, type Plugin } from 'vite';

function recordBundleInputs(): Plugin {
  return {
    name: 'maka-record-bundle-inputs',
    generateBundle() {
      const target = process.env.MAKA_WEB_INPUTS_OUT;
      if (!target) return;
      const inputs = [...this.getModuleIds()]
        .filter((id) => !id.startsWith('\0'))
        .map((id) => id.split('?')[0]!)
        .sort();
      writeFileSync(target, JSON.stringify([...new Set(inputs)], null, 2) + '\n');
    },
  };
}

export default defineConfig({
  plugins: [react(), tailwindcss(), recordBundleInputs()],
  resolve: {
    alias: {
      '@shared': resolve(import.meta.dirname, '../../../plugins/shared'),
    },
  },
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: process.env.MAKA_SERVER_URL ?? 'http://127.0.0.1:8444',
        changeOrigin: true,
        ws: true,
      },
    },
  },
  build: {
    target: 'es2022',
    sourcemap: false,
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: 'react', test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/ },
            {
              name: 'markdown',
              test: /node_modules[\\/](react-markdown|remark-|unified|mdast-|micromark|hast-|highlight\.js)[\\/]/,
            },
          ],
        },
      },
    },
  },
});
