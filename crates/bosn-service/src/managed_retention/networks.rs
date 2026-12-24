//! Owned Docker networks (#931): observation, liveness and the pre-removal re-read.
//!
//! A network holds no data, but every bridge takes a subnet from Docker's small default pool,
//! so ones a killed run leaves behind eventually stop any new network from being created.

use super::*;

#[derive(Debug, serde::Deserialize)]
struct NetworkDetail {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Created")]
    created: String,
    #[serde(rename = "Labels", default, deserialize_with = "null_as_empty_map")]
    labels: BTreeMap<String, String>,
}

/// What a re-check proves about one object: name, labels, age, liveness and measured bytes.
pub(super) type Reread = (
    String,
    BTreeMap<String, String>,
    Option<f64>,
    bool,
    Option<i128>,
);

/// Observe every Bosn-labelled network. A network has no size, so none is reported.
pub(super) fn observe(
    engine: &DockerEngine,
    options: RunOptions,
    authority: &authority::Authority,
    artifacts: &mut Vec<bosn_core::ObservedArtifact>,
    unreadable: &mut Vec<String>,
) {
    let Some(ids) = labeled_union(
        &[bosn_core::LABEL_KIND],
        |probe| engine.network_ids_with_label(probe, options),
        "docker network ls",
        unreadable,
    ) else {
        return;
    };
    for chunk in ids.chunks(INSPECT_CHUNK) {
        let Some(entries) = parse_inspect::<NetworkDetail>(
            engine.inspect_networks(chunk, options),
            "docker network inspect",
            unreadable,
        ) else {
            continue;
        };
        for entry in entries {
            let Some(age) = age(&entry) else {
                unreadable.push(format!("network {} has no usable creation time", entry.id));
                continue;
            };
            let in_use = !is_unused(engine, &entry.id, options);
            let proven = authority.prove(
                ResourceKind::Network,
                &entry.name,
                entry.labels,
                age,
                in_use,
            );
            artifacts.push(bosn_core::ObservedArtifact {
                id: entry.id,
                kind: ResourceKind::Network,
                labels: proven.labels,
                signals: signals(proven.in_use),
                bytes: None,
                age_seconds: Some(proven.age),
            });
        }
    }
}

/// Re-read one candidate just before its removal; `None` when it is already gone.
pub(super) fn reread(
    engine: &DockerEngine,
    id: &str,
    options: RunOptions,
) -> Result<Option<Reread>, String> {
    let entries = parse_read::<NetworkDetail>(engine.inspect_networks(&[id.to_owned()], options))
        .ok_or_else(|| format!("network {id} could not be re-read"))?;
    Ok(entries.into_iter().next().map(|entry| {
        let in_use = !is_unused(engine, &entry.id, options);
        let age = age(&entry);
        (entry.name, entry.labels, age, in_use, None)
    }))
}

fn age(entry: &NetworkDetail) -> Option<f64> {
    parse_docker_time(&entry.created).map(|created| (now_seconds() - created).max(0.0))
}

/// Whether no container, running or stopped, is attached. A stopped one still needs its
/// network to start again. A failed read proves nothing, so the network is held.
fn is_unused(engine: &DockerEngine, id: &str, options: RunOptions) -> bool {
    matches!(
        engine.container_ids_on_network(id, options),
        Ok(CensusRead::Document(ids)) if ids.trim().is_empty()
    )
}

#[cfg(test)]
#[path = "tests/networks.rs"]
mod tests;
