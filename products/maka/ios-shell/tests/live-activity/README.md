<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements. See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership. The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License. You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied. See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# Live Activity simulator experiment

This is a standalone simulator-only fixture, not the Maka app or an IPA. It builds
an ad-hoc signed SwiftUI host and embedded WidgetKit extension, and requires an
already booted Apple Silicon iOS simulator (iOS 16.1 or later). No Apple account,
provisioning profile, APNs or Host connection is used.

```
./run.sh SIMULATOR_UDID --scenario       # production manager lifecycle with synthetic snapshots
./run.sh SIMULATOR_UDID --no-extension   # extension removed; must not start an activity
./run.sh SIMULATOR_UDID                  # interactive synthetic controls
```

The fixture uses the production manager and widget but never connects a Host.
It checks retained stale waiting, expired running cleanup, foreground zero,
cleanup/refresh ordering and replacing a system-ended activity whose last snapshot
still shows running work. It checks system state, not lock-screen rendering, tap
routing, suspended timing, device signing or side-loading. iOS 16.1 lacks
ActivityKit's stale-date API; newer systems receive a five-minute stale date,
not a promise of background execution.

The fixture does not register the production `maka` URL scheme, so tapping its
widget is not a test of Maka navigation. The optional distribution helper is
`scripts/rust/package-ios-live-activity.mjs`; it takes a newly built unsigned app
and writes a separate unsigned IPA. It does not change the default IPA or signing
workflow. AltStore can remove app extensions at installation, in which case this
feature is unavailable. Keeping an extension consumes an additional App ID and
may consume an active app slot. AltStore signing and installation need device
verification; a simulator run is not evidence of device compatibility.
