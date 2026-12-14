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

import { empty, localizePackage, localizedTitle } from '../../shared/package.js';

export default localizePackage({
  schemaVersion: 1,
  id: 'maka.clipboard-history',
  displayName: 'Clipboard History',
  icon: 'clipboard',
  description:
    'Type "cb" in the quick launcher on macOS or Windows to copy recent text, images, PDFs and files again. Unpinned history stays in memory, pinned items are saved locally, and copies marked private are skipped.',
  application: {
    ui: {
      module: 'ui.js',
      configuration: empty,
      imports: {},
      contributions: {
        tool: { kind: 'view', contract: 'maka.quick-launcher.tool' },
        history: {
          kind: 'settings',
          title: localizedTitle('Clipboard History'),
        },
      },
    },
  },
});
