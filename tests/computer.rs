use homewire::{
    Result, bundle::Bundle, entity, routine, routine::computer::acknowledge_expired_shutdown,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, process::Command};
#[path = "support/mod.rs"]
#[allow(dead_code)]
mod support;

fn config() -> Value {
    json!({"version":1,"adapters":{
        "computer":{"name":"workstation","address":"192.0.2.50:39817","server_public_key":"22".repeat(32),"signing_key":"11".repeat(32),"mac":"02:00:00:00:00:50","wake_address":"192.0.2.255:9","timeout_seconds":1},
        "plugs":{"plugs":[{"name":"computer_outlet","model":"P110","host":"192.0.2.30","device_id":"synthetic","auth_hash":"22".repeat(32)}],"timeout_seconds":5,"settle_seconds":0,"poll_seconds":30}},
        "routines":{"computer":{"plug":"computer_outlet","startup_seconds":5,"ready_seconds":120,"shutdown_policy":"metered_standby","shutdown_verification":{"standby_power_w":1.0,"stable_seconds":30,"timeout_seconds":180,"poll_seconds":2}}}})
}
#[test]
fn shared_outlet_policy_is_explicit_and_does_not_require_a_meter() -> Result<()> {
    let t = support::Directory::new()?;
    let mut value = config();
    let routine = value["routines"]["computer"]
        .as_object_mut()
        .expect("routine");
    routine.remove("shutdown_verification");
    routine.insert("shutdown_policy".into(), json!("shared_outlet"));
    routine.insert(
        "shared_outlet_verification".into(),
        json!({"stable_seconds":30,"timeout_seconds":180,"poll_seconds":2}),
    );
    value["adapters"]["plugs"]["plugs"][0]["model"] = json!("P100");
    let bundle = Bundle::load(&t.config("shared.json", &value)?)?.expect("bundle");
    let mut devices = bundle.open_devices(None)?;
    let plan = routine::call(
        &mut devices,
        "routine_plan",
        &json!({"routine":"computer_off"}),
    )?;
    assert_eq!(plan["result"]["shutdown_policy"], "shared_outlet");
    assert_eq!(plan["result"]["shared_loads_will_lose_power"], true);
    assert_eq!(
        plan["result"]["shared_outlet_verification"]["stable_seconds"],
        30
    );
    drop(devices);
    for change in [
        json!({"stable_seconds":0,"timeout_seconds":180,"poll_seconds":2}),
        json!({"stable_seconds":30,"timeout_seconds":30,"poll_seconds":2}),
    ] {
        let mut invalid = value.clone();
        invalid["routines"]["computer"]["shared_outlet_verification"] = change;
        let bundle = Bundle::load(&t.config("invalid.json", &invalid)?)?.expect("bundle");
        assert!(bundle.open_devices(None).is_err());
    }
    value["routines"]["computer"]["shutdown_verification"] =
        config()["routines"]["computer"]["shutdown_verification"].clone();
    let bundle = Bundle::load(&t.config("mixed.json", &value)?)?.expect("bundle");
    assert!(bundle.open_devices(None).is_err());
    Ok(())
}
#[test]
fn metered_plan_and_power_ownership_are_available_without_device_io() -> Result<()> {
    let t = support::Directory::new()?;
    let bundle = Bundle::load(&t.config("home.json", &config())?)?.expect("bundle");
    let mut devices = bundle.open_devices(None)?;
    let plan = routine::call(
        &mut devices,
        "routine_plan",
        &json!({"routine":"computer_off"}),
    )?;
    assert_eq!(plan["result"]["outlet_cutoff_enabled"], true);
    assert_eq!(
        plan["result"]["shutdown_verification"]["standby_power_w"],
        1.0
    );
    for (tool, args) in [
        (
            "switch_set",
            json!({"entity":"switch.workstation","power":false}),
        ),
        (
            "switch_set",
            json!({"entity":"switch.computer_outlet","power":false}),
        ),
        ("wake_on_lan", json!({"device":"computer.workstation"})),
    ] {
        assert!(
            entity::call(&mut devices, tool, &args)
                .expect_err("owned control denied")
                .to_string()
                .contains("routine")
        );
    }
    Ok(())
}
#[test]
fn unsafe_cutoff_settings_and_unmetered_plugs_fail_before_device_io() -> Result<()> {
    let good = config();
    let mut invalid = Vec::new();
    for value in [0.0, 5.01] {
        let mut c = good.clone();
        c["routines"]["computer"]["shutdown_verification"]["standby_power_w"] = json!(value);
        invalid.push(c);
    }
    let mut c = good.clone();
    c["adapters"]["plugs"]["plugs"][0]["model"] = json!("P100");
    invalid.push(c);
    let mut c = good.clone();
    c["routines"]["computer"]
        .as_object_mut()
        .expect("routine")
        .remove("shutdown_verification");
    invalid.push(c);
    let mut c = good.clone();
    c["routines"]["computer"]["shutdown_policy"] = json!("leave_on");
    invalid.push(c);
    let mut c = good.clone();
    c["routines"]["computer"]["shutdown_verification"]["timeout_seconds"] = json!(40);
    invalid.push(c);
    for c in invalid {
        let t = support::Directory::new()?;
        let bundle = Bundle::load(&t.config("home.json", &c)?)?.expect("bundle");
        assert!(bundle.open_devices(None).is_err());
    }
    Ok(())
}
#[test]
fn old_acceptance_is_bound_to_equipment_before_any_verification() -> Result<()> {
    let t = support::Directory::new()?;
    t.config("computer-routine.state.json",&json!({"attempt":chrono::Utc::now().timestamp(),"shutdown_accepted":chrono::Utc::now().timestamp(),"shutdown_identity":"different_equipment"}))?;
    let bundle = Bundle::load(&t.config("home.json", &config())?)?.expect("bundle");
    let mut devices = bundle.open_devices(None)?;
    let e = routine::call(
        &mut devices,
        "routine_run",
        &json!({"routine":"computer_off"}),
    )
    .expect_err("different identity");
    assert!(e.to_string().contains("different equipment"));
    assert!(
        devices.computer_routine.is_some(),
        "routine restored after failure"
    );
    Ok(())
}

