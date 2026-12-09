//! Outlet-first startup; signed shutdown followed by corroborated standby cutoff.
use crate::{
    Result,
    config::{self, Source, save_private},
    device::{Devices, Family},
    entity::Device,
    error,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const SHUTDOWN_RESUME_SECONDS: i64 = 600;
const EXPIRED_STARTUP_BACKUP: &str = "computer-routine.state.last-expired-startup.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    plug: String,
    startup_seconds: u64,
    ready_seconds: u64,
    shutdown_policy: String,
    #[serde(default)]
    shutdown_verification: Option<Verification>,
    #[serde(default)]
    shared_outlet_verification: Option<Reachability>,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Reachability {
    stable_seconds: u64,
    timeout_seconds: u64,
    poll_seconds: u64,
}
impl Reachability {
    fn validate(self) -> Result<()> {
        if !(10..=60).contains(&self.stable_seconds)
            || !(30..=300).contains(&self.timeout_seconds)
            || self.timeout_seconds < self.stable_seconds + 20
            || !(1..=5).contains(&self.poll_seconds)
        {
            return Err(error(
                "Shutdown verification requires stable 10–60 seconds, timeout 30–300 seconds at least 20 seconds longer, and polling 1–5 seconds",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Copy)]
enum Cutoff {
    Metered(Verification),
    Shared(Reachability),
}
impl Cutoff {
    fn metered(self) -> bool {
        matches!(self, Self::Metered(_))
    }
    fn timing(self) -> Reachability {
        match self {
            Self::Metered(v) => Reachability {
                stable_seconds: v.stable_seconds,
                timeout_seconds: v.timeout_seconds,
                poll_seconds: v.poll_seconds,
            },
            Self::Shared(v) => v,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Verification {
    standby_power_w: f64,
    stable_seconds: u64,
    timeout_seconds: u64,
    poll_seconds: u64,
}
impl Verification {
    fn validate(self) -> Result<()> {
        if !self.standby_power_w.is_finite()
            || !(0.05..=5.0).contains(&self.standby_power_w)
            || !(10..=60).contains(&self.stable_seconds)
            || !(30..=300).contains(&self.timeout_seconds)
            || self.timeout_seconds < self.stable_seconds + 20
            || !(1..=5).contains(&self.poll_seconds)
        {
            return Err(error(
                "Standby cutoff requires a calibrated 0.05–5 W threshold, stable 10–60 seconds, timeout 30–300 seconds at least 20 seconds longer, and polling 1–5 seconds",
            ));
        }
        Ok(())
    }
}
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    attempt: Option<i64>,
    #[serde(default)]
    shutdown_accepted: Option<i64>,
    #[serde(default)]
    shutdown_identity: Option<String>,
}

impl Memory {
    fn check_expired_acceptance(&self, now: i64) -> Result<()> {
        let accepted = self
            .shutdown_accepted
            .ok_or_else(|| error("No saved computer shutdown acceptance to acknowledge"))?;
        if !self
            .attempt
            .is_some_and(|attempt| (1..=accepted).contains(&attempt))
            || !self.shutdown_identity.as_deref().is_some_and(is_sha256)
        {
            return Err(error(
                "Computer shutdown acceptance has an invalid attempt or identity",
            ));
        }
        if now < accepted.saturating_add(SHUTDOWN_RESUME_SECONDS) {
            return Err(error(
                "Only an expired computer shutdown acceptance can be acknowledged",
            ));
        }
        Ok(())
    }

    fn prepare_run(
        &mut self,
        path: &Path,
        control: &mut impl Control,
        power: bool,
        metered_shutdown: bool,
        identity: &str,
        now: i64,
    ) -> Result<bool> {
        if self.shutdown_accepted.is_some() && self.shutdown_identity.as_deref() != Some(identity) {
            return Err(error(
                "Saved shutdown acceptance belongs to different equipment or credentials; cutoff aborted",
            ));
        }
        if !power
            && metered_shutdown
            && self.shutdown_accepted.is_some_and(|accepted| {
                now >= accepted && now < accepted.saturating_add(SHUTDOWN_RESUME_SECONDS)
            })
        {
            return Ok(true);
        }
        if self
            .attempt
            .is_some_and(|last| now < last.saturating_add(180))
        {
            return Err(error(
                "Recent computer workflow attempt; replay blocked for 180 seconds, including after restart",
            ));
        }
        if self.shutdown_accepted.is_some() {
            if !power
                || self.check_expired_acceptance(now).is_err()
                || (control.outlet(false)?.power && !control.running())
            {
                return Err(error(
                    "Previous shutdown/cutoff outcome is unresolved. An operator can acknowledge \
                     an expired acceptance locally after inspecting the computer and outlet.",
                ));
            }
            // Preserve the latest expired acceptance before replacing it with a
            // durable startup attempt. Never use expired evidence for cutoff.
            save_private(&path.with_file_name(EXPIRED_STARTUP_BACKUP), self)?;
        }
        let next = Self {
            attempt: Some(now),
            ..Self::default()
        };
        save_private(path, &next)?;
        *self = next;
        Ok(false)
    }
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_private_journal(path: &Path) -> Result<Vec<u8>> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(error(
            "Expected a private regular computer shutdown journal",
        ));
    }
    config::private_permissions(path)?;
    Ok(config::read_bounded(path, "Computer shutdown journal")?)
}

/// Acknowledge one operator-reviewed acceptance without opening any devices.
pub fn acknowledge_expired_shutdown(journal: &Path, expected_sha256: &str) -> Result<()> {
    let journal = std::path::absolute(journal)?;
    if journal.file_name().and_then(|name| name.to_str()) != Some("computer-routine.state.json") {
        return Err(error("Expected the computer-routine.state.json path"));
    }
    if !is_sha256(expected_sha256) {
        return Err(error(
            "Expected the SHA-256 of the reviewed shutdown journal",
        ));
    }
    let _lock = config::lock_configuration(&journal.with_file_name("computer-routine.json"))?;
    let original = read_private_journal(&journal)?;
    if !format!("{:x}", Sha256::digest(&original)).eq_ignore_ascii_case(expected_sha256) {
        return Err(error(
            "Computer shutdown journal differs from the reviewed record",
        ));
    }
    let mut memory: Memory = serde_json::from_slice(&original)
        .map_err(|_| error("Invalid saved computer shutdown journal"))?;
    memory.check_expired_acceptance(chrono::Utc::now().timestamp())?;

    let backup = journal.with_file_name("computer-routine.state.before-ack.json");
    // Publish the original inode without replacing an earlier backup. The active
    // journal is replaced atomically, so an interrupted write can reuse this backup.
    match fs::hard_link(&journal, &backup) {
        Ok(()) => (),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            if read_private_journal(&backup)? != original {
                return Err(error(
                    "Computer shutdown backup belongs to a different record",
                ));
            }
        }
        Err(e) => return Err(e.into()),
    }
    File::open(&backup)?.sync_all()?;
    File::open(
        journal
            .parent()
            .ok_or_else(|| error("Missing journal directory"))?,
    )?
    .sync_all()?;

    memory.shutdown_accepted = None;
    memory.shutdown_identity = None;
    save_private(&journal, &memory).map_err(|_| {
        error(
            "Computer shutdown acknowledgement could not be durably saved. \
             The original is in the backup. Inspect the active journal before retrying.",
        )
    })
}

pub struct Manager {
    settings: Settings,
    memory: Memory,
    path: PathBuf,
    _lock: crate::config::FileLock,
}
impl Manager {
    pub(crate) fn open(source: &Source<'_>) -> Result<Self> {
        let settings: Settings = source.decode()?;
        if !crate::config::valid_unique_labels(std::iter::once(settings.plug.as_str()), 32, b"_-")
            || !(1..=60).contains(&settings.startup_seconds)
            || !(1..=120).contains(&settings.ready_seconds)
        {
            return Err(error(
                "Computer requires a named outlet and bounded startup/readiness times",
            ));
        }
        match (
            settings.shutdown_policy.as_str(),
            settings.shutdown_verification,
            settings.shared_outlet_verification,
        ) {
            ("leave_on", None, None) => (),
            ("metered_standby", Some(verification), None) => verification.validate()?,
            ("shared_outlet", None, Some(verification)) => verification.validate()?,
            _ => {
                return Err(error(
                    "Use leave_on without verification, metered_standby with shutdown_verification, or shared_outlet with shared_outlet_verification",
                ));
            }
        }
        let lock = config::lock_configuration(source.path())?;
        let path = source.path().with_extension("state.json");
        let memory = if path.exists() {
            Source::file(&path).decode()?
        } else {
            Memory::default()
        };
        Ok(Self {
            settings,
            memory,
            path,
            _lock: lock,
        })
    }
    fn verification(&self) -> Option<Cutoff> {
        self.settings
            .shutdown_verification
            .map(Cutoff::Metered)
            .or_else(|| self.settings.shared_outlet_verification.map(Cutoff::Shared))
    }
    pub(crate) fn owns_power(&self, devices: &Devices, device: Device) -> bool {
        device.family == Family::Computer
            || device.family == Family::Plugs
                && devices
                    .plugs_ref()
                    .and_then(|p| p.config.plugs.get(device.index))
                    .is_some_and(|p| p.name == self.settings.plug)
    }
    pub(crate) fn owns_command(&self, name: &str, args: &Value) -> bool {
        name == "plug_apply" && args["plug"].as_str() == Some(&self.settings.plug)
    }
    pub(crate) fn validate(&self, devices: &Devices) -> Result<()> {
        let outlet = devices
            .plugs_ref()
            .and_then(|p| p.config.plugs.iter().find(|p| p.name == self.settings.plug))
            .ok_or_else(|| error("Computer routine requires its configured outlet"))?;
        if devices.computer.is_none() {
            return Err(error("Computer routine requires a computer"));
        }
        if self.settings.shutdown_verification.is_some() && outlet.model != crate::plug::Model::P110
        {
            return Err(error("Metered standby cutoff requires a P110 outlet"));
        }
        if let Some(tv) = &devices.tv {
            let p = devices.plugs_ref().ok_or_else(|| error("Missing plugs"))?;
            for (index, plug) in p.config.plugs.iter().enumerate() {
                if plug.name == self.settings.plug
                    && tv.owns_power(Device {
                        family: Family::Plugs,
                        index,
                    })
                {
                    return Err(error("Computer and TV cannot own the same outlet"));
                }
            }
        }
        Ok(())
    }
    pub fn preview(&self, power: bool) -> Value {
        if power {
            json!({"steps":["read_outlet","turn_outlet_on_if_needed","wait_for_standby_power","send_wake_once_if_unreachable","wait_for_authenticated_running_service"],"startup_seconds":self.settings.startup_seconds,"ready_seconds":self.settings.ready_seconds})
        } else if let Some(verification) = self.settings.shutdown_verification {
            json!({"steps":["persist_attempt","read_outlet","wake_once_if_service_unreachable","wait_for_authenticated_running_service","verify_running_consumption","send_authenticated_shutdown_once","persist_acceptance","wait_for_unreachable_service_and_sustained_standby_consumption","persist_cutoff_attempt","turn_outlet_off_and_verify"],"shutdown_policy":"metered_standby","shutdown_verification":verification,"outlet_cutoff_enabled":true,"evidence":"accepted_shutdown_plus_unreachable_service_plus_calibrated_standby","physical_off_verified":false,"resume":"Only verification may resume after persisted acceptance, within 10 minutes; wake and shutdown are never resent"})
        } else if let Some(verification) = self.settings.shared_outlet_verification {
            json!({"steps":["persist_attempt","read_outlet","wake_once_if_service_unreachable","wait_for_authenticated_running_service","send_authenticated_shutdown_once","persist_acceptance","wait_for_sustained_unreachable_service","persist_cutoff_attempt","turn_shared_outlet_off_and_verify"],"shutdown_policy":"shared_outlet","shared_outlet_verification":verification,"outlet_cutoff_enabled":true,"evidence":"accepted_shutdown_plus_sustained_unreachable_service","shared_loads_will_lose_power":true,"physical_off_verified":false,"resume":"Only verification may resume after persisted acceptance, within 10 minutes; wake and shutdown are never resent"})
        } else {
            json!({"steps":["read_outlet","send_authenticated_shutdown_once"],"shutdown_policy":"leave_on","outlet_cutoff_enabled":false,"physical_off_verified":false,"reason":"Shutdown completion evidence is not configured"})
        }
    }
    pub(crate) fn run(&mut self, devices: &mut Devices, power: bool) -> Result<Value> {
        self.validate(devices)?;
        self.run_with(
            devices.plugs_ref().ok_or_else(|| error("Missing plugs"))?,
            devices
                .computer
                .as_ref()
                .ok_or_else(|| error("Missing computer"))?,
            power,
        )
    }
    /// The containing routine validates ownership before borrowing independent lanes.
    pub(super) fn run_with(
        &mut self,
        plugs: &crate::plug::Manager,
        computer: &crate::computer::Manager,
        power: bool,
    ) -> Result<Value> {
        let identity = shutdown_identity(computer, plugs, &self.settings.plug)?;
        let mut control = Equipment {
            plugs,
            computer,
            plug: &self.settings.plug,
            started: Instant::now(),
        };
        let resume = self.memory.prepare_run(
            &self.path,
            &mut control,
            power,
            self.verification().is_some(),
            &identity,
            chrono::Utc::now().timestamp(),
        )?;
        control.started = Instant::now();
        let result = sequence(
            &mut control,
            power,
            self.settings.startup_seconds,
            self.settings.ready_seconds,
            self.verification(),
            resume,
            &mut |step| {
                let now = chrono::Utc::now().timestamp();
                match step {
                    Progress::Accepted => {
                        self.memory.shutdown_accepted = Some(now);
                        self.memory.shutdown_identity = Some(identity.clone());
                    }
                    Progress::Cutoff => {
                        if !self.memory.shutdown_accepted.is_some_and(|accepted| {
                            now >= accepted
                                && now < accepted.saturating_add(SHUTDOWN_RESUME_SECONDS)
                        }) {
                            return Err(error(
                                "Shutdown acceptance expired before cutoff; outlet left on",
                            ));
                        }
                        // Consume acceptance and refresh the durable attempt before
                        // any relay write, including a resumed verification.
                        self.memory.shutdown_accepted = None;
                        self.memory.shutdown_identity = None;
                        self.memory.attempt = Some(now);
                    }
                }
                save_private(&self.path, &self.memory)
            },
        )?;
        let done = Memory::default();
        save_private(&self.path, &done)?;
        self.memory = done;
        Ok(result)
    }
}
fn shutdown_identity(
    computer: &crate::computer::Manager,
    plugs: &crate::plug::Manager,
    plug: &str,
) -> Result<String> {
    let outlet = plugs
        .config
        .plugs
        .iter()
        .find(|p| p.name == plug)
        .ok_or_else(|| error("Missing outlet"))?;
    let mut hash = Sha256::new();
    hash.update(computer.shutdown_identity());
    hash.update(outlet.name.as_bytes());
    hash.update([0]);
    hash.update(outlet.device_id.as_bytes());
    hash.update(outlet.host.to_string());
    hash.update(outlet.port.to_be_bytes());
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
#[derive(Clone, Copy)]
struct Reading {
    power: bool,
    power_w: Option<f64>,
    auto_off_active: Option<bool>,
}
fn watts(reading: Reading) -> Result<f64> {
    safe_supply(reading)?;
    reading
        .power_w
        .filter(|w| w.is_finite() && *w >= 0.0)
        .ok_or_else(|| {
            error("Computer standby consumption is unavailable or invalid; outlet left on")
        })
}
fn safe_supply(reading: Reading) -> Result<()> {
    if !reading.power || reading.auto_off_active != Some(false) {
        return Err(error(
            "Computer outlet power/auto-off changed or is unknown; cutoff aborted",
        ));
    }
    Ok(())
}
trait Control {
    fn outlet(&mut self, metering: bool) -> Result<Reading>;
    fn set_outlet(&mut self, power: bool) -> Result<()>;
    fn running(&mut self) -> bool;
    fn unreachable(&mut self) -> Result<bool>;
    fn wake(&mut self) -> Result<()>;
    fn shutdown(&mut self) -> Result<()>;
    fn ready(&mut self, seconds: u64) -> Result<()>;
    fn wait(&mut self, seconds: u64);
    fn elapsed(&self) -> Duration;
}
struct Equipment<'a> {
    plugs: &'a crate::plug::Manager,
    computer: &'a crate::computer::Manager,
    plug: &'a str,
    started: Instant,
}
impl Control for Equipment<'_> {
    fn outlet(&mut self, metering: bool) -> Result<Reading> {
        let plugs = self.plugs;
        let status = if metering {
            plugs.status(self.plug)?
        } else {
            plugs.relay_status(self.plug)?
        };
        Ok(Reading {
            power: status.power,
            power_w: status.energy.and_then(|e| e.power_w),
            auto_off_active: status.auto_off_active,
        })
    }
    fn set_outlet(&mut self, power: bool) -> Result<()> {
        self.plugs.apply(self.plug, power)?;
        Ok(())
    }
    fn running(&mut self) -> bool {
        self.computer
            .status()
            .ok()
            .is_some_and(|v| v["state"] == "running")
    }
    fn unreachable(&mut self) -> Result<bool> {
        self.computer.unreachable()
    }
    fn wake(&mut self) -> Result<()> {
        self.computer.wake()?;
        Ok(())
    }
    fn shutdown(&mut self) -> Result<()> {
        self.computer.shutdown()?;
        Ok(())
    }
    fn ready(&mut self, seconds: u64) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(seconds);
        loop {
            if self.running() {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(error(
                    "Computer readiness unverified; outlet left on; do not automatically replay",
                ));
            }
            self.wait(1);
        }
    }
    fn wait(&mut self, seconds: u64) {
        std::thread::sleep(Duration::from_secs(seconds));
    }
    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}
fn verify_shutdown(control: &mut impl Control, policy: Cutoff) -> Result<Value> {
    let timing = policy.timing();
    let until = control.elapsed() + Duration::from_secs(timing.timeout_seconds);
    let mut stable_since = None;
    let mut samples = 0u32;
    let mut max_standby_w: f64 = 0.0;
    loop {
        let reading = control.outlet(policy.metered())?;
        safe_supply(reading)?;
        let power_w = if policy.metered() {
            Some(watts(reading)?)
        } else {
            None
        };
        let unreachable = control.unreachable()?;
        let now = control.elapsed();
        if now >= until {
            return Err(error(format!(
                "Computer shutdown verification timed out; outlet left on; last_power_w={power_w:?}; service_unreachable={unreachable}; inspect verification settings before resuming"
            )));
        }
        let standby = match policy {
            Cutoff::Metered(v) => power_w.is_some_and(|w| w <= v.standby_power_w),
            Cutoff::Shared(_) => true,
        };
        if unreachable && standby {
            let since = *stable_since.get_or_insert(now);
            samples = samples.saturating_add(1);
            if let Some(w) = power_w {
                max_standby_w = max_standby_w.max(w);
            }
            if samples >= 3
                && now.saturating_sub(since) >= Duration::from_secs(timing.stable_seconds)
            {
                return Ok(match policy {
                    Cutoff::Metered(_) => {
                        json!({"shutdown_verified":true,"verification_policy":"metered_standby","service_unreachable":true,"standby_power_w":power_w,"maximum_standby_power_w":max_standby_w,"stable_seconds":now.saturating_sub(since).as_secs(),"samples":samples,"physical_off_verified":false})
                    }
                    Cutoff::Shared(_) => {
                        json!({"shutdown_verified":true,"verification_policy":"shared_outlet","service_unreachable":true,"shared_loads_will_lose_power":true,"stable_seconds":now.saturating_sub(since).as_secs(),"samples":samples,"physical_off_verified":false})
                    }
                });
            }
        } else {
            stable_since = None;
            samples = 0;
            max_standby_w = 0.0;
        }
        control.wait(timing.poll_seconds);
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Progress {
    Accepted,
    Cutoff,
}
fn sequence(
    control: &mut impl Control,
    power: bool,
    startup: u64,
    ready: u64,
    verification: Option<Cutoff>,
    resume: bool,
    progress: &mut impl FnMut(Progress) -> Result<()>,
) -> Result<Value> {
    let outlet = control.outlet(!power && verification.is_some_and(Cutoff::metered))?;
    if power {
        if !outlet.power {
            control.set_outlet(true)?;
            control.wait(startup);
        }
        if !control.running() {
            control.wake()?;
            control.ready(ready)?;
        }
        Ok(json!({"completed":true,"power":true,"verified":true}))
    } else if !outlet.power {
        Ok(
            json!({"completed":true,"outlet_power":false,"physical_off_verified":false,"shutdown_requested":false}),
        )
    } else if let Some(policy) = verification {
        if !resume {
            // Sleep and soft-off draw can overlap. Never cut either from low
            // consumption alone: wake once, authenticate readiness, then request
            // an orderly shutdown with the same running/standby evidence gate.
            safe_supply(outlet)?;
            if policy.metered() {
                watts(outlet)?;
            }
            let baseline = if control.unreachable()? {
                control.wake()?;
                control.ready(ready)?;
                control.outlet(policy.metered())?
            } else {
                outlet
            };
            safe_supply(baseline)?;
            if let Cutoff::Metered(v) = policy
                && watts(baseline)? <= v.standby_power_w + 10.0
            {
                return Err(error(
                    "Running consumption remains too close to standby threshold after readiness check; shutdown/cutoff aborted",
                ));
            }
            control.shutdown()?;
            progress(Progress::Accepted)?;
        }
        let evidence = verify_shutdown(control, policy).map_err(|cause| {
            error(format!(
                "Computer accepted orderly shutdown; outlet cutoff is unverified and power was left on: {cause}. Do not resend shutdown; only verification may resume within 10 minutes"
            ))
        })?;
        progress(Progress::Cutoff)?;
        control.set_outlet(false)?;
        Ok(
            json!({"completed":true,"power":false,"shutdown_requested":true,"shutdown_verified":true,"outlet_power":false,"outlet_verified":true,"shutdown_policy":if policy.metered(){"metered_standby"}else{"shared_outlet"},"verification":evidence,"resumed_verification":resume}),
        )
    } else {
        control.shutdown()?;
        Ok(
            json!({"shutdown_requested":true,"verified":false,"outlet_left_on":true,"outlet_cutoff_enabled":false,"shutdown_policy":"leave_on"}),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Directory;
    use std::collections::VecDeque;
    struct Fake {
        reading: Reading,
        running: bool,
        unreachable: bool,
        fail_shutdown: bool,
        fail_read: bool,
        fail_metering: bool,
        fail_auth: bool,
        fail_ready: bool,
        readings: VecDeque<Option<f64>>,
        reachability: VecDeque<bool>,
        clock: Duration,
        steps: Vec<&'static str>,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                reading: Reading {
                    power: false,
                    power_w: Some(95.0),
                    auto_off_active: Some(false),
                },
                running: false,
                unreachable: true,
                fail_shutdown: false,
                fail_read: false,
                fail_metering: false,
                fail_auth: false,
                fail_ready: false,
                readings: VecDeque::new(),
                reachability: VecDeque::new(),
                clock: Duration::ZERO,
                steps: Vec::new(),
            }
        }
    }
    impl Control for Fake {
        fn outlet(&mut self, metering: bool) -> Result<Reading> {
            self.steps.push("read");
            if self.fail_read {
                return Err(error("read failed"));
            }
            if metering && self.fail_metering {
                return Err(error("get_energy_usage rejected (code -1003)"));
            }
            if let Some(value) = self.readings.pop_front() {
                self.reading.power_w = value;
            }
            Ok(self.reading)
        }
        fn set_outlet(&mut self, power: bool) -> Result<()> {
            self.steps
                .push(if power { "outlet_on" } else { "outlet_off" });
            self.reading.power = power;
            Ok(())
        }
        fn running(&mut self) -> bool {
            self.steps.push("running");
            self.running
        }
        fn unreachable(&mut self) -> Result<bool> {
            self.steps.push("probe");
            if self.fail_auth {
                Err(error("auth"))
            } else {
                Ok(self.reachability.pop_front().unwrap_or(self.unreachable))
            }
        }
        fn wake(&mut self) -> Result<()> {
            self.steps.push("wake");
            Ok(())
        }
        fn shutdown(&mut self) -> Result<()> {
            self.steps.push("shutdown");
            if self.fail_shutdown {
                Err(error("failed"))
            } else {
                Ok(())
            }
        }
        fn ready(&mut self, _: u64) -> Result<()> {
            self.steps.push("ready");
            if self.fail_ready {
                Err(error("readiness failed"))
            } else {
                Ok(())
            }
        }
        fn wait(&mut self, seconds: u64) {
            self.steps.push("wait");
            self.clock += Duration::from_secs(seconds)
        }
        fn elapsed(&self) -> Duration {
            self.clock
        }
    }
    fn policy() -> Verification {
        Verification {
            standby_power_w: 1.0,
            stable_seconds: 10,
            timeout_seconds: 30,
            poll_seconds: 2,
        }
    }
    fn off(c: &mut Fake, p: Option<Verification>, resume: bool) -> Result<Value> {
        sequence(
            c,
            false,
            5,
            120,
            p.map(Cutoff::Metered),
            resume,
            &mut |_| Ok(()),
        )
    }
    fn on(c: &mut Fake) -> Result<Value> {
        sequence(c, true, 5, 120, None, false, &mut |_| Ok(()))
    }
    fn powered() -> Fake {
        Fake {
            reading: Reading {
                power: true,
                power_w: Some(95.0),
                auto_off_active: Some(false),
            },
            reachability: VecDeque::from([false]),
            ..Fake::default()
        }
    }
    fn accepted(identity: &str) -> Memory {
        Memory {
            attempt: Some(100),
            shutdown_accepted: Some(101),
            shutdown_identity: Some(identity.to_owned()),
        }
    }

    #[test]
    fn startup_archives_an_expired_acceptance_after_verified_outlet_or_pc_state() -> Result<()> {
        let identity = "ab".repeat(32);
        for outlet_on in [false, true] {
            let directory = Directory::new()?;
            let path = directory.0.join("computer-routine.state.json");
            let mut memory = accepted(&identity);
            let original = serde_json::to_value(&memory)?;
            save_private(&path, &memory)?;
            let mut control = if outlet_on {
                Fake {
                    running: true,
                    ..powered()
                }
            } else {
                Fake::default()
            };
            let now = 101 + SHUTDOWN_RESUME_SECONDS;
            assert!(!memory.prepare_run(&path, &mut control, true, true, &identity, now)?);
            let archived = config::load_secret_json::<Value>(
                &directory.0.join(EXPIRED_STARTUP_BACKUP),
                "expired startup archive",
            )?;
            assert_eq!(archived, original);
            let mut persisted: Memory = Source::file(&path).decode()?;
            assert_eq!(persisted.attempt, Some(now));
            assert!(persisted.shutdown_accepted.is_none() && persisted.shutdown_identity.is_none());
            assert!(
                persisted
                    .prepare_run(&path, &mut control, true, true, &identity, now + 1)
                    .is_err()
            );
            assert!(
                control
                    .steps
                    .iter()
                    .all(|step| matches!(*step, "read" | "running"))
            );
            assert_eq!(on(&mut control)?["verified"], true);
            assert!(!control.steps.contains(&"outlet_off"));
            assert_eq!(control.steps.contains(&"wake"), !outlet_on);
        }
        Ok(())
    }

    #[test]
    fn uncertain_or_active_shutdown_state_keeps_the_guard_and_never_controls_devices() -> Result<()>
    {
        let identity = "ab".repeat(32);
        let different = "cd".repeat(32);
        let expired = 101 + SHUTDOWN_RESUME_SECONDS;
        for (power, now, binding, fail_read, expected_steps) in [
            (true, expired - 1, identity.as_str(), false, &[][..]),
            (true, expired, different.as_str(), false, &[][..]),
            (false, expired, identity.as_str(), false, &[][..]),
            (true, expired, identity.as_str(), true, &["read"][..]),
            (
                true,
                expired,
                identity.as_str(),
                false,
                &["read", "running"][..],
            ),
        ] {
            let directory = Directory::new()?;
            let path = directory.0.join("computer-routine.state.json");
            let mut memory = accepted(&identity);
            save_private(&path, &memory)?;
            let original = fs::read(&path)?;
            let mut control = Fake {
                fail_read,
                ..powered()
            };
            assert!(
                memory
                    .prepare_run(&path, &mut control, power, true, binding, now)
                    .is_err()
            );
            assert_eq!(control.steps, expected_steps);
            assert_eq!(fs::read(&path)?, original);
            assert!(!directory.0.join(EXPIRED_STARTUP_BACKUP).exists());
        }
        Ok(())
    }

    #[test]
    fn startup_cannot_clear_the_guard_if_the_archive_write_fails() -> Result<()> {
        let identity = "ab".repeat(32);
        let directory = Directory::new()?;
        let path = directory.0.join("computer-routine.state.json");
        let mut memory = accepted(&identity);
        save_private(&path, &memory)?;
        let original = fs::read(&path)?;
        fs::create_dir(directory.0.join(EXPIRED_STARTUP_BACKUP))?;
        let mut control = Fake::default();
        assert!(
            memory
                .prepare_run(&path, &mut control, true, true, &identity, 701)
                .is_err()
        );
        assert_eq!(control.steps, ["read"]);
        assert_eq!(fs::read(&path)?, original);
        assert_eq!(memory.shutdown_accepted, Some(101));
        Ok(())
    }
    #[test]
    fn outlet_precedes_one_wake_and_readiness() {
        let mut c = Fake::default();
        on(&mut c).expect("startup");
        assert_eq!(
            c.steps,
            ["read", "outlet_on", "wait", "running", "wake", "ready"]
        );
    }
    #[test]
    fn startup_and_leave_on_shutdown_do_not_require_energy_statistics() {
        let mut c = Fake {
            fail_metering: true,
            ..Fake::default()
        };
        // The shutdown policy must not introduce metering into startup.
        sequence(
            &mut c,
            true,
            5,
            120,
            Some(Cutoff::Metered(policy())),
            false,
            &mut |_| Ok(()),
        )
        .expect("startup without energy statistics");
        assert_eq!(
            c.steps,
            ["read", "outlet_on", "wait", "running", "wake", "ready"]
        );
        c.steps.clear();
        off(&mut c, None, false).expect("leave-on shutdown without energy statistics");
        assert_eq!(c.steps, ["read", "shutdown"]);
        c.steps.clear();
        assert!(off(&mut c, Some(policy()), false).is_err());
        assert_eq!(c.steps, ["read"]);
    }
    #[test]
    fn leave_on_remains_supported() {
        let mut c = powered();
        c.running = true;
        on(&mut c).expect("already on");
        assert_eq!(c.steps, ["read", "running"]);
        c.steps.clear();
        assert_eq!(
            off(&mut c, None, false).expect("shutdown")["outlet_left_on"],
            true
        );
        assert_eq!(c.steps, ["read", "shutdown"]);
    }
    #[test]
    fn cutoff_follows_shutdown_and_stable_external_evidence() {
        let mut c = powered();
        c.readings = VecDeque::from([Some(95.0), Some(0.5)]);
        let result = off(&mut c, Some(policy()), false).expect("cutoff");
        assert_eq!(c.steps.iter().filter(|s| **s == "shutdown").count(), 1);
        assert_eq!(c.steps.last(), Some(&"outlet_off"));
        assert!(c.clock >= Duration::from_secs(10));
        assert_eq!(result["shutdown_verified"], true);
        assert_eq!(result["verification"]["physical_off_verified"], false);
    }
    #[test]
    fn high_consumption_or_reachable_service_never_cut_power() {
        for reachable in [true, false] {
            let mut c = powered();
            if reachable {
                c.readings = VecDeque::from([Some(95.0), Some(0.5)]);
                c.unreachable = false;
            }
            assert!(off(&mut c, Some(policy()), false).is_err());
            assert!(!c.steps.contains(&"outlet_off"));
        }
    }
    #[test]
    fn unstable_measurement_resets_window() {
        let mut c = powered();
        c.readings = VecDeque::from([Some(95.0), Some(0.5), Some(0.5), Some(2.0), Some(0.5)]);
        off(&mut c, Some(policy()), false).expect("eventually stable");
        assert!(c.clock >= Duration::from_secs(16));
    }
    #[test]
    fn missing_invalid_meter_auto_off_or_authentication_abort_cutoff() {
        for value in [None, Some(f64::NAN), Some(-1.0)] {
            let mut c = powered();
            c.readings = VecDeque::from([Some(95.0), value]);
            assert!(off(&mut c, Some(policy()), false).is_err());
            assert!(!c.steps.contains(&"outlet_off"));
        }
        for auto_off in [None, Some(true)] {
            let mut c = powered();
            c.reading.auto_off_active = auto_off;
            assert!(off(&mut c, Some(policy()), false).is_err());
            assert!(!c.steps.contains(&"shutdown"));
        }
        let mut c = powered();
        c.fail_auth = true;
        c.readings = VecDeque::from([Some(95.0), Some(0.5)]);
        assert!(off(&mut c, Some(policy()), false).is_err());
        assert!(!c.steps.contains(&"outlet_off"));
    }
    #[test]
    fn failed_shutdown_or_persistence_never_cut_power() {
        let mut c = powered();
        c.fail_shutdown = true;
        assert!(off(&mut c, Some(policy()), false).is_err());
        assert!(!c.steps.contains(&"outlet_off"));
        let mut c = powered();
        assert!(
            sequence(
                &mut c,
                false,
                5,
                120,
                Some(Cutoff::Metered(policy())),
                false,
                &mut |_| Err(error("save failed"))
            )
            .is_err()
        );
        assert!(!c.steps.contains(&"outlet_off"));
        let mut c = powered();
        c.readings = VecDeque::from([Some(95.0), Some(0.5)]);
        assert!(
            sequence(
                &mut c,
                false,
                5,
                120,
                Some(Cutoff::Metered(policy())),
                false,
                &mut |step| if step == Progress::Cutoff {
                    Err(error("save failed"))
                } else {
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(!c.steps.contains(&"outlet_off"));
    }
    #[test]
    fn accepted_shutdown_can_resume_verification_without_resending() {
        let mut c = powered();
        c.reading.power_w = Some(0.5);
        off(&mut c, Some(policy()), true).expect("resume");
        assert!(!c.steps.contains(&"shutdown"));
        assert!(!c.steps.contains(&"wake"));
        assert_eq!(c.steps.last(), Some(&"outlet_off"));
    }
    #[test]
    fn unsafe_threshold_or_already_low_baseline_fail_closed() {
        for standby_power_w in [f64::NAN, 0.0, 5.1] {
            assert!(
                Verification {
                    standby_power_w,
                    ..policy()
                }
                .validate()
                .is_err()
            );
        }
        let mut c = powered();
        c.reading.power_w = Some(2.0);
        assert!(off(&mut c, Some(policy()), false).is_err());
        assert!(!c.steps.contains(&"shutdown"));
    }

    #[test]
    fn sleeping_or_soft_off_computer_is_woken_once_before_orderly_shutdown() {
        for initial_watts in [0.5, 2.0, 95.0] {
            let mut c = powered();
            c.reachability.clear();
            c.readings = VecDeque::from([Some(initial_watts), Some(95.0), Some(0.5)]);
            let result = off(&mut c, Some(policy()), false).expect("wake, shutdown and cutoff");
            assert_eq!(c.steps.iter().filter(|s| **s == "wake").count(), 1);
            assert_eq!(c.steps.iter().filter(|s| **s == "shutdown").count(), 1);
            assert!(
                c.steps
                    .starts_with(&["read", "probe", "wake", "ready", "read", "shutdown"])
            );
            assert_eq!(c.steps.last(), Some(&"outlet_off"));
            assert_eq!(result["shutdown_verified"], true);
        }
    }

    #[test]
    fn failed_wake_readiness_or_invalid_baseline_never_shutdown_or_cut_power() {
        for (fail_ready, baseline) in [(true, Some(95.0)), (false, Some(0.5)), (false, None)] {
            let mut c = powered();
            c.reachability.clear();
            c.fail_ready = fail_ready;
            c.readings = VecDeque::from([Some(0.5), baseline]);
            assert!(off(&mut c, Some(policy()), false).is_err());
            assert_eq!(c.steps.iter().filter(|s| **s == "wake").count(), 1);
            assert!(!c.steps.contains(&"shutdown"));
            assert!(!c.steps.contains(&"outlet_off"));
        }
        let mut c = powered();
        c.fail_auth = true;
        assert!(off(&mut c, Some(policy()), false).is_err());
        assert!(!c.steps.contains(&"wake"));
        assert!(!c.steps.contains(&"shutdown"));
    }

    #[test]
    fn shared_outlet_ignores_other_loads_but_requires_accepted_shutdown_and_stable_absence() {
        let policy = Some(Cutoff::Shared(Reachability {
            stable_seconds: 10,
            timeout_seconds: 30,
            poll_seconds: 2,
        }));
        let mut c = powered();
        c.fail_metering = true;
        c.reading.power_w = None;
        let result = sequence(&mut c, false, 5, 120, policy, false, &mut |_| Ok(()))
            .expect("shared outlet does not require metering");
        assert_eq!(result["shutdown_policy"], "shared_outlet");
        assert_eq!(result["verification"]["shared_loads_will_lose_power"], true);
        assert_eq!(c.steps.iter().filter(|s| **s == "shutdown").count(), 1);
        assert_eq!(c.steps.last(), Some(&"outlet_off"));
        assert!(c.clock >= Duration::from_secs(10));

        for fail_shutdown in [false, true] {
            let mut c = powered();
            c.fail_shutdown = fail_shutdown;
            c.unreachable = false;
            assert!(sequence(&mut c, false, 5, 120, policy, false, &mut |_| Ok(())).is_err());
            assert!(!c.steps.contains(&"outlet_off"));
        }
        let mut c = powered();
        assert!(
            sequence(&mut c, false, 5, 120, policy, false, &mut |_| Err(error(
                "save failed"
            )))
            .is_err()
        );
        assert!(!c.steps.contains(&"outlet_off"));

        let mut c = powered();
        c.reachability.clear();
        sequence(&mut c, false, 5, 120, policy, true, &mut |_| Ok(()))
            .expect("resume shared cutoff");
        assert!(!c.steps.contains(&"wake"));
        assert!(!c.steps.contains(&"shutdown"));
    }
}
