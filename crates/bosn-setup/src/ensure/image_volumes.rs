//! An image's `VOLUME` paths must all be covered by declared mounts.
//!
//! Docker backs an uncovered one with an anonymous volume. Bosn neither labels
//! nor records such a volume, so its storage could never be accounted for or
//! reclaimed: the plan is refused before anything is created, naming the fix.

use super::checks::volume_keys;
use super::*;

/// More paths than any real image declares; keeps the refusal readable.
const MAX_NAMED_PATHS: usize = 16;

/// Observe the prepared image and refuse an uncovered `VOLUME` before any
/// volume or container exists.
pub(super) async fn require_declared<E: SetupEnsureEngine>(
    engine: &E,
    expected: &DerivedEnsure,
    deadline: &Deadline,
    request: &SetupEnsureRequest<'_>,
) -> Result<(), SetupEnsureError> {
    let image = inspect_image(engine, expected, deadline, request).await?;
    verify_image_volumes(expected, &image)
}

pub(super) async fn inspect_image<E: SetupEnsureEngine>(
    engine: &E,
    expected: &DerivedEnsure,
    deadline: &Deadline,
    request: &SetupEnsureRequest<'_>,
) -> Result<serde_json::Value, SetupEnsureError> {
    let response = invoke(
        engine,
        SetupEnsureCommand::ImageInspect {
            image_identity: expected.image_identity.clone(),
        },
        deadline,
        request,
    )
    .await?;
    let SetupEnsureResponse::Command(result) = response else {
        return Err(SetupEnsureError::EngineProtocol(
            "image configuration observation protocol mismatch",
        ));
    };
    if !result.ok() {
        return Err(SetupEnsureError::EngineProtocol(
            "private image configuration inspect failed",
        ));
    }
    crate::creation::bounded_json(&result.stdout).map_err(|_| fail!())
}

/// Every inherited `VOLUME` must be overridden by an explicit verified
/// attachment (notably dockurr's `/storage`). Never accept anonymous storage.
pub(super) fn verify_image_volumes(
    expected: &DerivedEnsure,
    image: &serde_json::Value,
) -> Result<(), SetupEnsureError> {
    let declared = volume_keys(image.pointer("/Config/Volumes"))?;
    let undeclared: BTreeSet<String> = declared
        .iter()
        // Docker mounts at the cleaned path, and a declared target is always clean.
        .map(|path| lexical_container_path(path))
        .filter(|path| !is_mounted(expected, path))
        .collect();
    if undeclared.is_empty() {
        return Ok(());
    }
    let paths: Vec<String> = undeclared.into_iter().take(MAX_NAMED_PATHS).collect();
    Err(SetupEnsureError::UndeclaredImageVolume {
        remedy: remedy(expected, &paths),
        paths: paths.join(", "),
    })
}

fn is_mounted(expected: &DerivedEnsure, path: &str) -> bool {
    expected.mounts.iter().any(|mount| mount.target == path)
        || expected.volumes.iter().any(|volume| volume.target == path)
        || expected.tmpfs.iter().any(|mount| mount.target == path)
        || expected
            .host_docker_socket
            .as_ref()
            .is_some_and(|s| s.target == path || s.proxy_dir.as_deref() == Some(path))
}

fn remedy(expected: &DerivedEnsure, paths: &[String]) -> String {
    if !expected.manifest_keepalive && expected.macos_guest.is_none() {
        return "add an [[app.mount]] entry for it to the setup document".into();
    }
    let mut names = BTreeSet::new();
    let lines: Vec<String> = paths
        .iter()
        .map(|path| {
            let name = volume_key(path, &mut names);
            format!("{name} = {{ scope = \"stack\", destination = {path:?} }}")
        })
        .collect();
    format!(
        "declare it under [stack.<name>.volumes] in the manifest: {}",
        lines.join("; ")
    )
}

/// A bare TOML key from the path's last component, unique among `taken`.
fn volume_key(path: &str, taken: &mut BTreeSet<String>) -> String {
    let base: String = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let base = match base.trim_matches('-') {
        "" => "data",
        name => name,
    };
    let mut key = base.to_owned();
    let mut suffix = 2;
    while !taken.insert(key.clone()) {
        key = format!("{base}-{suffix}");
        suffix += 1;
    }
    key
}
