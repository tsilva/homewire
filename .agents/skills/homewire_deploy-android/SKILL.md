---
name: homewire_deploy-android
description: Build, deploy, verify or roll back the Homewire Android daemon through managed SSH, with frozen source, versioned binaries, preserved state and plan-only verification. Use for the phone daemon; TCL companion APKs use homewire_build-release.
---

# Homewire Android daemon deployment

Use the selected Homewire checkout, its existing private deployment bindings and
FleetMan-managed SSH transport. Read the repository's `AGENTS.md` and
`docs/android.md`; use [the deployment procedure](references/deployment.md) for
remote staging, activation and rollback. This skill does not deploy the TCL APK
or replace the separate Android offline-sleep controller.

## Choose the authorized mode

- Creating or updating this skill does not authorize a build or deployment.
- A verification request performs reads only. If the running binary already
  matches the requested source, verify it and record that fact without a restart.
- A build request creates an artifact. A deploy request authorizes normal staging,
  service cutover and health checks. Prepare a reversible candidate before cutover;
  do not add a redundant approval step for an already authorized deployment.
- Verify with service health, discovery and explicitly non-controlling plans.
  Never run household routines, power devices, suspend the phone, send test
  messages or enable channels merely to validate a deployment. Such tests require
  their own authorization; preserve any current instruction deferring them.
- Commit/push only when requested or required by applicable repository guidance.
  Follow `$private-skills_push` and the repository's privacy checks for an authorized push.

## Prepare and freeze

Keep credentials, inventory, target paths and deployment receipts in the owning
project's ignored private directory. Resolve access profiles using project
instructions. Use the configured SSH client alias and check its existing master
once. Follow FleetMan's recovery policy rather than starting another master,
exporting a key, changing host pins or enabling phone ADB.

Inspect existing maintained or private operator helpers before rewriting them.
Do not execute a dated helper without checking its bindings, config delta,
source fingerprint and verification calls. Preserve unrelated local edits.

Finish intended Rust changes, then run the repository checks: formatting, locked
tests, Clippy and applicable Android helper/shell checks. When concurrent work may
write the same Cargo target directory, use a fresh per-task verification target
for tests and Clippy; see [verification build isolation](references/deployment.md#verification-build-isolation).
This uses extra storage and compilation time, but separates the artifacts being
verified. Preserve other builds and investigate failures rather than assuming
every shared-target failure is an artifact problem.

Freeze the exact working source, including uncommitted files, into a fresh private
directory:

Give each frozen source generation its own fresh `CARGO_TARGET_DIR`, even for
sequential builds. Frozen archives normalize file mtimes; reusing a prior Cargo
target can report success while retaining a binary from older source bytes.
Record the target directory with the source and binary hashes. A new source
fingerprint requires a new build target before that candidate can be trusted.

The output must not exist; its parent must already exist.

```sh
python3 /Users/tsilva/repos/tsilva/homewire/.agents/skills/homewire_deploy-android/scripts/source_snapshot.py \
  freeze --repo /path/to/homewire --output /private/fresh-deployment/source
```

The helper archives `src/`, `Cargo.toml` and `Cargo.lock` and records their canonical
content hash, per-file hashes and Git provenance. It rejects symlinked inputs and
source changes during capture. Additional build inputs, if the project introduces
them, require updating the snapshot contract before claiming exact provenance.

Build those archived bytes with the repository's configured Android toolchain.
For a native phone build, reuse verified vendored dependencies and the existing
Cargo target cache, with `--offline --locked`; derive locations and toolchain flags
from current private bindings or a verified previous build receipt. Freeze once
after changes are ready, and keep the binary in its immutable build directory
before another shared-cache build can replace it. Record the actual toolchain,
target, source hash and binary SHA-256. Do not substitute `git archive HEAD` for
dirty working source.

Before claiming the candidate is current, verify the archive and source again:

```sh
python3 /Users/tsilva/repos/tsilva/homewire/.agents/skills/homewire_deploy-android/scripts/source_snapshot.py \
  verify --repo /path/to/homewire --snapshot /private/deployment/source
```

If concurrent source edits invalidate that fingerprint, stop the cutover and
reconcile the intended candidate. Do not overwrite another task's work or quietly
deploy a different snapshot.

## Verify and report

Follow the reference procedure's preservation checks and rollback boundaries.
Require a matching hash from the actual running executable, healthy services,
unchanged grants/channels and configuration outside the authorized delta, and
the requested plans with `live_state_checked:false`. A successful build or a
responsive SSH socket alone does not establish deployment success.
When an agent endpoint is configured, require authenticated tool discovery and
applicable no-device-I/O previews through that actual endpoint as described in
[agent endpoint verification](references/deployment.md#agent-endpoint-verification).
Daemon/bridge checks and agent health alone do not satisfy this gate.

For an already deployed dirty build that matches a newly published commit's Rust
source, record the verified commit separately; retain the original build's dirty
flag and provenance. A commit label is not a substitute for a content comparison.

Report build/deployment/verification status, private receipt location, source and
binary identity, retained rollback version, and whether any routine or message
test ran. Do not claim natural-language understanding or physical device behavior
from plan checks. Surface a failed gate without credentials or household values.