const JOURNAL: &str = "computer-routine.state.json";
const BACKUP: &str = "computer-routine.state.before-ack.json";

fn journal(accepted: i64) -> Value {
    json!({
        "attempt": accepted - 1,
        "shutdown_accepted": accepted,
        "shutdown_identity": "ab".repeat(32),
    })
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[test]
fn local_acknowledgement_preserves_original_and_attempt_across_reopen() -> Result<()> {
    use std::{
        io::ErrorKind::WouldBlock,
        net::{TcpListener, UdpSocket},
    };
    let t = support::Directory::new()?;
    let computer = UdpSocket::bind("127.0.0.1:0")?;
    let wake = UdpSocket::bind("127.0.0.1:0")?;
    let relay = TcpListener::bind("127.0.0.1:0")?;
    let mut settings = config();
    settings["adapters"]["computer"]["address"] = json!(computer.local_addr()?.to_string());
    settings["adapters"]["computer"]["wake_address"] = json!(wake.local_addr()?.to_string());
    settings["adapters"]["plugs"]["plugs"][0]["host"] = json!("127.0.0.1");
    settings["adapters"]["plugs"]["plugs"][0]["port"] = json!(relay.local_addr()?.port());
    let config_path = t.config("home.json", &settings)?;
    let saved = journal(chrono::Utc::now().timestamp() - 600);
    let mut original = serde_json::to_vec_pretty(&saved)?;
    original.push(b'\n');
    let path = t.write(JOURNAL, &original)?;
    let expected = digest(&original);

    let output = Command::new(env!("CARGO_BIN_EXE_homewire"))
        .current_dir(&t.0)
        .args(["computer-acknowledge-shutdown", JOURNAL, &expected])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!({"acknowledged": true})
    );
    assert_eq!(fs::read(t.0.join(BACKUP))?, original);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(t.0.join(BACKUP))?.permissions().mode() & 0o777,
            0o600
        );
    }
    let active = fs::read(&path)?;
    assert_eq!(
        serde_json::from_slice::<Value>(&active)?,
        json!({"attempt": saved["attempt"], "shutdown_accepted": null, "shutdown_identity": null})
    );
    assert!(acknowledge_expired_shutdown(&path, &expected).is_err());
    let bundle = Bundle::load(&config_path)?.expect("bundle");
    let mut devices = bundle.open_devices(None)?;
    routine::call(
        &mut devices,
        "routine_plan",
        &json!({"routine": "computer_off"}),
    )?;
    assert_eq!(fs::read(path)?, active);
    assert_eq!(fs::read(t.0.join(BACKUP))?, original);
    for socket in [computer, wake] {
        socket.set_nonblocking(true)?;
        assert_eq!(
            socket.recv(&mut [0; 256]).expect_err("no packet").kind(),
            WouldBlock
        );
    }
    relay.set_nonblocking(true)?;
    assert_eq!(
        relay.accept().expect_err("no relay traffic").kind(),
        WouldBlock
    );
    Ok(())
}

