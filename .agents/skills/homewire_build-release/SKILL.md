---
name: homewire_build-release
description: Build, sign, deploy and verify a new Homewire TCL Android TV companion version using its saved configuration and one-command release workflow. Use for TCL companion builds, updates, deployment verification or recovery; other Homewire binaries have separate deployment workflows.
---

# Homewire TCL companion release

Use Homewire's maintained launcher rather than recreating signing, installation,
SSH forwarding or acceptance checks. This skill creates local APK artifacts and
updates the configured TV; it does not publish GitHub Releases or deploy the phone daemon.

## Resolve the request

- A request to build **and deploy** authorizes the signed TV update and normal
  acceptance checks. Proceed without another installation confirmation.
- A build-only request, or a bare invocation without deployment intent, defaults
  to a signed `--build-only` run. Inspection requests remain read-only.
- Reboot verification is opt-in: append `--verify-reboot` only when the current
  request or a standing user instruction authorizes a TV reboot. A one-time
  approval for an earlier run is not a standing instruction. Do not change
  picture settings to test a release.
- Creating or editing this skill does not authorize running a release.

## Prepare

Locate the Homewire checkout from the current repository or use the existing
`/Users/tsilva/repos/tsilva/homewire` checkout. Verify its Git identity before use.
Read its `AGENTS.md`, `companion/tv/README.md`, and
[$private-skills_release-workflow](/Users/tsilva/.codex/skills/private-skills/private-skills_release-workflow/SKILL.md).
The companion README is authoritative for commands, prerequisites and artifact schemas.
Stay on the current branch and preserve local work. Dirty local builds are allowed
and recorded by the launcher; they are not publication certification.

Use the existing owner-only `.local/tv-release.json`, or the user's explicit
`--config` path. It holds toolchain locations, pairing references, artifact storage
and separate Infisical signing/runtime bindings. Use `release.example.json` only
for initial setup; never overwrite working bindings, re-pair, replace signing
keys or weaken a certificate pin to make an update work. Keep actual device
inventory and release evidence in ignored `.local/` files.

The launcher owns required checks and native scoped credential injection. Do not
wrap it in a root-folder injection or run its gates a second time unnecessarily.
Its optional `ssh_alias` routing reuses a managed SSH master. If that master is
unavailable, follow the repository's FleetMan recovery guidance; do not create a
replacement master or enable ADB on the phone.

## Standby and ADB readiness

For standby access, follow Homewire's `docs/devices.md#tcl-power-and-network-standby`.
On firmware offering **Settings > System > Power and energy > Standby mode**,
**Network standby** is the prerequisite for reliable standby access; **Doze** permits
only intermittent background maintenance. An older saved network-standby flag does not prove the
current menu selection. Confirm the active mode or fresh behavior when diagnosing
an outage. Preserve microphone privacy and the separate Screenless/Assistant
preference; network standby does not require microphone access. Explain its standby
energy tradeoff when a setting change is needed, and respect the user's authorized
repair scope or standing preference. A release request alone does not authorize
changing that energy/privacy preference.

When the live version query fails, diagnose before repeatedly invoking it:

- Check the managed SSH master, then the configured TV's ADB and HTTPS endpoints
  through that same route. If both TV services disappear while SSH remains healthy,
  check TV power/standby state before changing the phone's battery or network policy.
  Relevant saved validation and concurrent Homewire standby tests can explain a
  temporary loss of access. Keep diagnostics bounded and household details private.
- `adb connect` can exit zero while its reply says connection failed. Require a
  fresh `get-state` result of `device`; an accepted local TCP socket or a zero exit
  code does not establish a usable authenticated TV transport.
- The version helper and release launcher share `release.connect_adb`. Its current
  TCP policy allows at most three attempts within 35 seconds, recreating only the
  selected offline serial. Use that implementation; do not add outer retry loops,
  restart the shared ADB server, replace the SSH master, or retry authorization
  failures. Follow the maintained launcher if its limits change.
- If the TV is fully unreachable, use an already authorized, verified wake path.
  If that is unavailable, request a single physical-remote wake so settings can be
  inspected. Do not bypass pairing, certificate pins or power guards, or repeatedly
  send a power toggle. Sleeping, rebooting or cycling the outlet for a test requires
  authorization covering that action.

These retries apply only to connection setup before installation. A failed or
uncertain install/control is never automatically replayed. If the TV is already
asleep, successful ADB and pinned HTTPS reads provide useful standby evidence
without waking it; deliberately putting it to sleep is a separate control. A
successful boot or foreground status read alone does not prove standby access.

## Choose a version and run

Use the user's version when supplied, checking that it is unused and newer than
the installed code. Otherwise select the next unused patch version with:

```sh
python3 /Users/tsilva/repos/tsilva/homewire/.agents/skills/homewire_build-release/scripts/next_version.py --repo /path/to/homewire
```

The helper reads the live installed package version and reserved local artifact
names; it performs no installation, reboot, app launch or picture control. For a
build-only request, add `--build-only` to select using local records and the base
manifest without contacting the TV. Pass the same `--config` path to the helper
and launcher when using a non-default configuration. Live version-query failure
is a blocker for deployment version selection, not permission to guess.

Run the requested mode from the selected repository:

```sh
python3 companion/tv/release.py --version VERSION
python3 companion/tv/release.py --version VERSION --build-only
```

For an explicitly requested deployment of an existing built candidate, use
`--deploy-existing ARTIFACT_DIRECTORY`. For requested recovery, use
`--version HIGHER_NEW_VERSION --rollback SAVED_RELEASE_DIRECTORY`.
An earlier source version is rebuilt with a higher code; do not use APK downgrades,
uninstall, or clear data. Do not choose another version to bypass a failed gate.

The launcher runs Rust checks, Android deployment tests, companion tests and
shellcheck; freezes source; signs with the persistent identity; archives hashes;
backs up the installed APK; installs once; and verifies version, signer, pairing
pin, authenticated status and missing/incorrect-token rejection.

## Verify and report

Use the printed artifact directory; its configured root may differ from the
README's default. Check `receipt.json`, the signed APK/source archive hashes, and
`installation.json`. A signed build has `phase: "built"`; successful deployment
requires `phase: "verified"` plus installed-version/hash, pairing and HTTPS checks.
When reboot verification was requested, require `reboot_verified: true`; a changed
boot identity and automatic API return must be proven without opening the activity.

Stop at failures and retain artifacts. A failure in connection setup before the
installer starts can leave the candidate `built`; after restoring access, a
manual `--deploy-existing` is permitted. An uncertain install/control result must
not be replayed. Report the exact safe failed gate without provider output or
credentials; an Infisical authentication failure requires renewed user login.

Report the version, build/deployment outcome, artifact/receipt paths and whether
reboot verification ran. Building/deploying does not itself authorize Git pushes,
GitHub releases, messages or public deployment logs. Use `$private-skills_push` only when a push
is authorized, and apply the shared release workflow for any requested publication.
