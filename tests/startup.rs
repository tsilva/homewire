use homewire::{Result, bundle::Bundle, entity, routine};
use serde_json::{Value, json};
#[path = "support/mod.rs"]
#[allow(dead_code)]
mod support;
#[path = "support/tapo.rs"]
mod tapo;

fn fixture() -> Value {
    let plugs=["sample_load","excluded_load","pc_supply","display_supply"].into_iter().enumerate()
        .map(|(i,name)|json!({"name":name,"model":"P100","host":format!("192.0.2.{}",30+i),"device_id":format!("synthetic{i}"),"auth_hash":"22".repeat(32)})).collect::<Vec<_>>();
    json!({"version":1,"adapters":{
        "plugs":{"plugs":plugs},
        "lights":{"lights":[{"name":"sample_light","model":"L430C","host":"192.0.2.20","device_id":"syntheticlight","auth_hash":"22".repeat(32)}]},
        "meaco":{"device_id":"synthetichumidity","host":"192.0.2.1","local_key":"0123456789abcdef","protocol_version":"3.3"},
        "computer":{"name":"workstation","address":"192.0.2.50:39817","server_public_key":"22".repeat(32),"signing_key":"11".repeat(32),"mac":"02:00:00:00:00:50","wake_address":"192.0.2.255:9"},
        "tcl":{"host":"192.0.2.40","model":"Smart TV","server_cert_sha256":"22".repeat(32),"client_cert":"cert.pem","client_key":"key.pem"}},
        "routines":{"computer":{"plug":"pc_supply","startup_seconds":5,"ready_seconds":120,"shutdown_policy":"leave_on"},
            "tv":{"target":"tcl","plug":"display_supply","startup_seconds":5,"ready_seconds":120},
            "wake_up":{"excluded_entities":["switch.excluded_load"],"steps":[
                {"action":"routine","name":"tv_on"},{"action":"routine","name":"computer_on"},
                {"action":"power_on","entity":"switch.sample_load"},
                {"action":"power_on","entity":"light.sample_light"},
                {"action":"power_on","entity":"dehumidifier.meaco"}]}}})
}

