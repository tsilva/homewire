# Managed SSH staging and recovery

Use this for Android daemon activation or rollback. All concrete aliases, device
IDs, root commands, UIDs, SELinux contexts and paths come from the caller's current
private bindings and live read-only checks. Keep them out of this skill and public
repository documentation.

## Transport and preflight

Check the configured master with `ssh -O check ALIAS` once. Reuse that connection
for every command. An operator transport can forbid accidental fallback using
OpenSSH `ControlMaster=no`, `ProxyCommand=/usr/bin/false`, `BatchMode=yes`, and
disabled fresh authentication methods. Keep the existing SSH configuration and
pinned keys. If the master is missing, follow FleetMan's current policy: network
backoff may recover routing; a signing pause requires the user's signing approval
and at most one authorized reconnect attempt. Do not retry failed controls.

Homewire's `scripts/android/deployment.py`, `phone.py`, `direct_boot.py`,
`isolate.py` and `lockdown.py` contain the maintained layout, service, config,
confinement and instruction-generation logic. Some entry points use legacy ADB;
adapt their transport to managed SSH, without enabling phone ADB or running an
ADB installer. Avoid importing a private helper with mutation side effects.

Read the configured Android root executable, package UID/GID and storage context
from the current installation. Never assume historical numeric IDs or copy a
previous device's paths. Invoke root and package-owner operations separately;
remove inherited preload/library overrides from the root shell and use the
established package environment for owner commands. Pass payloads on stdin with
shell-quoted paths. Never place tokens in command arguments or print raw config.

Before staging, record privately:

- `current`/`previous` links and hashes of the binary and actual `/proc/PID/exe`;
- runtime configuration, service arguments, launchers and supervisor hashes;
- agent grants, channel enablement, saved deployment policy and TOOLS.md;
- ingress/confinement artifacts and the separate phone sleep controller's stable
  configuration/launcher identity; read its phase and defer an active transition;
- configured entities, routine definitions and durable state that must survive.

Routine configuration may contain credentials. Keep resolved backups protected
on the phone, or in process memory for the narrow operation; the Mac's saved
configuration must retain its credential references. Do not overwrite it from a
resolved runtime document. Do not snapshot volatile telemetry as an equality gate.

## Verification build isolation

If another task may write the same Cargo target directory, or the provenance of
an unexpected test artifact is uncertain, choose a fresh verification target
beneath this task's ignored deployment workspace. Reuse it within this verification
run for the required host tests and Clippy:

```sh
CARGO_TARGET_DIR="$deployment_workspace/cargo-verify" cargo test --locked
CARGO_TARGET_DIR="$deployment_workspace/cargo-verify" cargo clippy --locked --all-targets -- -D warnings
```

Set `deployment_workspace` to this task's existing private workspace first.
Keep these environment overrides scoped to the commands, and use a different
directory for another task or candidate. Preserve the source fingerprint across
checks; if source changes during verification, reconcile and check the intended
candidate again. This host-verification directory is separate from the configured
phone-native release cache.

Isolation can require recompiling dependencies and storing another artifact set.
Use the normal cache when there is no conflicting writer and provenance is clear.
Do not clean a shared target, kill another task's build, or discard its edits to
repair a failure. An unchanged candidate can be checked in an isolated directory
to distinguish shared-output interference from a reproducible defect; a failing
isolated run remains a real verification failure that must be resolved.

## Stage without changing the active service

Create a fresh immutable binary release directory and a separate staging config
directory. Preserve Android ownership, owner-only permissions and SELinux labels.
Copy supporting certificates/keys within protected phone storage. Apply only the
authorized config delta to the staged document; preserve API tokens, identity
pins, automation ownership, exclusions, channel grants and unrelated settings.
Do not install test endpoint/tunnel overrides as production configuration.

Require these gates before cutover:

1. Frozen source and built binary hashes match the private receipt.
2. The staged binary's `--config STAGED_CONFIG config-check` reports
   `valid:true` and `device_io:false`.
3. Required configuration remains bounded and protected. A changed routine never
   silently expands into all discovered devices.
4. Live links/configuration still match the preflight snapshot. A concurrent
   change is a reconciliation problem, not permission to overwrite it.
