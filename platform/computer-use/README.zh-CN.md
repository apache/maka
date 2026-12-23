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

Host 提供 Desktop 和 Browser 两个 Mutation。每批最多六步，省略 steps 直接观察。可以合并短编辑，把导航或打开新窗口放在最后。继续操作前检查 stop 和 unknownStep，结果未知的步骤可能已经生效。

Desktop 在 native-desktop 下使用 macOS Accessibility 和 ScreenCaptureKit。Browser 通过 CDP 或 Chrome 扩展操作网页。两者都使用逻辑像素，接受元素 ID 或坐标。仅列举应用、窗口、标签页时结果放在 results，不打开 Computer Stage。运行中与查看者共享最近触达的五个目标，正常结束后可以回看静帧，Stop 或撤权会清图。

```js
await tools.Desktop({steps: [{op: "windows"}]})
await tools.Browser({steps: [{op: "tabs", action: "list"}]})
```

使用内置扩展时，导出到空目录，在 Chrome 中加载已解压的扩展，随后注册扩展 ID。

```sh
maka browser extension --output /absolute/path/maka-browser-extension
maka browser install --provider maka --extension-id <EXTENSION_ID>
```
