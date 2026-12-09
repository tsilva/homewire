# Homewire TV

An Android TV companion for native TCL backlight reads and absolute controls.
It runs without root and exposes a small HTTPS API to Homewire on the LAN.
The first version supports only the audited Android 12 display-service ABI;
pairing pins the TV model, device, build fingerprint and incremental version.
Do not provision another firmware merely because it uses the TCL brand.

## One-command releases

In Codex, ask “Build and deploy a new TCL companion version” or invoke
`$homewire_build-release`. The skill selects the next unused patch version when
none is specified, then runs this workflow with the existing private bindings.
Ask explicitly for reboot verification when wanted.

After the one-time setup below, run from any directory:

```sh
python3 /path/to/homewire/companion/tv/release.py --version 0.1.5
```

From the repository root, the equivalent is:

```sh
python3 companion/tv/release.py --version 0.1.5
```

Choose an unused version greater than the installed version; `0.1.5` is an example.
The default private configuration is `.local/tv-release.json` under the repository
root, independent of the current working directory. Use `--config /private/path/tv-release.json`
for another saved configuration. Once that file and the toolchain are set up,
future releases need only the command above and an authenticated Infisical session.

The command runs the required Rust checks, Android deployment tests, companion
Java/Python tests and shellcheck, builds and verifies a signed APK, saves its
source and hashes, backs up the installed APK, installs once, and verifies the
installed version/hash, unchanged pairing pin, authenticated native status and
rejection of missing/incorrect credentials. It reads picture settings without
changing them. An existing, reachable, paired companion is required; first
provisioning remains the deliberate procedure below.

Versions are explicit `MAJOR.MINOR.PATCH`, with each component in 0–999. The APK
version code is `MAJOR * 1000000 + MINOR * 1000 + PATCH`, must be positive and must
exceed the installed code. The requested version overrides the manifest's base
version in the built APK; tracked sources are not rewritten during a release.
Each attempted version gets a fresh private directory and cannot be overwritten.
No command publishes, commits, pushes, uninstalls, clears data or retries installs.

### One-time setup

Install Python 3.10+, Rust/Cargo with rustfmt and clippy, shellcheck, zip, JDK 17,
the Infisical CLI, Android platform-tools (adb), platform 35 and build-tools
35.0.0. Android's SDK manager can install the latter:

```sh
sdkmanager 'platform-tools' 'platforms;android-35' 'build-tools;35.0.0'
```

There are no downloaded application dependencies or Gradle plugins. The builder
checks JDK 17, API 35, build-tools 35.0.0 and the required executables. Tool paths
can come from the private configuration or `JAVA_HOME`,
`HOMEWIRE_ANDROID_PLATFORM`, `HOMEWIRE_ANDROID_BUILD_TOOLS`; a standard
`ANDROID_HOME`/`ANDROID_SDK_ROOT` layout is also recognized.

Copy [release.example.json](release.example.json) to ignored
`.local/tv-release.json`, `chmod 600` it, and fill in local paths and existing
pairing/profile references. Paths are relative to this configuration file.
Keep the configuration owner-only, with no secret values; use real inventory
only in ignored `.local/` files. Authenticate the Infisical CLI once.

The signing folder must contain only `HOMEWIRE_TV_SIGNING_KEY_B64` (the existing
base64 PKCS12 signing identity) and `HOMEWIRE_TV_SIGNING_PASSWORD`; preserve this
identity permanently. The separate runtime folder supplies
`HOMEWIRE_SECRET_TV_API_TOKEN`. The command uses native Infisical injection with
an explicit project, environment, instance and non-root folder, disables imports
and expansion, and scopes each injection to the build or deployment child. It
pipes the signing key to apksigner and never writes credentials to disk or logs.
A credential/authentication failure stops the release; renew Infisical login
before starting another candidate.

To sign through an operator-provided executable, pass `--signer /absolute/path`
and `--signer-cert-sha256 DIGEST`. The launcher builds the APK unsigned and
passes only its path, digest, output path and expected public certificate to the
signer. It checks the output certificate and version before marking the build
complete. With `--build-only`, the configuration can contain just `toolchain`
and `artifacts`. Use the full paired-device configuration for deployment.

