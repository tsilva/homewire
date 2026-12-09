---
name: homewire_qualify-battery-guard
description: Qualify Homewire's rooted Android battery guard with preserved fault evidence, supervised charging, charger reconnects and reboot recovery. Use for charging-cutoff verification; it does not establish physical battery safety or authorize device actions by itself.
---

# Qualify the Android battery guard

Use the owning checkout's [Android battery guide](../../../docs/android.md#battery-guard),
maintained `scripts/android/battery_guard.py`, and this skill's
[read-only evidence helper](scripts/qualify.py). Keep target bindings and results in
ignored, owner-only `.local/` storage. Read the caller's and Homewire's instructions;
Homewire owns the implementation even when another host repository routes the task.

## Scope and test conditions

Loading or creating this skill authorizes no phone action. Distinguish inspection,
charging trials, lockout reset, reconnects, reboot and deployment. Carry forward
existing user authorization instead of asking for the same approval again. A
reboot request authorizes one reboot; do not retry an uncertain request blindly.
A qualification request does not authorize a software update or outbound message.

Use the existing managed SSH alias from a protected battery profile. Check its
master once per remote run and follow the owner's FleetMan recovery instructions;
never create another master, change host pins, enable ADB or export private keys.
The helper refuses fresh SSH authentication. It does not recover connections.

For electrical tests, establish that the user can supervise physically and that
there are no newly reported signs of swelling, lifting, leakage, unusual smell or
excessive heat. Reuse an applicable recent confirmation. Stop on such signs rather
than conducting a charging experiment. Define a bounded test window, test charger,
required charging path and conservative temperature/voltage limits before starting.
Keep OEM protections and the installed charge policy active. Do not increase a
threshold, force an auxiliary charging path on or stress the phone to accelerate
battery discharge merely to finish a test.

The fixed guard currently resumes at or below 50% and inhibits at 70%. Verify the
installed source/configuration and qualified sensor polarity before relying on
these values. A vendor fast-charge request cap is distinct from measured battery
current; a primary charger can draw more battery current than that cap's value.
Do not infer physical isolation or battery health from a software readback.

## Preserve before changing state

The helper only reads the phone. `capture` records bounded hashes of fault archives,
approved alert files, active release and boot wrapper; it also retains the current
fault-file bytes as base64 inside a protected local snapshot. It does not export
bot credentials. Existing archive hashes are fingerprints, not independent backups
of all archive contents. Preserve any necessary off-phone originals separately.

From the Homewire root, select protected profile and evidence paths. Use a fresh
output directory for every invocation; its existing parent must be owner-only.
Set `BATTERY_QUALIFIER` to this skill's `scripts/qualify.py`, `BATTERY_PROFILE` to
the selected existing profile, and `BATTERY_EVIDENCE` to a private run directory.

```sh
python3 "$BATTERY_QUALIFIER" --profile "$BATTERY_PROFILE" \
  --output "$BATTERY_EVIDENCE/before" capture
```

A capture can inspect a currently faulted guard. Preservation verification is not
a health verdict. Keep active configuration, recipient bindings, exact approved
alert texts, delivery timestamps, original fault records and ownership markers.
Never decode snapshot payloads into chat or commit operational evidence.

If a charging trial requires resetting a reviewed lockout and the user's request
authorizes that step, first stop the verified supervisor with the maintained
`Phone.stop()` implementation. Copy each affected regular fault file to a fresh
root-only phone archive under the guard's `trials/` directory, retain its exact bytes
off-phone, and verify both hashes before removing an active marker or snapshot.
Record which reviewed state was reset and why. Preserve `held`, unrelated external
holds and kernel-vote ownership. Restart the installed boot wrapper so cached fault
state is reset as well. Never remove a real fault just to silence alerts or force
a pass. A new fault must receive a fresh active snapshot while earlier records
remain intact. If that preparation fails, keep restrictions asserted and stop.

## Observe the requested behavior

Choose `BATTERY_MAX_TEMP_C` and `BATTERY_MAX_VOLTAGE_V` from the reviewed hardware
and test plan. The helper rejects limits weaker than the current guard policy;
those policy limits are not certified hardware safety limits. `--primary-only`
requires a qualified inhibit-only auxiliary gate and fails if that path enables.
Use it when qualifying a conservative cap intended to exclude parallel charging.

For an already settled hold or a supervised reconnect:

```sh
python3 "$BATTERY_QUALIFIER" --profile "$BATTERY_PROFILE" \
  --output "$BATTERY_EVIDENCE/reconnect-1" observe --mode held --usb 1 \
  --seconds 120 --wait-seconds 1200 --primary-only \
  --max-temp-c "$BATTERY_MAX_TEMP_C" --max-voltage-v "$BATTERY_MAX_VOLTAGE_V"
```

