//! Recovery of a single accounting helper after a lost create acknowledgement.

use serde::Deserialize;
use std::collections::BTreeMap;

use super::{CONTROL_DEADLINE, DockerActBackend, engine_image, owned};

#[path = "helper_profile.rs"]
mod profile;
use profile::Profile;
pub(in crate::ci::engine) use profile::command_sha256;

pub(crate) struct Identity {
    pub name: String,
    pub(crate) nonce: String,
    image: String,
    ownership: BTreeMap<String, String>,
    profile: Profile,
}

impl Identity {
    pub async fn new() -> Result<Self, String> {
        let nonce = crate::ci::new_uuid()
            .await
            .map_err(|error| error.to_string())?;
        Ok(Self {
            name: format!("bosn-cache-measure-{nonce}"),
            nonce,
            image: engine_image(),
            ownership: BTreeMap::new(),
            profile: Profile::Measurement,
        })
    }

    fn label_key(&self) -> &str {
        self.profile.label_key()
    }

    pub fn label(&self) -> String {
        format!("{}={}", self.label_key(), self.nonce)
    }

    pub(crate) fn from_intent(
        intent: &bosn_registry::cache_helper::CacheHelperIntent,
    ) -> Result<Self, String> {
        intent.validate().map_err(|error| error.to_string())?;
        let profile = Profile::from_intent(intent)?;
        let labels = bosn_core::ResourceLabels::new(
            &intent.registry_id,
            bosn_core::ResourceKind::Container,
            profile.component(),
            &intent.nonce,
            bosn_core::Scope::Spec,
            "machine",
            &intent.created_at.to_string(),
            Some(bosn_core::Retention::Warm),
        )
        .map_err(|_| "cache helper ownership labels invalid".to_string())?;
        Ok(Self {
            name: intent.name(),
            nonce: intent.nonce.clone(),
            profile,
            image: intent.image.clone(),
            ownership: labels
                .to_map()
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        })
    }
    pub(crate) fn track(
        &mut self,
        owner: &str,
        volume: &str,
    ) -> Result<bosn_registry::cache_helper::CacheHelperIntent, String> {
        let intent = bosn_registry::cache_helper::CacheHelperIntent {
            registry_id: owner.into(),
            nonce: self.nonce.clone(),
            image: self.image.clone(),
            volume: volume.into(),
            created_at: crate::ci::lifecycle::now_seconds(),
            role: None,
        };
        *self = Self::from_intent(&intent)?;
        Ok(intent)
    }
    pub(crate) fn ownership_args(&self) -> Vec<String> {
        self.ownership
            .iter()
            .flat_map(|(key, value)| ["--label".into(), format!("{key}={value}")])
            .collect()
    }
    pub(crate) fn verify(&self, document: &str, volume: &str) -> Result<String, String> {
        if document.len() > 64 << 10 {
            return Err("helper inspection exceeds bound".into());
        }
        let rows: Vec<Helper> = serde_json::from_str(document)
            .map_err(|error| format!("helper inspection invalid: {error}"))?;
        let [row] = rows.as_slice() else {
            return Err("helper inspection did not return exactly one container".into());
        };
        if !valid_id(&row.id)
            || row.name != format!("/{}", self.name)
            || row.config.labels.get(self.label_key()) != Some(&self.nonce)
            || row.config.image != self.image
            || self
                .ownership
                .iter()
                .any(|(key, value)| row.config.labels.get(key) != Some(value))
            || !row.host_config.readonly_rootfs
            || row.host_config.network_mode != HelperNetworkMode::None
            || !self.profile.matches(row, volume)
        {
            return Err("helper identity or isolation does not match its create request".into());
        }
        Ok(row.id.clone())
    }
}

