//! `[task.<name>] compose = "compose.yaml"`, `service = "tests"`: a task that runs one service
//! of a multi-service Compose project instead of a command in a stack (#931).

use super::{ManifestError, err, optional_bool, reject_unknown, required_string};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposeTask {
    pub name: String,
    /// The Compose file, relative to the manifest. Its directory is the project root.
    pub compose: String,
    pub service: String,
    /// Whether the task takes extra arguments, which then replace the service's command.
    pub args: bool,
}

/// `None` for an ordinary task, which names no Compose file.
pub(super) fn parse(
    body: &toml::map::Map<String, toml::Value>,
    name: &str,
) -> Result<Option<ComposeTask>, ManifestError> {
    let path = format!("task.{name}");
    if !body.contains_key("compose") {
        return if body.contains_key("service") {
            err(format!("[{path}] `service` needs `compose`"))
        } else {
            Ok(None)
        };
    }
    // `stack`, `cmd` and the rest describe a task container, which this task does not have.
    reject_unknown(body, &["compose", "service", "args"], &path)?;
    let compose = required_string(body, "compose", &path)?;
    let inside = !compose.contains('\\')
        && compose
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."));
    if !inside {
        return err(format!(
            "[{path}] `compose` must be a relative path inside the manifest's directory, not {compose:?}"
        ));
    }
    let service = required_string(body, "service", &path)?;
    if service.is_empty() {
        return err(format!("[{path}] must set `service`"));
    }
    Ok(Some(ComposeTask {
        name: name.to_owned(),
        compose,
        service,
        args: optional_bool(body, "args", &path)?.unwrap_or(true),
    }))
}