#[test]
fn explicit_tv_supply_restores_only_the_relay_and_preserves_external_ownership() -> Result<()> {
    use std::net::{TcpListener, UdpSocket};
    for already_on in [false, true] {
        let temp = support::Directory::new()?;
        temp.certs()?;
        let tv = TcpListener::bind("127.0.0.1:0")?;
        tv.set_nonblocking(true)?;
        let wake = UdpSocket::bind("127.0.0.1:0")?;
        wake.set_nonblocking(true)?;
        let methods = if already_on {
            vec!["get_device_info"]
        } else {
            vec!["get_device_info", "set_device_info", "get_device_info"]
        };
        let (relay, worker) = tapo::mock_sessions(
            vec![(methods, None)],
            json!({"model":"P100","device_id":"synthetic3","device_on":already_on}),
            None,
        )?;
        let mut config = fixture();
        config["adapters"]["tcl"]["connect"] = json!(tv.local_addr()?);
        config["adapters"]["tcl"]["wake"] =
            json!({"mac":"02:00:00:00:00:40","wake_address":wake.local_addr()?});
        config["adapters"]["plugs"]["settle_seconds"] = json!(0);
        config["adapters"]["plugs"]["timeout_seconds"] = json!(1);
        config["adapters"]["plugs"]["plugs"][3]["host"] = json!("192.0.2.20");
        config["adapters"]["plugs"]["plugs"][3]["connect"] = json!(relay);
        config["adapters"]["plugs"]["plugs"][3]["auth_hash"] = json!("00".repeat(32));
        config["routines"]["wake_up"] = json!({"excluded_entities":["media_player.tcl"],
            "steps":[{"action":"power_on","entity":"switch.display_supply"}]});
        let path = temp.config("home.json", &config)?;
        let mut devices = Bundle::load(&path)?.expect("bundle").open_devices(None)?;
        for (tool, args) in [
            (
                "switch_set",
                json!({"entity":"switch.display_supply","power":true}),
            ),
            (
                "media_power",
                json!({"entity":"media_player.tcl","power":true}),
            ),
        ] {
            assert!(
                entity::call(&mut devices, tool, &args)
                    .expect_err("external TV/supply controls retain routine ownership")
                    .to_string()
                    .contains("owned")
            );
        }
        let result = entity::call(&mut devices, "routine_run", &json!({"routine":"wake_up"}))?;
        assert_eq!(result["result"]["completed"], true);
        let requests = worker.join().expect("relay fixture")?;
        let writes = requests
            .iter()
            .filter(|r| r["method"] == "set_device_info")
            .collect::<Vec<_>>();
        assert_eq!(writes.len(), usize::from(!already_on));
        if let Some(write) = writes.first() {
            assert_eq!(write["params"], json!({"device_on":true}));
        }
        assert_eq!(
            tv.accept().expect_err("no TV connection").kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(
            wake.recv(&mut [0; 128])
                .expect_err("no TV wake packet")
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    Ok(())
}

#[test]
fn tv_supply_still_obeys_exclusions_and_cannot_duplicate_a_tv_child() -> Result<()> {
    for case in ["excluded_supply", "duplicate_supply", "tv_child"] {
        let temp = support::Directory::new()?;
        temp.certs()?;
        let mut config = fixture();
        config["routines"]["wake_up"] = json!({"excluded_entities":["media_player.tcl"],
            "steps":[{"action":"power_on","entity":"switch.display_supply"}]});
        match case {
            "excluded_supply" => {
                config["routines"]["wake_up"]["excluded_entities"] =
                    json!(["switch.display_supply"])
            }
            "duplicate_supply" => config["routines"]["wake_up"]["steps"]
                .as_array_mut()
                .expect("steps")
                .push(json!({"action":"power_on","entity":"switch.display_supply"})),
            _ => config["routines"]["wake_up"]["steps"]
                .as_array_mut()
                .expect("steps")
                .push(json!({"action":"routine","name":"tv_on"})),
        }
        let path = temp.config("home.json", &config)?;
        assert!(
            Bundle::load(&path)?
                .expect("bundle")
                .open_devices(None)
                .is_err()
        );
    }
    Ok(())
}
#[test]
fn startup_plan_is_offline_excludes_the_protected_load_and_rejects_options() -> Result<()> {
    let t = support::Directory::new()?;
    t.certs()?;
    let config = fixture();
    let path = t.config("home.json", &config)?;
    let bundle = Bundle::load(&path)?.expect("bundle");
    let mut devices = bundle.open_devices(None)?;
    let list = entity::call(&mut devices, "routine_list", &json!({}))?;
    assert!(
        list["routines"]
            .as_array()
            .expect("routines")
            .iter()
            .any(|r| r["routine"] == "wake_up")
    );
    let reply = entity::call(&mut devices, "routine_plan", &json!({"routine":"wake_up"}))?;
    assert_eq!(
        reply["result"]["steps"],
        config["routines"]["wake_up"]["steps"]
    );
    assert_eq!(
        reply["result"]["excluded_entities"],
        json!(["switch.excluded_load"])
    );
    assert_eq!(reply["result"]["live_state_checked"], false);
    assert_eq!(reply["result"]["preserve_other_settings"], true);
    assert_eq!(reply["result"]["execution"], "concurrent_best_effort");
    for key in ["include_pc", "include_kitchen", "all"] {
        for tool in ["routine_plan", "routine_run"] {
            assert!(
                routine::call(&mut devices, tool, &json!({"routine":"wake_up",key:true})).is_err()
            );
        }
    }
    let denied=homewire::mcp::handle_capabilities(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"routine_run","arguments":{"routine":"wake_up"}}}),devices.selection(),false,|_,_|panic!("Control must not dispatch")).expect("reply");
    assert_eq!(denied["result"]["isError"], true);
    Ok(())
}
#[test]
fn exclusions_protect_physical_aliases_and_child_routine_outlets() -> Result<()> {
    for id in [
        "switch.sample_load",
        "switch.pc_supply",
        "switch.workstation",
        "switch.display_supply",
        "media_player.tcl",
    ] {
        let t = support::Directory::new()?;
        t.certs()?;
        let mut config = fixture();
        config["routines"]["wake_up"]["excluded_entities"] = json!([id]);
        let path = t.config("home.json", &config)?;
        let bundle = Bundle::load(&path)?.expect("bundle");
        let failure = bundle
            .open_devices(None)
            .err()
            .expect("Excluded device cannot be powered by any route");
        assert!(failure.to_string().contains("excluded physical device"));
    }
    Ok(())
}
#[test]
fn unknown_duplicate_owned_and_non_power_targets_fail_before_io() -> Result<()> {
    for step in [
        json!({"action":"power_on","entity":"switch.missing"}),
        json!({"action":"power_on","entity":"sensor.meaco_humidity"}),
        json!({"action":"power_on","entity":"switch.pc_supply"}),
        json!({"action":"power_on","entity":"media_player.tcl"}),
        json!({"action":"power_on","entity":"switch.sample_load"}),
        json!({"action":"routine","name":"tv_on"}),
        json!({"action":"routine","name":"sleep"}),
        json!({"action":"routine","name":"computer_off"}),
    ] {
        let t = support::Directory::new()?;
        t.certs()?;
        let mut config = fixture();
        config["routines"]["wake_up"]["steps"]
            .as_array_mut()
            .expect("steps")
            .push(step);
        let path = t.config("home.json", &config)?;
        assert!(
            Bundle::load(&path)?
                .expect("bundle")
                .open_devices(None)
                .is_err()
        );
    }
    Ok(())
}
#[test]
fn explicit_lists_are_bounded_and_exclusions_are_required() -> Result<()> {
    for exclusions in [
        json!([]),
        json!(["switch.missing"]),
        json!(["switch.excluded_load", "switch.excluded_load"]),
    ] {
        let t = support::Directory::new()?;
        t.certs()?;
        let mut config = fixture();
        config["routines"]["wake_up"]["excluded_entities"] = exclusions;
        let path = t.config("home.json", &config)?;
        assert!(
            Bundle::load(&path)?
                .expect("bundle")
                .open_devices(None)
                .is_err()
        );
    }
    let t = support::Directory::new()?;
    t.certs()?;
    let mut config = fixture();
    config["routines"]["wake_up"]["steps"] = json!(vec![
        json!({"action":"power_on","entity":"switch.sample_load"});
        17
    ]);
    let path = t.config("home.json", &config)?;
    assert!(
        Bundle::load(&path)?
            .expect("bundle")
            .open_devices(None)
            .is_err()
    );
    Ok(())
}

