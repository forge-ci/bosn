//! Docker housekeeping a daemon start owes, none of which may delay the daemon itself.
//!
//! Each pass talks to the real engine under its own deadlines (30 s to 60 s per call). It runs
//! on a detached thread, like the maintenance pass and for the same reason: runtime teardown
//! waits for every blocking task, so on the runtime a Docker that does not answer would hold
//! first the socket and then a requested stop. The threads' bounded children end with them.

use super::*;

/// Start both passes and return at once.
pub(crate) fn start(registry: &str) {
    let owner = registry.to_owned();
    // #645: containers created before #643 still run at the default CPU weight.
    detached("bosn-reweight", move || {
        crate::cpu_reweight::reweight_running(&owner);
    });
    let owner = registry.to_owned();
    // #931: what a killed daemon left of its attached Compose projects.
    detached("bosn-compose-sweep", move || {
        let runtime = async_engine::RuntimeBuilder::current_thread()
            .enable_all()
            .build();
        match runtime {
            Ok(runtime) => runtime.run(compose_project::sweep_attached(
                &DockerEngine::docker(),
                &owner,
            )),
            Err(error) => daemon_log!("bosn compose: the startup sweep did not run: {error}"),
        }
    });
}

fn detached(name: &str, pass: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(pass) {
        daemon_log!("bosn startup: could not start {name}: {error}");
    }
}
