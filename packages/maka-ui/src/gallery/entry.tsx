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

import { host, mount } from 'nsh';
import { Window } from 'nsh/desktop';
import { GalleryApp } from './GalleryApp.tsx';

mount(() => {
  const params = (host?.params ?? {}) as Record<string, unknown>;
  if (params.windowed === true) {
    const width = typeof params.width === 'number' && params.width > 0 ? params.width : 1280;
    const height = typeof params.height === 'number' && params.height > 0 ? params.height : 860;
    return (
      <Window
        id="main"
        title="Maka Design System Gallery"
        defaultSize={{ width, height }}
        minSize={{ width: 960, height: 640 }}
        defaultPosition="center"
        onClosePress={() => {
          try {
            host.post('gallery.quit');
          } catch {
            // Ignore if host does not register a quit handler.
          }
        }}
      >
        <GalleryApp />
      </Window>
    );
  }
  return <GalleryApp />;
});
