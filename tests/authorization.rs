use homewire::{
    Result,
    authorization::{AgentPolicy, Policy},
    bundle::Bundle,
    entity,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpListener,
    os::unix::net::UnixStream,
    sync::Arc,
};
#[path = "support/mod.rs"]
#[allow(dead_code)]
mod support;

fn fixture(host: &str) -> Value {
    json!({"version":1,"adapters":{"lights":{"settle_seconds":0,"lights":[
        {"name":"alpha","host":host,"device_id":"SYNTHETICALPHA","auth_hash":"00".repeat(32)},
        {"name":"beta","host":host,"device_id":"SYNTHETICBETA","auth_hash":"00".repeat(32)},
        {"name":"gamma","host":host,"device_id":"SYNTHETICGAMMA","auth_hash":"00".repeat(32)}]}},
        "groups":{"lamps":{"members":["light.alpha"]}},
        "routines":{"sleep":{"steps":[{"action":"group","group":"group.lamps"}]}}})
}
fn policy(tools: Value) -> AgentPolicy {
    AgentPolicy::Enforced(Arc::new(
        Policy::parse(
            &serde_json::to_vec(&json!({"version":1,"minimum_runtime_version":1,"tools":tools}))
                .expect("fixture"),
        )
        .expect("fixture"),
    ))
}

