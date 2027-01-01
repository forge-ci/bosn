//! `bosn pull`: bring a prebuilt image in through the daemon and own its lifetime (#955).
//!
//! An existing image can never gain a label, so ownership is a registry record
//! ([`records`]). It is written only for an image this daemon brought to the machine, and it
//! carries a fingerprint of the state Bosn left the image in. An image that was already here, or
//! that anyone tagged or pulled since, is never proven owned, so retention never removes it.

use crate::*;

mod client;
mod execute;
pub(crate) mod records;
mod reference;
#[cfg(test)]
mod tests;

pub(crate) use execute::{forget_absent, run_job};
pub use reference::ImageReference;

/// The request operation that submits one [`ImagePullRequest`]. It reuses existing request
/// fields; a daemon that predates it answers "unknown operation".
pub(crate) const OPERATION: u32 = 42;

/// One bounded pull.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImagePullRequest {
    pub reference: ImageReference,
    pub deadline: Duration,
    pub output_limit: usize,
}

impl ImagePullRequest {
    /// What both ends require before any engine work.
    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.deadline.is_zero() || self.deadline > MANIFEST_MAX_DEADLINE {
            return Err(Error::Protocol("invalid image pull deadline"));
        }
        if self.output_limit == 0 || self.output_limit > MANIFEST_MAX_OUTPUT {
            return Err(Error::Protocol("invalid image pull output limit"));
        }
        Ok(())
    }

    fn from_wire(request: &Request) -> Result<Self, Error> {
        let expected = Request {
            setup_config: request.setup_config.clone(),
            setup_deadline_ms: request.setup_deadline_ms,
            setup_output_limit: request.setup_output_limit,
            follow_lease_ms: request.follow_lease_ms,
            client_protocol: request.client_protocol,
            owner_pid: request.owner_pid,
            owner_created: request.owner_created.clone(),
            ..Request::operation(OPERATION)
        };
        if *request != expected {
            return Err(Error::Protocol("nonsemantic image pull fields"));
        }
        if request.follow_lease_ms != 0
            && !(FOLLOW_LEASE_MIN..=FOLLOW_LEASE_MAX)
                .contains(&Duration::from_millis(request.follow_lease_ms))
        {
            return Err(Error::Protocol("invalid image pull follow lease"));
        }
        let parsed = Self {
            reference: ImageReference::parse(&request.setup_config)
                .map_err(|_| Error::Protocol("invalid image reference"))?,
            deadline: Duration::from_millis(request.setup_deadline_ms),
            output_limit: request.setup_output_limit as usize,
        };
        parsed.validate()?;
        Ok(parsed)
    }
}

/// Whether Bosn owns the pulled image, and so may evict it once it is idle.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageOwnership {
    /// Bosn brought the image to this machine and nobody has touched it since.
    Owned,
    /// The image came from somewhere else. Bosn never evicts it.
    Preexisting,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ReceiptAction {
    ImagePull,
}

/// What a successful pull produced: the last line of its job log, as one JSON object.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ImagePullReceipt {
    action: ReceiptAction,
    /// The reference as Docker names it (`docker.io/library/alpine` is `alpine:latest`).
    pub reference: String,
    pub image_id: String,
    /// The registry digest the reference resolved to.
    pub digest: Option<String>,
    pub ownership: ImageOwnership,
    pub size_bytes: Option<i128>,
}

/// Admit one pull as control work: it runs no container, so it must not wait behind tasks.
/// Pulls of one reference share a job, as `docker pull` shares its layers.
pub(crate) fn admit(
    jobs: &mut Jobs,
    requests: &mut BTreeMap<u64, SetupJobRequest>,
    request: ImagePullRequest,
) -> Result<(u64, bool), Error> {
    let name = request.reference.to_string();
    let submission = jobs
        .submit_class(
            "",
            &format!("image-pull:{name}"),
            &name,
            jobs::JobClass::Control,
        )
        .map_err(|_| Error::Protocol("image pull job admission"))?;
    let id = match submission {
        Submission::Joined(id) => return Ok((id, false)),
        Submission::Started(id) | Submission::Queued(id) => id,
        Submission::Superseded { replacement, .. } => replacement,
    };
    requests.insert(id, SetupJobRequest::ImagePull(request));
    Ok((id, true))
}

/// The daemon's answer to [`OPERATION`].
pub(crate) async fn submit(jobs: &JobActor, request: Request) -> ReplyWire {
    let lease =
        (request.follow_lease_ms != 0).then(|| Duration::from_millis(request.follow_lease_ms));
    let parsed = request
        .owner()
        .and_then(|owner| Ok((ImagePullRequest::from_wire(&request)?, owner)));
    let submitted = match parsed {
        Ok((request, owner)) => jobs.submit_followed(request, lease, owner).await,
        Err(error) => Err(error),
    };
    match submitted {
        Ok(id) => ReplyWire {
            code: 40,
            job_id: id,
            ..Default::default()
        },
        Err(_) => ReplyWire {
            code: 3,
            ..Default::default()
        },
    }
}
