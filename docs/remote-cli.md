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

# Remote & Headless CLI Guide

Run Maka Host on a headless Linux/macOS server and connect from Maka Desktop, iOS, or Web — over Tailscale, a private LAN, or a self-hosted Public Relay.

## Default State Root & Output Format

- `--root <DIR>` is optional for `maka host setup`, `serve`, `join`, `leave`, `relay`, and `access`. When omitted, all commands share this account's default State Root (`~/.local/share/Maka/runtime-host-rust` on Linux, `~/Library/Application Support/Maka/runtime-host-rust` on macOS).
- In an interactive terminal, `maka host setup`, `join`, `leave`, `relay`, `access`, and `maka server invite` print human-readable summaries; pass `--json` (or pipe stdout) for stable single-line JSON. Operational commands (`maka host status`, `logs`, `restart`, `stop`) always emit JSON.

## 1. Install and Start the Headless Host

Install and start the managed background service (systemd user service on Linux, launchd on macOS):

```sh
maka host setup --mode supervised
```

On Linux without an active graphical login, enable systemd user lingering once so the supervised Host stays running after SSH logout:

```sh
loginctl enable-linger "$USER"
```

For foreground / container runs without a service manager:

```sh
maka host serve
```

## 2. Connect via Maka Server (Recommended for Tailscale / LAN)

A Maka Server gives you a fleet directory, built-in relay, optional session mirror, and Web console. You can either turn on the **Built-in Maka Server** in Maka Desktop (**Settings -> Remote Access**) or run a standalone server on a machine reachable over Tailscale/VPN:

```sh
# Standalone Maka Server over HTTPS (self-signed cert pinned in invite links)
maka server up \
  --https 0.0.0.0:3340 \
  --api-https 0.0.0.0:3341 \
  --advertise-host 100.64.0.10 \
  --self-signed --tls-san 100.64.0.10 \
  --state-dir ~/.local/share/maka-server \
  --admin-token-env MAKA_ADMIN_TOKEN \
  --web
```

Create an invite link (works for both Built-in Server in Desktop UI and standalone CLI):

```sh
maka server invite \
  --server https://100.64.0.10:3341 \
  --admin-token "$MAKA_ADMIN_TOKEN" \
  --cert-sha256 <PIN_FROM_SERVER_READY> \
  --role host
```

### Join the Headless Host

`maka host join` works whether the Host is already running (hot-applies over the local control socket) or stopped (persists membership for the next start):

```sh
maka host join --invite-link 'maka://server/v1?...'
```

If your server runs plaintext `http://` over an encrypted Tailscale or WireGuard tunnel (instead of HTTPS), pass `--allow-insecure-http` explicitly so invitation and host tokens are never sent in cleartext by mistake on untrusted networks:

```sh
maka host join --invite-link 'maka://server/v1?url=http%3A%2F%2F100.64.0.10%3A3341&invite=...' --allow-insecure-http
```

Optional flags: `--name <DISPLAY_NAME>`, `--no-mirror`, `--no-config-sync`, `--root <DIR>`.

### Leave a Maka Server

Disconnect cleanly (hot-disconnects if running, or cleans persisted membership and adopted shared config if stopped):

```sh
maka host leave
```

## 3. Connect via Public Relay & Personal Pairing

If you do not run a Maka Server, configure a persistent self-hosted Public Relay (`maka relay`) on the headless Host. Personal pairing (`maka host access invite`) always uses a relay rendezvous and upgrades to direct QUIC when reachable (unless `--relay-only` is set).

```sh
# Persist a Public Relay (hot-applies if the Host is running; loads automatically on supervised start)
maka host relay set https://relay.example.com

# With optional QUIC port, TLS pin / CA, Bearer token (from env), or relay-only mode:
maka host relay set https://relay.example.com \
  --quic-port 7842 \
  --cert-sha256 <64_HEX_SHA256> \
  --auth-token-env MAKA_RELAY_TOKEN \
  --relay-only

# Wait until status reports connected (also shows any active SAS pairing code)
maka host relay show

# Once connected, issue a one-time signed pairing URI
# (paste in Maka Desktop/iOS -> Remote Access -> Pair a computer)
maka host access invite

# List or revoke paired native peers
maka host access peers
maka host access revoke --peer-id <PEER_ID>

# Disable and clear persistent Public Relay settings (and saved relay Bearer tokens)
maka host relay clear
```

When pairing against a supervised background Host, run `maka host relay show` while Desktop/iOS connects to view and compare the 6-digit verification code (SAS) before confirming.

## 4. Operations & Troubleshooting

Check deployment and live Host status (pass `--root-id <ROOT_ID>` from `maka host setup`, or `--root <DIR>`):

```sh
maka host status --root-id <ROOT_ID>
# or by directory:
maka host status --root ~/.local/share/Maka/runtime-host-rust
```

Tail captured Host logs:

```sh
maka host logs --root-id <ROOT_ID> --follow
```

Restart or stop a managed deployment (get `deploymentId` and `configRevision` from `maka host status`):

```sh
maka host restart \
  --root-id <ROOT_ID> \
  --expected-deployment-id <DEPLOYMENT_ID> \
  --expected-revision <REVISION>

maka host stop \
  --root-id <ROOT_ID> \
  --expected-deployment-id <DEPLOYMENT_ID> \
  --expected-revision <REVISION>
```

For scripting and automation, append `--json` to `host setup`, `join`, `leave`, `relay`, `access`, or `server invite` (or pipe stdout).