Authorize ADB on the intended TV. `serial` selects it explicitly. The command
connects the configured TCP serial automatically; the TV must already authorize
this ADB host. TCP setup checks both ADB's reply and transport state, since
`adb connect` can return zero while reporting a failed connection. Transient
connection failures get at most three attempts within 35 seconds, recreating only
the selected offline transport. Authorization failures stop immediately. This
happens before the installer starts and never retries installation or controls.
Normal HTTPS verification connects to the audited profile's host/port.
An operator-managed tunnel can be specified only in the private release config
as `"verify_connect": ["127.0.0.1", 18766]`; this never changes Homewire's LAN config
or the certificate pin. Alternatively, add `"ssh_alias": "managed-phone"` to reuse an existing
FleetMan-managed SSH master. The command checks that master, temporarily forwards
the audited TV's ADB port 5555 and HTTPS port to local ephemeral ports, connects
ADB, and cancels only its own forwards on exit. It never starts another SSH
master or stops shared ADB/SSH services. This option cannot be combined with
`verify_connect`; restore the managed connection through FleetMan if unavailable.
The temporary route configuration contains metadata only and is removed on exit.

### Artifacts, verification and recovery

Each `.local/tv-releases/VERSION/` contains the exact signed `homewire-tv.apk`,
`source.tar.gz`, extracted source, a source/archive/APK hash and signer receipt,
a credential-free `checks.log`, and, after deployment, `installation.json` plus
the previous APK backup. The receipt records `built`, `verified`, or `failed`
and its failed gate. A dirty local source tree is allowed and recorded alongside its content hash and Git commit;
this is a local deployment workflow, not a publication certification.

Build without contacting the TV, then deploy those exact bytes:

```sh
python3 companion/tv/release.py --version 0.1.5 --build-only
python3 companion/tv/release.py --deploy-existing .local/tv-releases/0.1.5
```

Normal deployment verifies the autostart permission but does not prove boot
recovery. To deliberately reboot the TV once after installation and verify the
boot identity changes and the API returns without opening the app, append
`--verify-reboot` to either deployment command:

```sh
python3 companion/tv/release.py --version 0.1.5 --verify-reboot
```

This interrupts viewing. If ADB does not reconnect or boot/API verification
fails, the release remains failed; the command never reboots a second time.

A successful deployment prints `Deployed and verified: ...`; confirm that directory's
`receipt.json` has `phase` set to `"verified"` and `installation.json` records the acceptance
checks. With `--verify-reboot`, `reboot_verified` must also be `true`. A `built`
receipt proves only a signed build, and does not establish a successful deployment.

A connection failure before the installer starts leaves the candidate `built`,
with the failed connection gate recorded. Restore TV/network access and use
`--deploy-existing` for those exact bytes. This retries connection setup only.
Once the installer starts, an uncertain result blocks redeployment of that candidate.

A failed install or post-install check stops immediately, retains the APK,
source, old pairing config and backup, and never reports a verified release.
Inspect the failed gate and the device before taking another action. There is
no automatic rollback after an uncertain transport result.

To restore an earlier saved implementation, rebuild its archived source as a
**higher new version** and deploy it through the same checks:

```sh
python3 companion/tv/release.py --version 0.1.6 --rollback .local/tv-releases/0.1.5
```

This preserves pairing, TLS keys and replay state without relying on Android
release-APK downgrades. Restore the matching Homewire executable/config backup
if the integration also changed. Future private-state schema changes must remain
compatible with these recovery builds. APK backups alone are not a guaranteed
downgrade path. Never uninstall or clear app data to bypass a version/signature gate.

### Standalone build and CI

For a signed local build with credentials already injected:

```sh
python3 companion/tv/build.py --version 0.1.5 --output /private/fresh/homewire-tv.apk
```

For a credential-free compile/package check:

```sh
python3 companion/tv/build.py --unsigned --version 0.1.5 --output /private/fresh/homewire-tv-unsigned.apk
```

The output must not already exist. Every build uses fresh temporary compiler/DEX
outputs. CI compiles the unsigned APK and runs companion Java/Python tests,
Android deployment tests and shellcheck; it receives no signing/runtime credentials
and performs no installation. Production signing and device verification are local.

## Install and pair

Enable and authorize ADB for installation. Prepare a mode-600 private JSON
profile with exactly `host` (literal IP), `port` (8766), `model`, `device`,
`fingerprint`, `incremental`, and `framework_sha256`. The last field is the
audited SHA-256 of `/system_ext/framework/com.tcl.tv.display.jar`.
Keep actual inventory and firmware evidence in ignored `.local/` files.

From the repository root, inject only `HOMEWIRE_SECRET_TV_API_TOKEN` (a random
32-byte lowercase hexadecimal token) from the runtime credential folder:

```sh
python3 companion/tv/install.py --serial ADB_ENDPOINT \
  --apk .local/homewire-tv-v1-HASH.apk --sha256 APK_SHA256 \
  --profile .local/tv-profile.json --output .local/tv-companion.json \
  --backup-directory .local/tv-apk-backups
```

