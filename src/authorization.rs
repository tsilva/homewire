//! Optional immutable resource policy for delegated MCP. Native schedules and
//! owner administration retain their own authority. This is not a sandbox for
//! a compromised device owner. Policy is loaded once per daemon generation.
use crate::{Result, device::Devices, entity, error};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

pub const VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub resources: BTreeSet<String>,
    #[serde(default)]
    pub effects: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub version: u32,
    pub minimum_runtime_version: u32,
    pub tools: BTreeMap<String, Grant>,
}

#[derive(Clone, Default)]
pub enum AgentPolicy {
    /// Compatibility for installations that have not selected resource policy.
    #[default]
    Legacy,
    Enforced(Arc<Policy>),
    Closed,
}

#[derive(Clone, Copy)]
enum Class {
    Entity,
    Status,
    EntityList,
    Group,
    GroupList,
    Routine,
    RoutineList,
    Wake,
    WakeList,
    History,
    HistoryList,
    Service(&'static str),
}

fn class(name: &str) -> Option<Class> {
    Some(match name {
        "entity_list" => Class::EntityList,
        "entity_status" => Class::Status,
        "dehumidifier_set"
        | "media_play"
        | "media_command"
        | "light_set"
        | "switch_set"
        | "media_power"
        | "remote_key"
        | "media_screen_status"
        | "media_screenshot"
        | "media_navigate"
        | "remote_hold"
        | "media_voice"
        | "media_activity"
        | "media_launch"
        | "media_text"
        | "entity_options" => Class::Entity,
        "group_list" => Class::GroupList,
        "group_plan" | "group_set" => Class::Group,
        "routine_list" => Class::RoutineList,
        "routine_plan" | "routine_run" => Class::Routine,
        "wake_list" => Class::WakeList,
        "wake_on_lan" => Class::Wake,
        "history_series" => Class::HistoryList,
        "history_query" => Class::History,
        "radio_search" => Class::Service("radio"),
        "tts_media" => Class::Service("speech"),
        "shopping_list" | "shopping_update" => Class::Service("shopping"),
        "weather_status" => Class::Service("weather"),
        "alert_list" => Class::Service("alerts"),
        _ => return None,
    })
}

impl Policy {
    /// Explicit offline review scaffold. It grants only the supplied existing
    /// tool selection and snapshots complete current composite closures. The
    /// wrapper is deliberately not a loadable policy file.
    pub fn candidate(devices: &mut Devices, selected: &[String]) -> Result<Value> {
        let entity_ids = || {
            entity::list(devices)["entities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["entity"].as_str().map(str::to_owned))
                .collect::<BTreeSet<_>>()
        };
        let entities = entity_ids();
        let available = entity::tools(devices.selection())
            .map(|t| t.name)
            .collect::<BTreeSet<_>>();
        let mut tools = BTreeMap::new();
        for name in selected {
            if !available.contains(name.as_str()) {
                return Err(error("Candidate contains an unavailable tool"));
            }
            let kind =
                class(name).ok_or_else(|| error("Candidate contains an unclassified tool"))?;
            let mut grant = Grant {
                resources: BTreeSet::new(),
                effects: BTreeMap::new(),
            };
            match kind {
                Class::Entity | Class::Status | Class::EntityList => {
                    grant.resources = entities.clone()
                }
                Class::Group | Class::GroupList => {
                    for id in devices.groups.0.keys().map(|name| format!("group.{name}")) {
                        grant.effects.insert(
                            id.clone(),
                            group_effects(devices, &id)?.into_iter().collect(),
                        );
                        grant.resources.insert(id);
                    }
                }
                Class::Routine | Class::RoutineList => {
                    let rows =
                        crate::routine::call(devices, "routine_list", &serde_json::json!({}))?;
                    for row in rows["routines"].as_array().into_iter().flatten() {
                        let id = row["routine"]
                            .as_str()
                            .ok_or_else(|| error("Missing routine identity"))?;
                        grant.effects.insert(
                            id.to_owned(),
                            crate::routine::effects(devices, id, true, true)?
                                .into_iter()
                                .collect(),
                        );
                        grant.resources.insert(id.to_owned());
                    }
                }
                Class::Wake | Class::WakeList => devices.wake_targets(&mut |target| {
                    grant.resources.insert(target.id());
                }),
                Class::History | Class::HistoryList => {
                    let rows = entity::call(devices, "history_series", &serde_json::json!({}))?;
                    grant.resources = rows["entities"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id.as_str().map(str::to_owned))
                        .collect();
                }
                Class::Service(service) => {
                    grant.resources.insert(format!("service:{service}"));
                }
            }
            tools.insert(name.clone(), grant);
        }
        let policy = Self {
            version: VERSION,
            minimum_runtime_version: VERSION,
            tools,
        };
        Self::parse(&serde_json::to_vec(&policy)?)?;
        Ok(serde_json::json!({"deployable":false,"review_required":true,"policy":policy}))
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > 1024 * 1024 {
            return Err(error("Resource policy exceeds 1 MiB"));
        }
        let policy: Self =
            serde_json::from_slice(bytes).map_err(|_| error("Invalid resource policy"))?;
        if policy.version != VERSION
            || policy.minimum_runtime_version != VERSION
            || policy.tools.len() > 64
        {
            return Err(error("Unsupported resource policy version or tool count"));
        }
        for (name, grant) in &policy.tools {
            if class(name).is_none()
                || grant.resources.len() > 4096
                || grant.effects.len() > 128
                || grant
                    .resources
                    .iter()
                    .chain(grant.effects.keys())
                    .any(|id| !valid_id(id))
                || grant
                    .effects
                    .values()
                    .any(|effects| effects.len() > 1024 || effects.iter().any(|id| !valid_id(id)))
                || grant.effects.keys().any(|id| !grant.resources.contains(id))
            {
                return Err(error("Invalid or unclassified resource grant"));
            }
        }
        Ok(policy)
    }

    fn load(path: &Path) -> Result<Self> {
        use std::{
            fs::{self, OpenOptions},
            io::Read,
            os::unix::fs::{MetadataExt, OpenOptionsExt},
        };
        if !path.is_absolute()
            || path.components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
        {
            return Err(error(
                "Policy requires an absolute, normalized trusted path",
            ));
        }
        for parent in path.ancestors() {
            let m = fs::symlink_metadata(parent)?;
            let platform_data =
                cfg!(target_os = "android") && parent == Path::new("/data") && m.uid() == 1000;
            let writable = if platform_data && m.gid() == 1000 {
                m.mode() & 0o002 != 0
            } else {
                m.mode() & 0o022 != 0
            };
            if m.file_type().is_symlink() || (m.uid() != 0 && !platform_data) || writable {
                return Err(error(
                    "Policy and its complete parent path must be immutable to services",
                ));
            }
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const NOFOLLOW: i32 = 0x20000;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const NOFOLLOW: i32 = 0x100;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(NOFOLLOW)
            .open(path)?;
        let m = file.metadata()?;
        if !m.is_file() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(error("Policy must be a trusted regular file"));
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }

    fn composite(
        &self,
        devices: &Devices,
        grant: &Grant,
        id: &str,
        routine: bool,
        args: &Value,
    ) -> Result<()> {
        permitted(grant, id)?;
        let actual = if routine {
            crate::routine::effects(
                devices,
                id,
                args["include_pc"].as_bool().unwrap_or(false),
                args["include_kitchen"].as_bool().unwrap_or(false),
            )?
        } else {
            group_effects(devices, id)?
        };
        let envelope = grant
            .effects
            .get(id)
            .ok_or_else(|| error("Composite has no reviewed effect envelope"))?;
        if actual.iter().any(|effect| !envelope.contains(effect)) {
            return Err(error("Composite resource effect denied"));
        }
        Ok(())
    }

    fn call(&self, devices: &mut Devices, name: &str, args: &Value) -> Result<Value> {
        // Validate the production tool's schema before authorization, and retain
        // the original dispatcher for all existing safety/ownership guards.
        entity::tools(devices.selection())
            .find(|t| t.name == name)
            .ok_or_else(|| error("Unknown capability tool"))?
            .input
            .validate(args)?;
        let grant = self
            .tools
            .get(name)
            .ok_or_else(|| error("Delegated tool denied"))?;
        match class(name).ok_or_else(|| error("Unclassified delegated tool"))? {
            Class::Entity => permitted(
                grant,
                &entity::resolve(devices, argument(args, "entity")?)?.id(),
            )?,
            Class::Status => {
                for id in args["entities"]
                    .as_array()
                    .ok_or_else(|| error("Expected entity batch"))?
                {
                    permitted(
                        grant,
                        &entity::resolve(
                            devices,
                            id.as_str().ok_or_else(|| error("Expected entity"))?,
                        )?
                        .id(),
                    )?;
                }
            }
            Class::EntityList => {
                return Ok(entity::discover_permitted(devices, args, |id| {
                    grant.resources.contains(id)
                }));
            }
            Class::Group => {
                self.composite(devices, grant, argument(args, "group")?, false, args)?
            }
            Class::Routine => {
                self.composite(devices, grant, argument(args, "routine")?, true, args)?
            }
            Class::Wake => permitted(grant, argument(args, "device")?)?,
            Class::History => permitted(grant, argument(args, "entity")?)?,
            Class::Service(service) => permitted(grant, &format!("service:{service}"))?,
            Class::GroupList | Class::RoutineList | Class::WakeList | Class::HistoryList => {
                // These owner methods are configuration/in-memory discovery only.
                let mut result = entity::call(devices, name, args)?;
                let (field, key) = match class(name) {
                    Some(Class::GroupList) => ("groups", "group"),
                    Some(Class::RoutineList) => ("routines", "routine"),
                    Some(Class::WakeList) => ("devices", "device"),
                    _ => ("entities", ""),
                };
                if let Some(items) = result[field].as_array_mut() {
                    items.retain(|row| {
                        let Some(id) = (if key.is_empty() {
                            row.as_str()
                        } else {
                            row[key].as_str()
                        }) else {
                            return false;
                        };
                        if !grant.resources.contains(id) {
                            return false;
                        }
                        if field == "groups" || field == "routines" {
                            return self
                                .composite(
                                    devices,
                                    grant,
                                    id,
                                    field == "routines",
                                    &serde_json::json!({"include_pc":true,"include_kitchen":true}),
                                )
                                .is_ok();
                        }
                        true
                    });
                }
                return Ok(result);
            }
        }
        entity::call(devices, name, args)
    }
}

impl AgentPolicy {
    /// A required file cannot silently become legacy authority. Keep the owner
    /// running when it is unavailable; close only delegated tools.
    pub fn required(path: &Path) -> Self {
        match Policy::load(path) {
            Ok(policy) => Self::Enforced(Arc::new(policy)),
            Err(_) => {
                eprintln!(
                    "Delegated tools disabled: required immutable resource policy unavailable or unsupported"
                );
                Self::Closed
            }
        }
    }
    pub fn advertises(&self, name: &str) -> bool {
        match self {
            Self::Legacy => true,
            Self::Enforced(p) => p.tools.contains_key(name),
            Self::Closed => false,
        }
    }
    pub fn call(&self, devices: &mut Devices, name: &str, args: &Value) -> Result<Value> {
        match self {
            Self::Legacy => entity::call(devices, name, args),
            Self::Enforced(p) => p.call(devices, name, args),
            Self::Closed => Err(error("Delegated resource policy unavailable")),
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 192
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}
fn permitted(grant: &Grant, id: &str) -> Result<()> {
    if grant.resources.contains(id) {
        Ok(())
    } else {
        Err(error("Delegated resource denied"))
    }
}
fn argument<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .ok_or_else(|| error("Expected resource identity"))
}
pub(crate) fn entity_effect(devices: &Devices, id: &str) -> Result<String> {
    Ok(format!("entity:{}", entity::resolve(devices, id)?.id()))
}
pub(crate) fn group_effects(devices: &Devices, id: &str) -> Result<Vec<String>> {
    let mut effects = vec![format!("group:{id}")];
    for (member, _) in devices.groups.targets(devices, id)? {
        effects.push(entity_effect(devices, member)?);
    }
    Ok(effects)
}