#[test]
fn daytime_startup_is_offline_and_enforces_preset_exclusions_and_duplicates() -> Result<()> {
    for case in [
        "valid",
        "missing",
        "purify",
        "sleep",
        "excluded",
        "duplicate",
    ] {
        let t = support::Directory::new()?;
        t.certs()?;
        let mut config = fixture();
        config["routines"]["meaco"] = json!({"day":{"mode":"manual","sleep":false}});
        config["routines"]["wake_up"]["steps"] = json!([{"action":"routine","name":"meaco_day"}]);
        match case {
            "missing" => {
                config["routines"]
                    .as_object_mut()
                    .expect("routines")
                    .remove("meaco");
            }
            "purify" => config["routines"]["meaco"]["day"]["mode"] = json!("purify"),
            "sleep" => config["routines"]["meaco"]["day"]["sleep"] = json!(true),
            "excluded" => {
                config["routines"]["wake_up"]["excluded_entities"] = json!(["dehumidifier.meaco"])
            }
            "duplicate" => config["routines"]["wake_up"]["steps"]
                .as_array_mut()
                .expect("fixture")
                .push(json!({"action":"power_on","entity":"dehumidifier.meaco"})),
            _ => (),
        }
        let path = t.config("home.json", &config)?;
        let devices = Bundle::load(&path)?.expect("bundle").open_devices(None);
        if case == "valid" {
            let reply =
                routine::call(&mut devices?, "routine_plan", &json!({"routine":"wake_up"}))?;
            assert_eq!(reply["result"]["power_only"], false);
            assert_eq!(reply["result"]["live_state_checked"], false);
            assert_eq!(
                reply["result"]["steps"],
                config["routines"]["wake_up"]["steps"]
            );
        } else {
            assert!(devices.is_err(), "{case} should fail before device I/O");
        }
    }
    Ok(())
}

#[test]
fn wake_up_keeps_excluded_printers_and_their_supplies_out_of_startup() -> Result<()> {
    let t = support::Directory::new()?;
    t.certs()?;
    let mut config = fixture();
    config["adapters"]["printers"] = json!({"printers":[
        {"name":"sample_a","host":"192.0.2.10"},
        {"name":"sample_b","host":"192.0.2.11"}
    ]});
    config["adapters"]["brother"] = json!({"name":"sample_a_counters","host":"192.0.2.10"});
    let protected = [
        "printer.sample_a",
        "printer.sample_b",
        "printer.sample_a_counters",
        "switch.sample_load",
        "switch.excluded_load",
    ];
    config["routines"]["wake_up"]["excluded_entities"] = json!(protected);
    config["routines"]["wake_up"]["steps"]
        .as_array_mut()
        .expect("steps")
        .retain(|step| step["entity"] != "switch.sample_load");
    let path = t.config("home.json", &config)?;
    {
        let mut devices = Bundle::load(&path)?.expect("bundle").open_devices(None)?;
        let plan = routine::call(&mut devices, "routine_plan", &json!({"routine":"wake_up"}))?;
        assert_eq!(plan["result"]["live_state_checked"], false);
        assert_eq!(plan["result"]["excluded_entities"], json!(protected));
        assert_eq!(
            plan["result"]["steps"],
            config["routines"]["wake_up"]["steps"]
        );
        assert!(
            plan["result"]["steps"]
                .as_array()
                .expect("steps")
                .iter()
                .all(|step| !protected.iter().any(|id| step["entity"] == *id))
        );
    }
    for target in protected {
        let mut invalid = config.clone();
        invalid["routines"]["wake_up"]["steps"]
            .as_array_mut()
            .expect("steps")
            .push(json!({"action":"power_on","entity":target}));
        let bad = t.config("invalid.json", &invalid)?;
        let result = Bundle::load(&bad)?.expect("bundle").open_devices(None);
        assert!(
            result.is_err(),
            "Printer or excluded supply must fail before device I/O"
        );
    }
    Ok(())
}
