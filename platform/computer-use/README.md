<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Computer Use

The Host exposes two mutations, Desktop and Browser. Each accepts up to six steps. Omit steps to observe. Group short edits and put operations that navigate or open a window last. Read the returned stop and unknownStep before planning new input. An unknown step may already have taken effect.

Desktop uses macOS Accessibility and ScreenCaptureKit with the native-desktop feature. Browser uses CDP or the Chrome extension. Both use logical pixels and accept an element ID or a point. Apps, windows and tab listings return results without opening Computer Stage. An active Run shares its five most recent targets with viewers. A completed Run can display the last frame. Stop and revocation clear it.

```js
await tools.Desktop({steps: [{op: "windows"}]})
await tools.Browser({steps: [{op: "tabs", action: "list"}]})
```

To use the bundled extension, export it to an empty directory, load it unpacked in Chrome, then register its extension ID.

```sh
maka browser extension --output /absolute/path/maka-browser-extension
maka browser install --provider maka --extension-id <EXTENSION_ID>
```
