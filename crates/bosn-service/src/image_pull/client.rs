//! Submitting a pull from a client process, and reading what it produced.

use super::*;

impl Client {
    /// Submit one image pull. With a `lease`, this process follows the job and owns it: the
    /// daemon cancels the pull when this process is gone.
    pub async fn submit_image_pull(
        &self,
        request: ImagePullRequest,
        lease: Option<Duration>,
    ) -> Result<u64, Error> {
        request.validate()?;
        let wire = Request {
            setup_config: request.reference.to_string(),
            setup_deadline_ms: request.deadline.as_millis() as u64,
            setup_output_limit: request.output_limit as u32,
            follow_lease_ms: lease.map_or(0, |lease| lease.as_millis() as u64),
            ..Request::operation(OPERATION)
        };
        let owner = lease.and_then(|_| ClientOwner::current());
        match self.call(wire.owned_by(owner)).await {
            Ok(Reply::Job(id)) => Ok(id),
            Ok(_) => Err(Error::Protocol("unexpected image pull response")),
            Err(Error::Protocol("unknown operation")) => Err(Error::Protocol(
                "this daemon predates `bosn pull`; stop it with `bosn daemon stop` and retry",
            )),
            Err(error) => Err(error),
        }
    }

    /// The receipt of a pull job that succeeded.
    pub async fn image_pull_receipt(&self, job: u64) -> Result<ImagePullReceipt, Error> {
        let mut after = 0;
        let mut receipt = None;
        loop {
            let page = self
                .job_logs(job, after, jobs::MAX_LOG_PAGE_RECORDS as u32)
                .await?;
            if page.records.is_empty() {
                return receipt.ok_or(Error::Protocol("the pull job reported no result"));
            }
            for record in page.records {
                receipt = serde_json::from_str(&record.line).ok().or(receipt);
            }
            after = page.next;
        }
    }
}
