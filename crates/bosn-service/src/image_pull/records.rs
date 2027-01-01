//! Registry records of the images `bosn pull` brought in: one row per image id.

use super::*;
use crate::managed_retention::{ImageDetail, registered::read_all};

const PREFIX: &str = "pulled-image:";
/// A pulled image belongs to the machine, not to a stack or a checkout.
pub(crate) const STACK: &str = "image-pull";
pub(crate) const WORKSPACE: &str = "machine";

/// The row id that proves `image`: it names both the image and the exact state it was left in.
pub(crate) fn record_id(image: &ImageDetail) -> String {
    format!("{PREFIX}{}:{}", image.id, image.fingerprint())
}

/// Whether `resource` is a pull record at all.
pub(crate) fn is_record(resource: &Resource) -> bool {
    resource.kind == ResourceKind::Image
        && resource.stack == STACK
        && resource.id.starts_with(PREFIX)
}

pub(crate) enum Command {
    /// Every pull record.
    Load,
    /// Record and drop images in one transaction.
    Write {
        own: Vec<Ownership>,
        /// Image ids whose record must go.
        forget: Vec<String>,
    },
}

/// One image Bosn owns after a pull.
pub(crate) struct Ownership {
    pub image: String,
    pub record: String,
    /// Restart the idle clock. An image that merely lost its tag was not used.
    pub used: bool,
}

pub(crate) fn execute(
    registry: &mut Registry,
    command: Command,
) -> Result<Vec<Resource>, bosn_registry::Error> {
    let records: Vec<Resource> = read_all(|at| registry.resources(at, 256))
        .map_err(|_| bosn_registry::Error::BadRow("incomplete pulled image records"))?
        .into_iter()
        .filter(is_record)
        .collect();
    let Command::Write { own, forget } = command else {
        return Ok(records);
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| bosn_registry::Error::BadRow("system clock before epoch"))?
        .as_secs_f64();
    let existing = |image: &str| records.iter().find(|record| record.generation == image);
    let mut transaction = registry.begin_immediate()?;
    for record in forget.iter().filter_map(|image| existing(image)) {
        transaction.delete_resource(&record.id)?;
        transaction.append_event(now, "image.pull.forgotten", &record.generation)?;
    }
    for Ownership {
        image,
        record,
        used,
    } in own
    {
        let previous = existing(&image);
        if let Some(previous) = previous.filter(|previous| previous.id != record) {
            transaction.delete_resource(&previous.id)?;
        }
        transaction.put_resource(&Resource {
            id: record,
            kind: ResourceKind::Image,
            name: format!("{PREFIX}{image}"),
            stack: STACK.into(),
            generation: image.clone(),
            scope: Scope::Machine,
            workspace: WORKSPACE.into(),
            created_at: previous.map_or(now, |previous| previous.created_at),
            last_used: previous
                .filter(|_| !used)
                .map_or(now, |previous| previous.last_used),
            state: ResourceState::Active,
            retention: Retention::Warm,
        })?;
        if previous.is_none() {
            transaction.append_event(now, "image.pull.owned", &image)?;
        }
    }
    transaction.commit()?;
    Ok(Vec::new())
}
