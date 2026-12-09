//! TCL power sequencing with a shared outlet and verified shutdown before cutoff.
use crate::{
    Result,
    config::{Source, save_private},
    device::{Devices, Family},
    entity::Device,
    error,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    target: String,
    plug: String,
    startup_seconds: u64,
    ready_seconds: u64,
    #[serde(default)]
    require_companion_ready: bool,
    #[serde(default)]
    cut_off_unreachable_at_zero_load: bool,
    #[serde(default)]
    cold_start_from_standby: bool,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    attempt: Option<i64>,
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
        if settings.target != "tcl"
            || !crate::config::valid_unique_labels(
                std::iter::once(settings.plug.as_str()),
                32,
                b"_-",
            )
            || !(1..=60).contains(&settings.startup_seconds)
            || !(1..=120).contains(&settings.ready_seconds)
        {
            return Err(error(
                "TCL routine requires target tcl, a named outlet, startup 1–60 seconds and readiness 1–120 seconds",
            ));
        }
        let lock = crate::config::lock_configuration(source.path())?;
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
    pub(crate) fn owns_power(&self, devices: &Devices, device: Device) -> bool {
        device.family == Family::Tcl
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
        if devices.tcl.is_none()
            || devices.tv.is_some()
            || !devices
                .plugs_ref()
                .is_some_and(|p| p.config.plugs.iter().any(|p| p.name == self.settings.plug))
        {
            return Err(error(
                "TCL routine requires TCL and its configured outlet, without a second TV routine",
            ));
        }
        if self.settings.require_companion_ready
            && !devices
                .tcl
                .as_ref()
                .is_some_and(|tv| tv.companion_configured())
        {
            return Err(error(
                "TCL companion readiness requires a configured companion",
            ));
        }
        if let Some(plugs) = devices.plugs_ref() {
            for (index, plug) in plugs.config.plugs.iter().enumerate() {
                if plug.name == self.settings.plug
                    && devices.computer_owns_power(Device {
                        family: Family::Plugs,
                        index,
                    })
                {
                    return Err(error("Computer and TV cannot own the same outlet"));
                }
                if plug.name == self.settings.plug
                    && self.settings.cut_off_unreachable_at_zero_load
                    && plug.model != crate::plug::Model::P110
                {
                    return Err(error(
                        "TCL zero-load cutoff requires a dedicated P110 outlet",
                    ));
                }
            }
        }
        Ok(())
    }
    pub fn preview(&self, power: bool) -> Value {
        let mut plan = json!({"target":"tcl","power":power,"live_state_checked":false,"provisional":true,
            "startup_seconds":self.settings.startup_seconds,"ready_seconds":self.settings.ready_seconds,
            "require_companion_ready":self.settings.require_companion_ready,
            "cut_off_unreachable_at_zero_load":self.settings.cut_off_unreachable_at_zero_load,
            "steps":if power { vec!["read_outlet","outlet_on_if_needed","startup_wait_if_changed",if self.settings.require_companion_ready {"wait_for_pinned_tcl_and_companion_ready_if_outlet_changed"} else {"wait_for_pinned_tcl_ready_if_outlet_changed"},"tcl_on_verify"] }
            else if self.settings.cut_off_unreachable_at_zero_load { vec!["read_outlet","if_outlet_on_tcl_off_verify","if_tcl_unreachable_before_control_verify_zero_load","outlet_off_verify"] }
            else { vec!["read_outlet","if_outlet_on_tcl_off_verify","outlet_off_verify"] }});
        if power && self.settings.cold_start_from_standby {
            plan["cold_start_from_standby"] = json!(true);
            plan["steps"]
                .as_array_mut()
                .expect("TV plan steps")
                .insert(1, json!("if_pinned_standby_confirmed_cut_outlet_and_wait"));
        }
        plan
    }
    pub(crate) fn run(&mut self, devices: &mut Devices, power: bool) -> Result<Value> {
        self.validate(devices)?;
        self.run_with(
            devices
                .plugs
                .as_ref()
                .ok_or_else(|| error("Missing plugs"))?,
            devices.tcl.as_mut().ok_or_else(|| error("Missing TCL"))?,
            power,
        )
    }
    /// The containing routine validates ownership before borrowing independent lanes.
    pub(super) fn run_with(
        &mut self,
        plugs: &crate::plug::Manager,
        tv: &mut crate::androidtv::TclManager,
        power: bool,
    ) -> Result<Value> {
        let now = chrono::Utc::now().timestamp();
        if self
            .memory
            .attempt
            .is_some_and(|last| now < last.saturating_add(180))
        {
            return Err(error(
                "Recent TV workflow attempt; replay blocked for 180 seconds, including after restart",
            ));
        }
        self.memory.attempt = Some(now);
        save_private(&self.path, &self.memory)?;
        let cutoff_at_zero_load = sequence(
            &mut Equipment {
                plugs,
                tv,
                plug: &self.settings.plug,
                require_companion_ready: self.settings.require_companion_ready,
            },
            power,
            self.settings.startup_seconds,
            self.settings.ready_seconds,
            self.settings.cut_off_unreachable_at_zero_load,
            self.settings.cold_start_from_standby,
        )?;
        self.memory.attempt = None;
        save_private(&self.path, &self.memory)?;
        let mut result = json!({"completed":true,"power":power,"target":"tcl","verified":true});
        if cutoff_at_zero_load {
            result["outlet_cutoff_basis"] = json!("verified_zero_load");
        }
        Ok(result)
    }
}
trait Control {
    fn outlet(&mut self) -> Result<bool>;
    fn standby_for_cold_start(&mut self) -> Result<bool>;
    fn set_outlet(&mut self, power: bool) -> Result<()>;
    fn ready(&mut self, seconds: u64) -> Result<()>;
    fn tv(&mut self, power: bool) -> Result<Value>;
    fn zero_load(&mut self) -> Result<bool>;
    fn wait(&mut self, seconds: u64);
}
struct Equipment<'a> {
    plugs: &'a crate::plug::Manager,
    tv: &'a mut crate::androidtv::TclManager,
    plug: &'a str,
    require_companion_ready: bool,
}
impl Control for Equipment<'_> {
    fn outlet(&mut self) -> Result<bool> {
        Ok(self.plugs.relay_status(self.plug)?.power)
    }
    fn standby_for_cold_start(&mut self) -> Result<bool> {
        self.tv.standby_for_cold_start()
    }
    fn set_outlet(&mut self, power: bool) -> Result<()> {
        self.plugs.apply(self.plug, power)?;
        Ok(())
    }
    fn ready(&mut self, seconds: u64) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(seconds);
        loop {
            // A failed pinned read sends no power command. No controls are replayed.
            if self
                .tv
                .routine_ready(self.require_companion_ready)
                .unwrap_or(false)
            {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(error("TCL readiness not confirmed; outlet left on"));
            }
            self.wait(1);
        }
    }
    fn tv(&mut self, power: bool) -> Result<Value> {
        self.tv.apply(power)
    }
    fn zero_load(&mut self) -> Result<bool> {
        if self.tv.power_attempt_pending() {
            return Ok(false);
        }
        self.plugs.zero_load(self.plug)
    }
    fn wait(&mut self, seconds: u64) {
        std::thread::sleep(Duration::from_secs(seconds));
    }
}
fn require_verified(result: &Value) -> Result<()> {
    if result["verified"] != true {
        // Preserve the adapter's failure without copying its status snapshot or
        // configuration. Keep the whole message within household/alert limits.
        let label = |field: &str| {
            result[field]
                .as_str()
                .unwrap_or("unknown")
                .chars()
                .take(32)
                .collect::<String>()
        };
        let sent = |field: &str| match result[field].as_bool() {
            Some(true) => "true",
            Some(false) => "false",
            None => "unknown",
        };
        let message = format!(
            "TCL power was not verified; outlet left on; do not replay the control; phase={}; outcome={}; command_sent={}; wake_packet_sent={}; cast_command_sent={}; error={}",
            label("phase"),
            label("outcome"),
            sent("command_sent"),
            sent("wake_packet_sent"),
            sent("cast_command_sent"),
            result["error"].as_str().unwrap_or("not provided"),
        );
        return Err(error(message.chars().take(512).collect::<String>()));
    }
    Ok(())
}
fn sequence(
    control: &mut impl Control,
    power: bool,
    startup: u64,
    ready: u64,
    cut_off_unreachable_at_zero_load: bool,
    cold_start_from_standby: bool,
) -> Result<bool> {
    let outlet = control.outlet()?;
    if power {
        let restart = outlet && cold_start_from_standby && control.standby_for_cold_start()?;
        if restart {
            control.set_outlet(false)?;
            control.wait(startup);
        }
        if !outlet || restart {
            control.set_outlet(true)?;
            control.wait(startup);
            control.ready(ready)?;
        }
        require_verified(&control.tv(true)?)?;
    } else if outlet {
        let result = control.tv(false)?;
        if cut_off_unreachable_at_zero_load
            && result["verified"] == false
            && result["tcp_unreachable"] == true
            && result["outcome"] == "not_sent"
            && result["command_sent"] == false
            && result["wake_packet_sent"] == false
            && result["cast_command_sent"] == false
            && control.zero_load()?
        {
            control.wait(5);
            if control.zero_load()? {
                control.set_outlet(false)?;
                return Ok(true);
            }
        }
        require_verified(&result)?;
        control.set_outlet(false)?;
    }
    Ok(false)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn companion_readiness_is_opt_in_and_missing_companion_fails_offline() -> Result<()> {
        for (required, companion) in [(false, false), (true, false), (true, true)] {
            let temp = crate::test_support::Directory::new()?;
            let (cert, key) = temp.certs()?;
            let mut config = json!({"version":1,"adapters":{
                "plugs":{"plugs":[{"name":"screen_supply","model":"P100","host":"192.0.2.10",
                    "device_id":"synthetic","auth_hash":"22".repeat(32)}]},
                "tcl":{"host":"192.0.2.40","model":"Smart TV","server_cert_sha256":"22".repeat(32),
                    "client_cert":cert,"client_key":key}},
                "routines":{"tv":{"target":"tcl","plug":"screen_supply","startup_seconds":5,
                    "ready_seconds":120}}});
            if required {
                config["routines"]["tv"]["require_companion_ready"] = json!(true);
            }
            if companion {
                config["adapters"]["tcl"]["companion"] = json!({"server_cert_sha256":"33".repeat(32),
                    "token":"ab".repeat(32),"fingerprint":"fixture","incremental":"fixture"});
            }
            let path = temp.config("home.json", &config)?;
            let bundle = crate::bundle::Bundle::load(&path)?.expect("bundle");
            let result = bundle.open_devices(None);
            if required && !companion {
                assert!(
                    result
                        .err()
                        .expect("missing companion")
                        .to_string()
                        .contains("requires a configured companion")
                );
            } else {
                let devices = result?;
                let plan = devices
                    .tcl_routine
                    .as_ref()
                    .expect("TV routine")
                    .preview(true);
                assert_eq!(plan["require_companion_ready"], required);
                assert_eq!(plan["live_state_checked"], false);
            }
        }
        Ok(())
    }
    struct Fake {
        outlet: bool,
        standby: bool,
        calls: Vec<String>,
        fail: Option<&'static str>,
        power_result: Option<Value>,
        zero_load: std::collections::VecDeque<bool>,
    }
    impl Fake {
        fn step(&mut self, name: &str) -> Result<()> {
            self.calls.push(name.into());
            if self.fail == Some(name) {
                return Err(error("injected failure"));
            }
            Ok(())
        }
    }
    impl Control for Fake {
        fn outlet(&mut self) -> Result<bool> {
            self.step("outlet_status")?;
            Ok(self.outlet)
        }
        fn set_outlet(&mut self, power: bool) -> Result<()> {
            self.step(if power { "outlet_on" } else { "outlet_off" })
        }
        fn standby_for_cold_start(&mut self) -> Result<bool> {
            self.step("standby_status")?;
            Ok(self.standby)
        }
        fn ready(&mut self, _: u64) -> Result<()> {
            self.step("ready")
        }
        fn tv(&mut self, power: bool) -> Result<Value> {
            self.step(if power { "tv_on" } else { "tv_off" })?;
            Ok(self
                .power_result
                .clone()
                .unwrap_or(json!({"verified":true})))
        }
        fn zero_load(&mut self) -> Result<bool> {
            self.step("meter")?;
            Ok(self.zero_load.pop_front().expect("expected meter sample"))
        }
        fn wait(&mut self, _: u64) {
            self.calls.push("wait".into());
        }
    }
    #[test]
    fn ordering_and_failures() {
        for (power, outlet, expected) in [
            (
                true,
                false,
                vec!["outlet_status", "outlet_on", "wait", "ready", "tv_on"],
            ),
            (true, true, vec!["outlet_status", "tv_on"]),
            (false, true, vec!["outlet_status", "tv_off", "outlet_off"]),
            (false, false, vec!["outlet_status"]),
        ] {
            let mut fake = Fake {
                outlet,
                standby: false,
                calls: vec![],
                fail: None,
                power_result: None,
                zero_load: Default::default(),
            };
            assert!(
                !sequence(&mut fake, power, 5, 120, false, false).expect("successful sequence")
            );
            assert_eq!(fake.calls, expected);
            for (index, step) in expected
                .iter()
                .enumerate()
                .filter(|(_, step)| **step != "wait")
            {
                let mut fake = Fake {
                    outlet,
                    standby: false,
                    calls: vec![],
                    fail: Some(step),
                    power_result: None,
                    zero_load: Default::default(),
                };
                assert!(sequence(&mut fake, power, 5, 120, false, false).is_err());
                assert_eq!(fake.calls, expected[..=index]);
            }
        }
    }
    #[test]
    fn cold_start_only_cycles_the_outlet_after_verified_standby() -> Result<()> {
        for (standby, fail, expected) in [
            (
                true,
                None,
                vec![
                    "outlet_status",
                    "standby_status",
                    "outlet_off",
                    "wait",
                    "outlet_on",
                    "wait",
                    "ready",
                    "tv_on",
                ],
            ),
            (
                false,
                None,
                vec!["outlet_status", "standby_status", "tv_on"],
            ),
            (
                false,
                Some("standby_status"),
                vec!["outlet_status", "standby_status"],
            ),
            (
                true,
                Some("outlet_off"),
                vec!["outlet_status", "standby_status", "outlet_off"],
            ),
        ] {
            let mut control = Fake {
                outlet: true,
                standby,
                calls: vec![],
                fail,
                power_result: None,
                zero_load: Default::default(),
            };
            assert_eq!(
                sequence(&mut control, true, 5, 120, false, true).is_err(),
                fail.is_some()
            );
            assert_eq!(control.calls, expected);
        }
        Ok(())
    }
    #[test]
    fn uncertain_success_never_allows_cutoff() {
        for result in [
            json!({"applied":true}),
            json!({"verified":false,"outcome":"unknown"}),
            json!({"verified":null}),
        ] {
            assert!(require_verified(&result).is_err());
        }
        assert!(require_verified(&json!({"verified":true})).is_ok());
    }

    #[test]
    fn power_failure_details_survive_household_reporting_without_cutoff_or_replay() {
        for (phase, outcome, sent, cause) in [
            ("connect", "not_sent", json!(false), "connection timed out"),
            (
                "connect_recovery",
                "not_sent",
                json!(false),
                "connection timed out",
            ),
            (
                "prepare",
                "not_sent",
                json!(false),
                "Android TV control features unavailable",
            ),
            ("send", "unknown", Value::Null, "Broken pipe (os error 32)"),
            (
                "verify",
                "unknown",
                json!(true),
                "Connection reset by peer (os error 104)",
            ),
        ] {
            let mut control = Fake {
                outlet: true,
                standby: false,
                calls: vec![],
                fail: None,
                power_result: Some(json!({
                    "verified":false,"phase":phase,"outcome":outcome,
                    "command_sent":sent,"wake_packet_sent":false,"cast_command_sent":false,
                    "error":cause,"status":{"private":"must not appear"},
                })),
                zero_load: Default::default(),
            };
            let result = sequence(&mut control, false, 5, 120, true, false)
                .map(|_| json!({"verified":true}));
            let direct = result.as_ref().expect_err("unverified TV").to_string();
            let steps = [json!({"action":"routine","name":"tv_off"})];
            let report = super::super::parallel::report(steps.iter(), vec![result]);
            assert_eq!(report["completed"], false);
            assert_eq!(report["steps"][0]["completed"], false);
            assert_eq!(report["steps"][0]["error"], direct);
            assert!(direct.contains(&format!("phase={phase}; outcome={outcome}")));
            let sent = sent
                .as_bool()
                .map_or("unknown", |s| if s { "true" } else { "false" });
            assert!(direct.contains(&format!("command_sent={sent};")));
            assert!(direct.contains("wake_packet_sent=false; cast_command_sent=false;"));
            assert!(direct.ends_with(&format!("error={cause}")));
            assert!(!direct.contains("must not appear"));
            assert_eq!(control.calls, ["outlet_status", "tv_off"]);
        }
    }

    #[test]
    fn zero_load_cutoff_requires_opt_in_and_two_fresh_readings() {
        for (enabled, samples, failure, expected_calls) in [
            (
                true,
                vec![true, true],
                None,
                vec!["meter", "wait", "meter", "outlet_off"],
            ),
            (
                true,
                vec![true, false],
                None,
                vec!["meter", "wait", "meter"],
            ),
            (true, vec![false], None, vec!["meter"]),
            (true, vec![], Some("meter"), vec!["meter"]),
            (false, vec![], None, vec![]),
        ] {
            let mut control = Fake {
                outlet: true,
                standby: false,
                calls: vec![],
                fail: failure,
                power_result: Some(json!({
                    "verified":false,"phase":"connect_recovery","outcome":"not_sent",
                    "tcp_unreachable":true,"command_sent":false,
                    "wake_packet_sent":false,"cast_command_sent":false,
                })),
                zero_load: samples.into(),
            };
            let result = sequence(&mut control, false, 5, 120, enabled, false);
            assert_eq!(
                result.ok(),
                expected_calls.contains(&"outlet_off").then_some(true)
            );
            assert_eq!(
                control.calls,
                ["outlet_status", "tv_off"]
                    .into_iter()
                    .chain(expected_calls)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn power_failure_diagnostics_are_bounded_and_missing_sent_state_is_unknown() {
        let result = json!({"verified":false,"error":"é".repeat(1024)});
        let message = require_verified(&result)
            .expect_err("unverified TV")
            .to_string();
        assert_eq!(message.chars().count(), 512);
        assert!(message.contains("phase=unknown; outcome=unknown; command_sent=unknown;"));
        assert!(message.contains("outlet left on; do not replay the control"));
    }
}