pub(crate) fn valid_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Helper {
    id: String,
    name: String,
    config: Config,
    host_config: HostConfig,
    mounts: Vec<Mount>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Config {
    image: String,
    labels: BTreeMap<String, String>,
    entrypoint: Option<Vec<String>>,
    #[serde(rename = "Cmd")]
    arguments: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
enum HelperNetworkMode {
    None,
    Other(String),
}
impl From<String> for HelperNetworkMode {
    fn from(value: String) -> Self {
        match value.as_str() {
            "none" => Self::None,
            _ => Self::Other(value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
enum RestartPolicyName {
    No,
    Other(String),
}
impl From<String> for RestartPolicyName {
    fn from(value: String) -> Self {
        match value.as_str() {
            "no" => Self::No,
            _ => Self::Other(value),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(from = "String")]
pub(super) enum MountKind {
    Volume,
    Bind,
    Tmpfs,
    Other(String),
}
impl From<String> for MountKind {
    fn from(value: String) -> Self {
        match value.as_str() {
            "volume" => Self::Volume,
            "bind" => Self::Bind,
            "tmpfs" => Self::Tmpfs,
            _ => Self::Other(value),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostConfig {
    readonly_rootfs: bool,
    privileged: bool,
    cap_drop: Option<Vec<String>>,
    network_mode: HelperNetworkMode,
    memory: Option<i64>,
    nano_cpus: Option<i64>,
    pids_limit: Option<i64>,
    cpu_shares: Option<i64>,
    tmpfs: Option<BTreeMap<String, String>>,
    init: Option<bool>,
    pid_mode: Option<String>,
    auto_remove: Option<bool>,
    restart_policy: Option<RestartPolicy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RestartPolicy {
    name: RestartPolicyName,
    maximum_retry_count: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    driver: Option<String>,
    #[serde(rename = "Type")]
    kind: MountKind,
    #[serde(default)]
    name: String,
    source: Option<String>,
    destination: String,
    #[serde(rename = "RW")]
    rw: bool,
}

impl DockerActBackend {
    pub(crate) async fn recover_measurement(
        &self,
        identity: &Identity,
        volume: &str,
        tracker: Option<&super::journal::Tracker<'_>>,
    ) -> Result<(), String> {
        let result = self
            .run(
                owned(&["container", "inspect", &identity.name]),
                CONTROL_DEADLINE,
            )
            .await
            .map_err(|error| format!("helper {} needs cleanup: {error}", identity.name))?;
        if !result.ok() {
            // Absence now cannot exclude a create still completing after a
            // deadline. Preserve the identity for a later reconciliation.
            return Err(format!(
                "helper {} needs cleanup or late-create reconciliation: {}",
                identity.name,
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
        let document = String::from_utf8_lossy(&result.stdout);
        let id = identity
            .verify(&document, volume)
            .map_err(|error| format!("helper {} needs cleanup: {error}", identity.name))?;
        if let Some(tracker) = tracker {
            tracker.register(&id).await?;
        }
        self.remove_measurement(&id).await?;
        if let Some(tracker) = tracker {
            tracker.finish(&id).await?;
        }
        Ok(())
    }

    pub(crate) async fn confirm_measurement_absent(&self, id: &str) -> Result<(), String> {
        let result = self
            .run(owned(&["container", "inspect", id]), CONTROL_DEADLINE)
            .await
            .map_err(|error| format!("measurement container {id} absence is unproven: {error}"))?;
        let detail = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
        if result.reports_missing()
            && (detail.contains("no such container:") || detail.contains("no such object:"))
        {
            return Ok(());
        }
        Err(format!(
            "measurement container {id} needs cleanup; absence is unproven"
        ))
    }
}

#[cfg(test)]
mod role_tests {
    use super::*;
    use bosn_registry::cache_helper::{CacheHelperIntent, CacheHelperRole};

    #[test]
    fn maintenance_recovery_requires_its_own_nonce_scope_and_writable_mount() {
        let mut intent = CacheHelperIntent {
            registry_id: "11111111-2222-4333-8444-555555555555".into(),
            nonce: "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee".into(),
            volume: "bosn-ci-cache-v1".into(),
            image: engine_image(),
            created_at: 1.0,
            role: Some(CacheHelperRole::MaintenanceV1),
        };
        let maintenance = Identity::from_intent(&intent).unwrap();
        let mut labels = maintenance.ownership.clone();
        labels.insert(maintenance.label_key().into(), maintenance.nonce.clone());
        let mut document = serde_json::json!({
            "Id": "1".repeat(64), "Name": format!("/{}", maintenance.name),
            "Config": {"Image": intent.image, "Labels": labels},
            "HostConfig": {"ReadonlyRootfs": true, "Privileged": false, "NetworkMode": "none"},
            "Mounts": [{"Type": "volume", "Name": intent.volume, "Destination": "/bosn/cache", "RW": true}]
        });
        let inspect = |value: &serde_json::Value| serde_json::to_string(&vec![value]).unwrap();
        assert!(
            maintenance
                .verify(&inspect(&document), &intent.volume)
                .is_ok()
        );
        intent.role = None;
        let measurement = Identity::from_intent(&intent).unwrap();
        assert!(
            measurement
                .verify(&inspect(&document), &intent.volume)
                .is_err()
        );
        document["Mounts"][0]["RW"] = false.into();
        assert!(
            maintenance
                .verify(&inspect(&document), &intent.volume)
                .is_err()
        );
        document["Mounts"][0]["RW"] = true.into();
        document["Mounts"][0]["Destination"] = "/cache".into();
        assert!(
            maintenance
                .verify(&inspect(&document), &intent.volume)
                .is_err()
        );
        document["Mounts"][0]["Destination"] = "/bosn/cache".into();
        document["Mounts"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "Type": "bind", "Name": "", "Destination": "/foreign", "RW": true
            }));
        assert!(
            maintenance
                .verify(&inspect(&document), &intent.volume)
                .is_err()
        );
    }
}

#[cfg(test)]
#[path = "recovery_identity_tests.rs"]
mod recovery_identity_tests;

#[cfg(all(test, unix))]
#[path = "recovery_cleanup_tests.rs"]
pub(crate) mod recovery_cleanup_tests;
