//! Submitting a project operation from a client process.

use super::*;

impl Client {
    /// Submit one Compose project operation. With a `lease`, this process follows the job and
    /// owns it: the daemon cancels it, removing the project, when this process is gone.
    ///
    /// A daemon that predates the operation is refused here, before anything is submitted.
    pub async fn submit_compose(
        &self,
        request: ComposeJobRequest,
        lease: Option<Duration>,
    ) -> Result<u64, Error> {
        if self.daemon_identity().await?.protocol < MIN_PROTOCOL {
            return Err(Error::Protocol(
                "compose projects require daemon protocol 6; stop the old daemon with `bosn daemon stop` and retry",
            ));
        }
        validate_compose_request(&request)?;
        let compose_action = Some(request.action.wire());
        let (service, args) = match request.action {
            ComposeAction::Run { service, args } => (service, args),
            ComposeAction::Up { .. } | ComposeAction::Down { .. } => Default::default(),
        };
        let wire = Request {
            workspace: request.directory.to_string_lossy().into_owned(),
            setup_config: request.file,
            stack: request.project.unwrap_or_default(),
            setup_task_name: service,
            task_args: args,
            compose_action,
            setup_deadline_ms: request.deadline.as_millis() as u64,
            setup_output_limit: request.output_limit as u32,
            follow_lease_ms: lease.map_or(0, |lease| lease.as_millis() as u64),
            ..Request::operation(OPERATION)
        };
        let owner = lease.and_then(|_| ClientOwner::current());
        match self.call(wire.owned_by(owner)).await? {
            Reply::Job(id) => Ok(id),
            _ => Err(Error::Protocol("unexpected compose response")),
        }
    }
}
