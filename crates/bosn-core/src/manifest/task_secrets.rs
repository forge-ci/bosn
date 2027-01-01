//! `[task.X] secrets`: the closed set of daemon-owned secret names.

use super::{MANIFEST_TASK_SECRETS, ManifestError, err};

pub(super) fn parse(
    body: &toml::map::Map<String, toml::Value>,
    task: &str,
) -> Result<Vec<String>, ManifestError> {
    let Some(raw) = body.get("secrets") else {
        return Ok(Vec::new());
    };
    let items = raw
        .as_array()
        .ok_or_else(|| ManifestError(format!("[task.{task}] `secrets` must be an array")))?;
    let mut names = Vec::new();
    for item in items {
        let name = item.as_str().ok_or_else(|| {
            ManifestError(format!("[task.{task}] `secrets` entries must be strings"))
        })?;
        if !MANIFEST_TASK_SECRETS
            .iter()
            .any(|(known, _)| *known == name)
        {
            return err(format!(
                "[task.{task}] declares unknown secret {name:?}; known secrets: {:?}",
                MANIFEST_TASK_SECRETS
                    .iter()
                    .map(|(known, _)| *known)
                    .collect::<Vec<_>>()
            ));
        }
        if names.iter().any(|seen| seen == name) {
            return err(format!("[task.{task}] declares secret {name:?} twice"));
        }
        names.push(name.to_owned());
    }
    Ok(names)
}