The helper checks live firmware and vendor-framework hash, backs up any existing
APK, installs with `-r`, verifies the installed hash, and opens the app before
pairing to accommodate TCL's provider startup restriction. It enables and
verifies `APP_AUTO_START` for this package on the audited TCL firmware. It sends the token
through ADB stdin to an operator-only provider, never through command arguments.
The provider requires shell UID 2000 and DUMP permission, accepts initial
provisioning once, and never returns the token. TLS keys remain in AndroidKeyStore.
The output contains a credential reference, certificate pin and firmware identity;
merge it under `adapters.tcl.companion` in Homewire's protected config. The helper
also verifies pinned HTTPS authentication and native status before saving this output.
For later full-config checks or Android projection, inject this runtime folder
around the project's existing credential launcher so the TV token and other
adapters' credential references are both available. A root-folder injection alone
does not include this separately scoped token. Only the protected Android runtime
config receives its resolved value; the host config retains the reference.

Open **Homewire TV** to start or stop its foreground service. It requests boot
startup when enabled. Verify startup on the particular TV before
depending on it. A force-stop requires opening the app again.

### Keep the connection available in standby

Some firmware suspends network access even with **Network standby** selected.
For incoming local controls, opt in to **Keep connection available in standby**
in Homewire TV. It defaults to off and persists independently of pairing. While
the connection service is running, this holds one partial wake lock to keep the
CPU available with the screen off. It increases standby energy use. Disabling
the option, stopping the connection, or an API-worker failure releases the lock.
There is no periodic polling or additional worker. Boot startup uses the saved
option when the connection itself is enabled.