Start observation before asking the user to connect, so the transition is sampled.
Ask one clear physical action at a time; leave enough time unplugged between
connections for negotiation to reset. `--usb 0` observes an unplugged interval.
The `held` mode requires at least 90 seconds, three distinct guard readings, correct
cutoff readbacks, no measured charging and a non-rising settled charge counter.
Repeat only the bounded number of cycles chosen for the request.

For an authorized charging trial through the automatic ceiling:

```sh
python3 "$BATTERY_QUALIFIER" --profile "$BATTERY_PROFILE" \
  --output "$BATTERY_EVIDENCE/charging-cycle" observe --mode ceiling --usb 1 \
  --max-seconds 10800 --primary-only \
  --max-temp-c "$BATTERY_MAX_TEMP_C" --max-voltage-v "$BATTERY_MAX_VOLTAGE_V"
```

The ceiling mode requires measured charging before the automatic 70% hold, followed
by 90 seconds of settled cutoff checks and fresh native readings. It permits a
normal charge-gauge drop below 70% after the cutoff, provided the hold persists.
It does not clear lockouts, enable charging or alter the 50% restart threshold.
A temperature pause or operator hold alone cannot count as the percentage cutoff.

Use short tool waits and report meaningful phase changes. The helper saves raw
measurements and a local result, never phone state. On an electrical fault, invalid
telemetry or stale worker, it exits with `attention` and asks for disconnection.
Immediately tell the supervising user to unplug. Use already-authorized protective
inhibition through the maintained guard when reachable; verify every configured
gate and independent measurements. Do not claim that an exception handler or a
fallback command's exit code proves the charger stopped. Preserve new evidence.

A healthy wait that expires before a requested plug/unplug action returns
`awaiting_operator`, not a hardware fault. Leave the question pending and resume
with a fresh output when the action occurs. The helper neither fabricates a
control/critical latch nor sends an alert. If supervision ends, end the electrical
test safely. Any necessary temporary operator hold needs clear ownership and a
separate reason record. Preserve that record and release only the exact reviewed
test-owned hold, never a foreign hold or genuine fault marker.

## Reboot recovery

For the first reboot test, confirm unplugged status through telemetry and the
user's physical action. Capture the boot identity and preservation baseline.
Issue one normal Android reboot using the existing root/SSH workflow. Expect SSH
to drop; let FleetMan apply its configured backoff. If signing/host-key recovery
pauses, follow the owner policy. Do not launch a competing SSH master or resend the
reboot. Ask for the normal first unlock when needed; never collect the PIN or
change lock-screen protection.

Require a changed boot identity, completed startup, fresh guard process with the
expected binary, automatically restored cap, verified cutoffs and a stable
unplugged observation. Then reconnect under supervision. An unplugged reboot does
not qualify the interval before the guard starts with power connected. A request
to test that interval needs a separate bounded plan; do not silently extend scope
or claim software protection during a phase where it is not running.

```sh
python3 "$BATTERY_QUALIFIER" --profile "$BATTERY_PROFILE" \
  --output "$BATTERY_EVIDENCE/after-reboot" verify \
  --snapshot "$BATTERY_EVIDENCE/before/snapshot.json" --expect-new-boot
```

If reviewed active fault files were intentionally archived before a trial, supply
`--relocations` with an owner-only JSON object mapping each original path to its
verified phone archive path. Only known active fault files can be relocated, the
basename must remain identical, and archived bytes must retain the original hash.
The helper never moves or removes anything. For example, the source-defined
`/data/adb/homewire-battery/latched` can map to
`/data/adb/homewire-battery/trials/reviewed-operator-run/latched`. Omit this option
when active fault paths were not deliberately reset. A new active fault is reported
separately; the old fault's archived bytes must still verify.

After all phases, verify preservation again without `--expect-new-boot` if no
additional reboot was requested. Added records are reported; changed or missing
baseline files, including relocated archive bytes, fail verification. Review new records explicitly. Marker/text hashes
prove alert configuration was preserved, not that a new Telegram message arrived.
Sending a test requires the user's current action authorization and the exact-draft
approval required by the caller; template approval alone does not request a send.

## Report and maintenance

Report passed, failed and unverified phases separately: charger/path, physical
connection state, cap, measured current/counter behavior, duration, cutoff percentage,
maximum temperature/voltage, reboot identity and preservation results. State whether
the guard will resume charging at 50% if left connected. Keep receipts private.
Separate software qualification from physical battery assessment and recommendations
about unattended use. More software tests cannot establish the cell's condition.

Validate changes offline; do not invoke this workflow on a phone merely to test
skill creation:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover \
  -s .agents/skills/homewire_qualify-battery-guard/tests -p 'test_*.py' -v
```