#[test]
fn acknowledgement_rejects_changed_unexpired_and_ambiguous_records() -> Result<()> {
    let now = chrono::Utc::now().timestamp();
    let expired = journal(now - 900);
    let mut unbound = expired.clone();
    unbound["shutdown_identity"] = Value::Null;
    let mut invalid_attempt = expired.clone();
    invalid_attempt["attempt"] = json!(now);
    let mut attempt_only = unbound.clone();
    attempt_only["shutdown_accepted"] = Value::Null;
    for (saved, changed, error) in [
        (expired, true, "differs from the reviewed record"),
        (journal(now - 300), false, "Only an expired"),
        (journal(now + 900), false, "Only an expired"),
        (unbound, false, "invalid attempt or identity"),
        (invalid_attempt, false, "invalid attempt or identity"),
        (attempt_only, false, "No saved"),
    ] {
        let t = support::Directory::new()?;
        let path = t.config(JOURNAL, &saved)?;
        let original = fs::read(&path)?;
        let expected = if changed {
            digest(&serde_json::to_vec(&journal(now - 901))?)
        } else {
            digest(&original)
        };
        let result = acknowledge_expired_shutdown(&path, &expected).expect_err("guarded");
        assert!(result.to_string().contains(error), "{result}");
        assert_eq!(fs::read(path)?, original);
        assert!(!t.0.join(BACKUP).exists());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn acknowledgement_requires_a_private_regular_journal() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let t = support::Directory::new()?;
    let source = t.config(
        "source.json",
        &journal(chrono::Utc::now().timestamp() - 900),
    )?;
    let original = fs::read(&source)?;
    let expected = digest(&original);
    let path = t.0.join(JOURNAL);
    symlink(&source, &path)?;
    assert!(acknowledge_expired_shutdown(&path, &expected).is_err());
    assert_eq!(fs::read(&source)?, original);
    fs::remove_file(&path)?;

    let path = t.write(JOURNAL, &original)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
    assert!(acknowledge_expired_shutdown(&path, &expected).is_err());
    assert_eq!(fs::read(path)?, original);
    assert!(!t.0.join(BACKUP).exists());
    Ok(())
}

#[test]
fn acknowledgement_respects_the_owner_lock_and_recovers_from_a_failed_save() -> Result<()> {
    let t = support::Directory::new()?;
    let path = t.config(JOURNAL, &journal(chrono::Utc::now().timestamp() - 900))?;
    let original = fs::read(&path)?;
    let expected = digest(&original);
    let bundle = Bundle::load(&t.config("home.json", &config())?)?.expect("bundle");
    let owner = bundle.open_devices(None)?;
    let result = acknowledge_expired_shutdown(&path, &expected).expect_err("owner holds lock");
    assert!(
        result
            .to_string()
            .contains("owns this device configuration")
    );
    assert_eq!(fs::read(&path)?, original);
    assert!(!t.0.join(BACKUP).exists());
    drop(owner);

    let backup = t.write(BACKUP, b"earlier backup")?;
    let result = acknowledge_expired_shutdown(&path, &expected).expect_err("different backup");
    assert!(result.to_string().contains("belongs to a different record"));
    assert_eq!(fs::read(&backup)?, b"earlier backup");
    assert_eq!(fs::read(&path)?, original);
    fs::remove_file(&backup)?;

    let pending = t.write(
        &format!("{JOURNAL}.tmp-{}", std::process::id()),
        b"blocks creation of the atomic write",
    )?;
    let result = acknowledge_expired_shutdown(&path, &expected).expect_err("save failed");
    assert!(result.to_string().contains("could not be durably saved"));
    assert_eq!(fs::read(&path)?, original);
    assert_eq!(fs::read(&backup)?, original);
    fs::remove_file(pending)?;

    acknowledge_expired_shutdown(&path, &expected)?;
    assert_eq!(fs::read(&backup)?, original);
    assert!(serde_json::from_slice::<Value>(&fs::read(path)?)?["shutdown_accepted"].is_null());
    Ok(())
}
