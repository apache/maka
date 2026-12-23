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

# nsh-system-controls (NSH 0.10 dependency patch)

Source and unmodified Apache-2.0 license come from the published
`nsh-system-controls` 0.2.0 crate (revision
[3d984f8e4168a101c70ef0860537c8d8621edae4](https://github.com/native-shell/nsh-system-controls/tree/3d984f8e4168a101c70ef0860537c8d8621edae4)).
`upstream.json` records original file hashes before the local manifest patch.

Only `Cargo.toml` is modified: NSH dependency requirements are bumped from
`0.8` to `0.10` so `[patch.crates-io]` binds `nsh-system-controls` to Maka's
vendored NSH 0.10.0 crates instead of pulling duplicate 0.8.x crates from
crates.io. The prebuilt Android JAR (`android/nsh-system-controls.jar`) is
omitted from this source checkout (Maka links `nsh-system-controls` only on
the host build and iOS). Drop this vendored patch once an official
`nsh-system-controls` release targeting NSH 0.10 is published on crates.io.