Android idle policy can still suppress a non-exempt app's wake locks and network
access. If the connection disappears after idle despite the enabled service and
saved standby option, inspect `dumpsys deviceidle whitelist` and `dumpsys power`.
A reported acquired lock alone does not establish that Android honors it during
idle. See [Android's Doze guidance](https://developer.android.com/training/monitoring-device-state/doze-standby).
For an explicitly authorized standby-access repair, exempt only the companion:

```sh
adb -s TV_ADB_TARGET shell dumpsys deviceidle whitelist
adb -s TV_ADB_TARGET shell dumpsys deviceidle whitelist +eu.tsilva.homewire.tv
```

Record the existing list first and verify that no other entries changed. The
exemption persists across boots and can increase standby energy use; it does not
grant microphone access or replace Network standby. If this operation added the
entry, remove it with `whitelist -eu.tsilva.homewire.tv` when undoing that repair.
If the companion remains reachable in idle but the already-paired Android TV
Remote service times out, inspect that service's package/UID and exemption too.
For installations using `com.google.android.tv.remote.service`, an authorized
operator can add that one service with:

```sh
adb -s TV_ADB_TARGET shell dumpsys deviceidle whitelist +com.google.android.tv.remote.service
```

Verify the exact added entry and preserve every existing exemption. Undo only
an entry added by this repair with
`whitelist -com.google.android.tv.remote.service`; do not disable device idle
globally or exempt unrelated apps to restore TV access.
Validate the asleep display, companion and paired remote access after an idle
interval longer than the observed outage, then verify normal TV routines. Do not
infer reliable wake solely from the exemption or a successful foreground query.

The companion can also wake the screen over its authenticated `/v1/wake` endpoint
when the standby connection is enabled. Set `wake_screen: true` in the TCL
companion configuration to use it through Homewire. The endpoint sends one
absolute screen wake through Android and keeps its attempt in a separate replay
journal. Homewire confirms power through the pinned Android TV Remote service.

The standby connection preserves Network standby and existing Assistant and
microphone settings. The companion requests no microphone capture permission. Keep Android
microphone privacy enabled separately, and verify the selected paired remote
wake key on the actual TV.

After pairing, an authorized ADB operator can also set the option explicitly:

```sh
adb -s TV_ADB_TARGET shell content call \
  --uri content://eu.tsilva.homewire.tv.pairing/config \
  --method standby_connection --arg true
adb -s TV_ADB_TARGET shell content query \
  --uri content://eu.tsilva.homewire.tv.pairing/config
```

Use `--arg false` to disable it. Only shell UID 2000 with DUMP permission may
configure it; a paired firmware match is required. The operator query reports
`standby_connection` and `standby_lock_held`. Confirm the actual
`homewire-tv:standby-connection` partial wake lock and an asleep display through
`dumpsys power`, then test authenticated wake after an idle interval. The HTTPS
status schema and existing pairing are unchanged.

Use the release command for future updates and source-based recovery with the
same signing identity; do not uninstall or clear app data during updates.
That would erase pairing, TLS keys and the replay journal. Restore the matching
Homewire executable/config backup when rolling back an integration. Token
rotation/re-pairing is not exposed by this first API; deliberate reprovisioning
requires stopping clients and clearing app data, then pairing and pinning anew.

## Visual navigation prototype

The companion includes an opt-in, experimental accessibility service for screen
capture and navigation. Open Android accessibility settings from Homewire TV
and explicitly enable **Homewire TV visual prototype**. Disable it there to
remove capture and navigation access. An APK update alone does not enable it.
There is no microphone access, root requirement or shell execution endpoint.

The following endpoints use the same certificate pin, bearer token and paired
firmware checks as the backlight API:

- `GET /v1/prototype/status`: whether the service is connected and a bounded
  description of the current input focus. Focus text is private screen data.
- `GET /v1/readback`: focus, foreground package and optional Android media
  sessions. See [playback setup](../../docs/devices.md#playback-readback).
  A connected accessibility service supplies foreground focus; Android notification
  access separately permits session reads. An APK update enables neither.
  Notification contents are never inspected. JSON replies are bounded to 32 KiB.
- `GET /v1/prototype/screenshot`: one JPEG, at most 1280 × 720 and 2 MiB.
  Capture fails explicitly when unavailable; secure content can appear blank.
  Images are not retained on the TV. Save any diagnostic captures only in an
  ignored, protected local directory.
- `POST /v1/prototype/navigation`: JSON
  `{"action":"right","request_id":"32_LOWERCASE_HEX_CHARACTERS"}` in that
  field order. Actions are `up`, `down`, `left`, `right`, `select`, `back`, `home`.
  Attempts are persisted before sending, with a separate history of the last
  16 IDs. Never retry an uncertain action; obtain a new screenshot first.

Android 12 directional movement uses accessibility input-focus search and focus
actions; select uses the focused node's click action. Back and Home use Android
global actions. These are not arbitrary remote key events, and support depends
on the foreground app exposing suitable nodes. `accepted` is Android's action
acknowledgement; `verified` remains false until a client checks the resulting
screen. Missing focus or unsupported actions are reported without falling back
to privileged input injection. Homewire exposes these through the standard
`media_screen_status`, `media_screenshot` and `media_navigate` MCP tools for
`media_player.tcl` when its companion is configured. Navigation requires
`--allow-control`. MCP screenshots are limited to 512 KiB so one image and its
metadata fit the existing private IPC reply budget; larger captures fail
explicitly. The APK's separate direct HTTPS bound remains 2 MiB.

For a harmless on-device target, open the exported
`eu.tsilva.homewire.tv/.VisionTestActivity` with an authorized ADB operator.
Its four focusable buttons only update an on-screen selection counter. Test
navigation there before attempting actions in other apps. Captures are bounded
to an 8,294,400-pixel source, requested one at a time with a two-second capture
deadline, and released after JPEG encoding.

## API and limits

TLS 1.2 on the configured LAN port; clients must verify the exact paired
certificate SHA-256 **before** sending `Authorization: Bearer TOKEN`.
Unauthenticated requests receive 401. No cleartext listener exists.

- `GET /v1/status`: protocol version 1, manufacturer, model, device, fingerprint,
  incremental build and current native `backlight_level` (0–100).
- `POST /v1/backlight`: JSON `{"backlight_level":50,"request_id":"32_LOWERCASE_HEX_CHARACTERS"}`.
  Send fields in that order. Returns `request_id`, `applied`, `verified`, and
  fresh `status`. The setting applies to the current picture mode and is saved.

Native reads use transaction 101; writes use transaction 100 with CURRENT (0)
and EXEC_SAVE (2). Every operation verifies paired firmware and the Binder
descriptor. No other vendor transactions or shell command execution are exposed.
Status reads do not change display settings.

The server uses one blocking worker and one active client. Request headers are
bounded to 4096 bytes, bodies to 256, JSON responses to 4096, and sockets to a
3-second read timeout. Malformed framing, duplicate headers, chunked input,
invalid ranges and unknown routes fail explicitly. Slow clients can temporarily
delay access, so expose the port only on a trusted LAN.

The server durably records each of the last 16 request IDs before any native
write; duplicates return 409 even after restart. An uncertain pending control
blocks conflicting writes for 120 seconds unless a fresh matching reading
resolves it. This is bounded replay protection, not permanent deduplication:
always generate a fresh ID for each deliberate operation and never automatically
retry a failed control. Homewire sends a single POST, verifies the reported
identity and level, and skips matching values after a fresh GET.

Run repository Rust checks and Android deployment tests alongside `test.sh`.
Run `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s companion/tv/tests -p 'test_*.py'`
from the repository root for installation validation tests.
Hardware validation must check pinned authentication, status, a deliberate
absolute control with restoration, and state preservation after a signed update.
Foreground service and boot behavior require checks on the actual firmware.

## License

[MIT License](../../LICENSE).