#[test]
fn mixed_status_and_unknown_targets_are_denied_before_any_device_io() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let temp = support::Directory::new()?;
    let mut config = fixture("127.0.0.1");
    for row in config["adapters"]["lights"]["lights"]
        .as_array_mut()
        .expect("fixture")
    {
        row["connect"] = json!(listener.local_addr()?.to_string());
    }
    let path = temp.config("home.json", &config)?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let guard = policy(
        json!({"entity_status":{"resources":["light.alpha"]},"light_set":{"resources":["light.alpha"]}}),
    );
    assert!(
        guard
            .call(
                &mut devices,
                "entity_status",
                &json!({"entities":["light.alpha","light.beta"]})
            )
            .is_err()
    );
    assert!(
        guard
            .call(
                &mut devices,
                "light_set",
                &json!({"entity":"light.beta","settings":{"power":true}})
            )
            .is_err()
    );
    assert!(
        guard
            .call(
                &mut devices,
                "light_set",
                &json!({"entity":"light.new_device","settings":{"power":true}})
            )
            .is_err()
    );
    assert!(
        guard
            .call(
                &mut devices,
                "entity_configure",
                &json!({"entity":"light.alpha","settings":{}})
            )
            .is_err()
    );
    assert_eq!(
        listener.accept().expect_err("no connection").kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn discovery_filters_before_pagination_including_device_and_details() -> Result<()> {
    let temp = support::Directory::new()?;
    let path = temp.config("home.json", &fixture("192.0.2.11"))?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let guard = policy(json!({"entity_list":{"resources":["light.beta"]}}));
    for details in [false, true] {
        let result = guard.call(
            &mut devices,
            "entity_list",
            &json!({"offset":0,"limit":1,"details":details,"domain":"light"}),
        )?;
        assert_eq!(result["total"], 1);
        assert_eq!(result["entities"][0]["entity"], "light.beta");
        assert!(result["next_offset"].is_null());
        assert_eq!(
            guard.call(
                &mut devices,
                "entity_list",
                &json!({"device":"bulbs.alpha","details":details})
            )?["total"],
            0
        );
        assert!(
            guard.call(&mut devices, "entity_list", &json!({"offset":1}))?["entities"]
                .as_array()
                .expect("entities")
                .is_empty()
        );
    }
    Ok(())
}

#[test]
fn changed_group_and_nested_routine_effects_fail_as_a_whole() -> Result<()> {
    let temp = support::Directory::new()?;
    let path = temp.config("home.json", &fixture("192.0.2.11"))?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let guard = policy(json!({
        "group_plan":{"resources":["group.lamps"],"effects":{"group.lamps":["group:group.lamps","entity:light.alpha"]}},
        "group_set":{"resources":["group.lamps"],"effects":{"group.lamps":["group:group.lamps","entity:light.alpha"]}},
        "routine_plan":{"resources":["sleep"],"effects":{"sleep":["group:group.lamps","entity:light.alpha"]}},
        "routine_run":{"resources":["sleep"],"effects":{"sleep":["group:group.lamps","entity:light.alpha"]}}
    }));
    assert_eq!(
        guard.call(
            &mut devices,
            "group_plan",
            &json!({"group":"group.lamps","power":false})
        )?["live_state_checked"],
        false
    );
    guard.call(&mut devices, "routine_plan", &json!({"routine":"sleep"}))?;
    devices
        .groups
        .0
        .get_mut("lamps")
        .expect("group")
        .members
        .push("light.beta".into());
    for tool in ["group_plan", "group_set"] {
        assert!(
            guard
                .call(
                    &mut devices,
                    tool,
                    &json!({"group":"group.lamps","power":true})
                )
                .is_err()
        );
    }
    for tool in ["routine_plan", "routine_run"] {
        assert!(
            guard
                .call(&mut devices, tool, &json!({"routine":"sleep"}))
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn optional_branches_and_existing_routine_schemas_are_preserved() -> Result<()> {
    let wake = std::net::UdpSocket::bind("127.0.0.1:0")?;
    wake.set_nonblocking(true)?;
    let temp = support::Directory::new()?;
    let mut value = fixture("192.0.2.11");
    value["adapters"]["plugs"] = json!({"plugs":[{"name":"pc_supply","model":"P100","host":"192.0.2.12","device_id":"SYNTHETICOUTLET","auth_hash":"00".repeat(32)}]});
    value["adapters"]["computer"] = json!({"name":"workstation","address":"192.0.2.50:39817","server_public_key":"22".repeat(32),"signing_key":"11".repeat(32),"mac":"02:00:00:00:00:01","wake_address":"192.0.2.255:9"});
    value["adapters"]["computer"]["wake_address"] = json!(wake.local_addr()?.to_string());
    value["routines"]["computer"] = json!({"plug":"pc_supply","startup_seconds":2,"ready_seconds":2,"shutdown_policy":"leave_on"});
    value["routines"]["leave_house"] = json!({"steps":[{"action":"light","entity":"light.alpha"}],"optional_pc":[{"action":"routine","name":"computer_off"}],"optional_kitchen":[{"action":"light","entity":"light.beta"}]});
    let path = temp.config("home.json", &value)?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let candidate =
        Policy::candidate(&mut devices, &["routine_plan".into(), "wake_on_lan".into()])?;
    assert_eq!(candidate["deployable"], false);
    let guard = AgentPolicy::Enforced(Arc::new(Policy::parse(&serde_json::to_vec(
        &candidate["policy"],
    )?)?));
    let denied = guard
        .call(
            &mut devices,
            "wake_on_lan",
            &json!({"device":"computer.workstation"}),
        )
        .expect_err("routine-owned wake requires maintenance");
    assert!(denied.to_string().contains("routine") || denied.to_string().contains("maintenance"));
    assert_eq!(
        wake.recv(&mut [0; 128]).expect_err("no wake packet").kind(),
        std::io::ErrorKind::WouldBlock
    );
    for pc in [false, true] {
        for kitchen in [false, true] {
            guard.call(
                &mut devices,
                "routine_plan",
                &json!({"routine":"leave_house","include_pc":pc,"include_kitchen":kitchen}),
            )?;
        }
    }
    assert!(
        guard
            .call(
                &mut devices,
                "routine_plan",
                &json!({"routine":"sleep","include_pc":true})
            )
            .is_err()
    );
    assert!(
        guard
            .call(
                &mut devices,
                "routine_plan",
                &json!({"routine":"wake_up","include_pc":true})
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn unsupported_policy_cannot_downgrade_and_closed_policy_keeps_owner_discovery() -> Result<()> {
    for version in [0, 2] {
        assert!(
            Policy::parse(
                json!({"version":version,"minimum_runtime_version":1,"tools":{}})
                    .to_string()
                    .as_bytes()
            )
            .is_err()
        );
    }
    assert!(Policy::parse(br#"{"version":1,"minimum_runtime_version":2,"tools":{}}"#).is_err());
    assert!(Policy::parse(br#"{"version":1,"minimum_runtime_version":1,"tools":{"entity_configure":{"resources":["light.alpha"]}}}"#).is_err());
    let temp = support::Directory::new()?;
    let path = temp.config("home.json", &fixture("192.0.2.11"))?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let closed = AgentPolicy::required(std::path::Path::new("/nonexistent/example-policy.json"));
    assert!(!closed.advertises("routine_run"));
    assert!(
        closed
            .call(&mut devices, "entity_list", &json!({}))
            .is_err()
    );
    assert_eq!(
        entity::call(&mut devices, "entity_list", &json!({}))?["total"],
        3
    );
    let request = json!({"jsonrpc":"2.0","id":1,"method":"homewire/api","params":{"role":"agent","route":"/mcp","tools":["entity_list"],"data":{"jsonrpc":"2.0","id":2,"method":"tools/list"}}});
    let response =
        homewire::api::dispatch_protocol_scoped(devices.selection(), request, true, &closed)
            .expect("reply");
    assert!(
        response["result"]["result"]["tools"]
            .as_array()
            .expect("tools")
            .is_empty()
    );
    Ok(())
}

#[test]
fn forged_api_role_from_another_process_is_rejected_by_kernel_origin() -> Result<()> {
    let temp = support::Directory::new()?;
    let socket = temp.0.join("owner.sock");
    let server = homewire::ipc::Server::bind(&socket)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "forged_role_child", "--ignored"])
        .env("HOMEWIRE_TEST_IPC_PATH", &socket)
        .status()?;
    assert!(status.success());
    assert!(server.incoming.try_recv().is_err());
    Ok(())
}
#[test]
#[ignore = "helper subprocess for the kernel-origin test"]
fn forged_role_child() -> Result<()> {
    let mut stream =
        UnixStream::connect(std::env::var_os("HOMEWIRE_TEST_IPC_PATH").expect("parent fixture"))?;
    stream.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"homewire/api\",\"params\":{\"role\":\"dashboard\",\"route\":\"/api/call\"}}\n")?;
    let mut bytes = String::new();
    stream.read_to_string(&mut bytes)?;
    let reply: Value = serde_json::from_str(&bytes)?;
    assert!(
        reply["error"]["message"]
            .as_str()
            .expect("error")
            .contains("origin")
    );
    Ok(())
}

#[test]
fn internal_frontend_protocol_uses_the_same_scope_without_owner_queueing() -> Result<()> {
    let temp = support::Directory::new()?;
    let socket = temp.0.join("owner.sock");
    let guard = policy(json!({"entity_list":{"resources":["light.alpha"]}}));
    let server = homewire::ipc::Server::bind_with_protocol(&socket, move |request| {
        homewire::api::dispatch_protocol_scoped(
            homewire::device::Selection::ALL,
            request,
            true,
            &guard,
        )
    })?;
    let request = json!({"jsonrpc":"2.0","id":1,"method":"homewire/api","params":{"role":"agent","route":"/mcp","tools":["entity_list","light_set"],"data":{"jsonrpc":"2.0","id":2,"method":"tools/list"}}});
    let reply = homewire::ipc::request(&socket, &request.to_string())?.expect("reply");
    let tools = reply["result"]["result"]["tools"]
        .as_array()
        .expect("tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "entity_list");
    assert!(server.incoming.try_recv().is_err());
    Ok(())
}

#[test]
fn service_history_and_alias_permissions_use_production_dispatch() -> Result<()> {
    let temp = support::Directory::new()?;
    let mut value = fixture("192.0.2.11");
    value["adapters"]["meaco"] = json!({"device_id":"synthetichumidity","host":"192.0.2.1","local_key":"0123456789abcdef","protocol_version":"3.3"});
    value["services"] = json!({"speech":{},"shopping":{},"history":{"entities":["sensor.first","sensor.second"],"max_points":96}});
    let path = temp.config("home.json", &value)?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let guard = policy(json!({
        "entity_status":{"resources":["light.alpha"]},
        "tts_media":{"resources":["service:speech"]},
        "shopping_update":{"resources":["service:weather"]},
        "history_series":{"resources":["sensor.second"]},
        "history_query":{"resources":["sensor.second"]}
    }));
    assert!(
        guard
            .call(
                &mut devices,
                "entity_status",
                &json!({"entities":["humidifier.meaco"]})
            )
            .is_err()
    );
    let speech = guard.call(
        &mut devices,
        "tts_media",
        &json!({"text":"arbitrary fixture text"}),
    )?;
    assert!(
        speech["url"]
            .as_str()
            .expect("speech URL")
            .contains("arbitrary%20fixture%20text")
    );
    assert!(
        guard
            .call(
                &mut devices,
                "shopping_update",
                &json!({"action":"add","name":"fixture"})
            )
            .is_err()
    );
    assert!(!temp.0.join("shopping.state.json").exists());
    assert_eq!(
        guard.call(&mut devices, "history_series", &json!({}))?["entities"],
        json!(["sensor.second"])
    );
    assert!(
        guard
            .call(
                &mut devices,
                "history_query",
                &json!({"entity":"sensor.first"})
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn newly_disclosed_startup_exclusions_require_review_without_granting_control() -> Result<()> {
    let temp = support::Directory::new()?;
    let mut value = fixture("192.0.2.11");
    value["routines"]["wake_up"] = json!({"steps":[{"action":"power_on","entity":"light.alpha"}],"excluded_entities":["light.beta"]});
    let path = temp.config("home.json", &value)?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    let candidate =
        Policy::candidate(&mut devices, &["routine_plan".into(), "routine_run".into()])?;
    let effects = candidate["policy"]["tools"]["routine_plan"]["effects"]["wake_up"]
        .as_array()
        .expect("effects");
    assert!(effects.contains(&json!("metadata:light.beta")));
    assert!(!effects.contains(&json!("entity:light.beta")));
    let guard = AgentPolicy::Enforced(Arc::new(Policy::parse(&serde_json::to_vec(
        &candidate["policy"],
    )?)?));
    guard.call(&mut devices, "routine_plan", &json!({"routine":"wake_up"}))?;
    let changed = support::Directory::new()?;
    value["routines"]["wake_up"]["excluded_entities"] = json!(["light.gamma"]);
    let path = changed.config("home.json", &value)?;
    let mut devices = Bundle::load(&path)?.expect("fixture").open_devices(None)?;
    for tool in ["routine_plan", "routine_run"] {
        assert!(
            guard
                .call(&mut devices, tool, &json!({"routine":"wake_up"}))
                .is_err()
        );
    }
    Ok(())
}