5. The existing native negative probe passes when confinement is involved.
   Modified sandbox code requires the repository's native build/probe checks;
   never restore permissive grants as a fallback.

## Activate and verify

Save the exact rollback binary/link and protected pre-change configuration and
instruction files. Stop the affected confined agent, then the daemon supervisor
and owner using the maintained identity-checking stop helpers. Wait for both old
processes so their exit traps cannot remove new PID files. Preserve SSH and
unrelated services. Recheck the live snapshot before replacing anything.

Install an authorized config delta atomically. Change `previous` and `current`
using newly created, correctly owned/labeled symlinks. For symlink-to-directory
replacement on this Android target, use the package's GNU `mv -fT` as the owner;
Android Toybox `mv -fT` did not handle that operation reliably in the observed run.
Do not delete the active link before staging its replacement.

If routine policy changed, regenerate TOOLS.md from `lockdown.instructions` using
the actual saved tool/channel grants. Preserve config.toml, encrypted provider
credentials and channel flags. Restarting the confined agent remounts that policy;
do not modify its native guard or widen grants just to expose an existing tool.

Start the daemon, then verify ping, tool discovery, expected entity identities and
the hash of its running executable. Use only whitelisted non-controlling calls:

- `routine_list`, `entity_list` and `routine_plan` for the configured household
  composites and TV/PC primitives whose previews perform no device I/O;
- `group_list` and `group_plan` for explicit light-group membership and absolute
  power previews without device I/O;
- service health and the existing confinement negative probe.

### Agent endpoint verification

When an agent endpoint is configured, verify it before declaring deployment
success. Resolve its actual address, token and approved tool scope from the
installed private configuration and saved deployment policy. Authenticate directly
to that endpoint's `/mcp` route using the agent's scoped token. Keep credentials
in memory and pass secret headers on stdin, never in arguments, files or logs.
Do not substitute the unrestricted bridge or dashboard credentials.

Require both checks:

1. `tools/list` returns a successful MCP result. Compare tool names with the
   approved scope and configured capabilities: intended tools must be present,
   and no tools outside that scope may be advertised. Check the full configured
   scope, since discovery or dispatch can reject a list that config-check accepts.
2. Through the same authenticated endpoint, call the applicable whitelisted
   previews for the changed behavior. For light groups, use `group_plan` for both
   absolute power values; for shutdown changes, use the affected `routine_plan`.
   Require successful MCP results, the intended explicit members/steps and
   `live_state_checked:false`. HTTP success alone is insufficient: reject JSON-RPC
   errors and MCP `isError` results as well.

Use only tools granted by the approved policy and known to perform no device I/O.
If no applicable preview is granted, record that verification gap without widening
grants or sending a control. A failed or incomplete endpoint gate prevents a
deployment-success claim; use the existing rollback boundaries for recovery.
Record endpoint discovery and preview outcomes in the ignored private receipt.
These checks do not invoke the model, send messages or prove natural-language
understanding or physical device behavior.

Do not substitute `routine_run` for a preview. Meaco preset previews can read live
state and are not a no-device-I/O substitute. Preserve the existing routines'
default/optional selections; new routine plans must match their explicit private
definitions. A newly configured routine should have no attempt state if it has
never run. Preserve pre-existing attempt files rather than demanding they vanish.

Restart the confined agent and require health plus its normal no-capability,
seccomp/guard confinement. Compare protected hashes and grants outside the approved
delta. Verify the phone sleep controller and ingress guard remain in their
intended states; do not re-enable a deliberately disabled legacy watchdog.
Save the verified receipt and retained rollback location privately.

## Failure and rollback

Before activation, a failed gate leaves the active deployment untouched. After
activation, stop and inspect which changes were actually applied. A failed
service/config cutover can restore the known previous binary/link and only the
configuration/instruction files this cutover changed, provided their current
values still match this operation's candidate. If another writer changed them,
stop for reconciliation rather than overwriting that writer's work.

Use the same atomic link operation and maintained service helpers for recovery,
then verify the old executable hash, config validity and service health. Never
restore an entire old state directory: that could rewind deduplication, replay
guards, accepted shutdown evidence or other durable state. Keep staged artifacts
and receipts for diagnosis. No rollback sends device commands, retries a household
routine, reboots the phone, or replays a test message.
