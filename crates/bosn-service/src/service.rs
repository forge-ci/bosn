//! The daemon process: builder seams and the serve loop.

use super::*;

pub(crate) mod registry_identity;
pub(crate) use registry_identity::*;
mod cleanup_log;
mod idle_exit;
mod maintenance_window;
#[cfg(test)]
pub(crate) use idle_exit::IdleGate;

impl Service {
    pub fn new(state_dir: impl Into<PathBuf>) -> Self {
        let state_dir = state_dir.into();
        let self_heal = docker_self_heal::DockerSelfHeal::new(state_dir.clone());
        Self {
            setup_executor: Arc::new(
                DockerSetupPrepareExecutor::new(state_dir.clone())
                    .with_self_heal(Arc::clone(&self_heal)),
            ),
            setup_task_executor: Arc::new(
                DockerSetupTaskExecutor::new(state_dir.clone())
                    .with_self_heal(Arc::clone(&self_heal)),
            ),
            setup_app_task_executor: Arc::new(DockerSetupAppTaskExecutor::new(state_dir.clone())),
            setup_ensure_executor: Arc::new(
                DockerSetupEnsureExecutor::new(state_dir.clone())
                    .with_self_heal(Arc::clone(&self_heal)),
            ),
            manifest_ensure_executor: Arc::new(
                DockerManifestEnsureExecutor::new(state_dir.clone())
                    .with_self_heal(Arc::clone(&self_heal)),
            ),
            manifest_app_task_executor: Arc::new(
                DockerManifestAppTaskExecutor::new(state_dir.clone())
                    .with_self_heal(Arc::clone(&self_heal)),
            ),
            setup_adopt_executor: Arc::new(DockerSetupAdoptExecutor::new(state_dir.clone())),
            doctor_executor: Arc::new(DockerDoctorExecutor::new()),
            setup_reconcile_executor: Arc::new(DockerSetupReconcileExecutor::new()),
            manifest_recovery_executor: Arc::new(DockerManifestRecoveryExecutor::new()),
            identity: Arc::new(DaemonIdentity {
                release: String::new(),
                build: None,
                protocol: DAEMON_PROTOCOL,
                protocol_min: DAEMON_PROTOCOL_MIN,
            }),
            act_backend: Arc::new(ci::engine::DockerActBackend::default()),
            identity_probe: default_identity_probe(),
            self_heal,
            state_dir,
            stop: CancellationSource::new(),
            capacity: None,
            idle_exit: None,
            #[cfg(test)]
            registry_storage_gate: None,
            #[cfg(test)]
            idle_gate: None,
        }
    }
    /// Exit once the daemon has been idle this long: no client connected and nothing
    /// busy (no unfinished job, queued or running CI run, or held lease). The next
    /// command then starts a daemon from its own, current, release. `None` never exits.
    ///
    /// Exiting tears nothing down: containers keep running, and the registry, its
    /// lock and every record stay in the state directory for the next daemon.
    pub fn with_idle_exit(mut self, idle: Option<Duration>) -> Self {
        self.idle_exit = idle;
        self
    }
    /// Runner capacity (#358) for this daemon, overriding `runners.toml`
    /// and the `BOSN_RUNNER_*` environment.
    pub fn with_runner_capacity(mut self, capacity: capacity::RunnerCapacity) -> Self {
        self.capacity = Some(capacity);
        self
    }
    /// The release version this daemon reports on ping, so a client of another
    /// release can refuse it clearly instead of sending requests the daemon may
    /// misread. The `bosn` binary passes its own package version.
    pub fn with_release_version(mut self, version: impl Into<String>) -> Self {
        let release = version.into();
        let identity = Arc::make_mut(&mut self.identity);
        identity.build = std::env::current_exe()
            .ok()
            .and_then(|path| crate::BuildIdentity::from_executable(&release, &path).ok());
        identity.release = release;
        self
    }
    /// The wire protocol this daemon reports on ping, overriding
    /// [`DAEMON_PROTOCOL`]. A test seam: zero emulates a daemon that predates
    /// the protocol handshake (#509).
    pub fn with_reported_protocol(mut self, protocol: u32) -> Self {
        // Like a daemon from before the window: it reports no minimum.
        let identity = Arc::make_mut(&mut self.identity);
        identity.protocol = protocol;
        identity.protocol_min = 0;
        self
    }
    /// The protocol window this daemon serves and reports, overriding
    /// `[DAEMON_PROTOCOL_MIN, DAEMON_PROTOCOL]`. A test seam (#509 phase 3).
    pub fn with_protocol_window(mut self, min: u32, max: u32) -> Self {
        let identity = Arc::make_mut(&mut self.identity);
        identity.protocol_min = min;
        identity.protocol = max;
        self
    }
    /// Substitute only the semantic setup executor. This is primarily an
    /// integration-test seam; production callers retain the Docker adapter.
    pub fn with_setup_prepare_executor(mut self, executor: Arc<dyn SetupPrepareExecutor>) -> Self {
        self.setup_executor = executor;
        self
    }
    /// Substitute only the complete semantic setup-task executor. This is an
    /// integration-test seam; it cannot add arbitrary Docker controls.
    pub fn with_setup_task_executor(mut self, executor: Arc<dyn SetupTaskExecutor>) -> Self {
        self.setup_task_executor = executor;
        self
    }
    /// Substitute only the complete semantic setup-app-task executor. This is
    /// a test seam; it cannot add Docker argv, a container target, or a task
    /// command to the caller-facing request.
    pub fn with_setup_app_task_executor(mut self, executor: Arc<dyn SetupAppTaskExecutor>) -> Self {
        self.setup_app_task_executor = executor;
        self
    }
    /// Substitute only the complete semantic setup-ensure executor. This is a
    /// test seam; it does not add a caller-controlled container operation.
    pub fn with_setup_ensure_executor(mut self, executor: Arc<dyn SetupEnsureExecutor>) -> Self {
        self.setup_ensure_executor = executor;
        self
    }
    /// Substitute the finite semantic manifest-runtime executor for tests.
    pub fn with_manifest_ensure_executor(
        mut self,
        executor: Arc<dyn ManifestEnsureExecutor>,
    ) -> Self {
        self.manifest_ensure_executor = executor;
        self
    }
    /// Substitute the complete semantic manifest app-task executor for tests.
    pub fn with_manifest_app_task_executor(
        mut self,
        executor: Arc<dyn ManifestAppTaskExecutor>,
    ) -> Self {
        self.manifest_app_task_executor = executor;
        self
    }
    pub fn with_setup_adopt_executor(mut self, executor: Arc<dyn SetupAdoptExecutor>) -> Self {
        self.setup_adopt_executor = executor;
        self
    }
    /// Substitute the fixed semantic doctor probe for deterministic tests.
    /// This is not an engine-command injection seam.
    pub fn with_doctor_executor(mut self, executor: Arc<dyn DoctorExecutor>) -> Self {
        self.doctor_executor = executor;
        self
    }
    pub fn with_setup_reconcile_executor(
        mut self,
        executor: Arc<dyn SetupReconcileExecutor>,
    ) -> Self {
        self.setup_reconcile_executor = executor;
        self
    }
    /// Substitute only the fixed inspect/start recovery seam for tests.
    pub fn with_manifest_recovery_executor(
        mut self,
        executor: Arc<dyn ManifestRecoveryExecutor>,
    ) -> Self {
        self.manifest_recovery_executor = executor;
        self
    }
    /// Substitute the isolated-engine runtime behind `bosn ci` (tests).
    pub fn with_act_backend(mut self, backend: Arc<dyn ci::engine::ActEngineBackend>) -> Self {
        self.act_backend = backend;
        self
    }
    /// Substitute the read-only prior-identity probe (#515). It can only
    /// report Docker objects it read; it cannot inject engine commands.
    pub fn with_identity_probe(mut self, probe: Arc<dyn RegistryIdentityProbe>) -> Self {
        self.identity_probe = probe;
        self
    }
    /// Foreground lifecycle: acquires the sole registry writer before binding.
    #[expect(
        clippy::cognitive_complexity,
        clippy::too_many_lines,
        reason = "baseline, ci.yml#229"
    )]
    pub async fn serve(self) -> Result<(), Error> {
        ipc::ensure_owner_private_directory(&self.state_dir)?;
        self.self_heal.startup_check().await;
        let db = self.state_dir.join("registry.sqlite3");
        let registry = match kernal_api::platform::fs::path_identity(&db) {
            Ok(Some(_)) => open_writer_past_dying_holder(&db).await?,
            Ok(None) => return Err(Error::Protocol("registry identity unavailable")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 'mint: {
                // #545: the machine catalog remembers which registry this state directory held.
                // Restoring that id keeps everything it created owned; nothing else is restored.
                let state_dir = self.state_dir.clone();
                if let Some(id) = async_engine::launch_blocking(move || {
                    managed_retention::catalog::cataloged_identity(&state_dir)
                })
                .await
                .map_err(|_| Error::ActorClosed)?
                {
                    daemon_log!(
                        "bosn: {} is missing; restoring registry identity {id} from the machine \
                         catalog (its ownership records are lost, its labelled objects stay owned)",
                        db.display()
                    );
                    break 'mint async_engine::launch_blocking(move || {
                        Registry::create_writer(&db, &id)
                    })
                    .await
                    .map_err(|_| Error::ActorClosed)??;
                }
                // A missing database is either a genuine first run or the loss
                // of the record of what this machine owns. Only the engine can
                // tell those apart, so ask it before minting an identity that
                // would strand every object the previous one created (#515).
                let probe = Arc::clone(&self.identity_probe);
                let mut prior = async_engine::launch_blocking(move || probe.as_ref().probe())
                    .await
                    .map_err(|_| Error::ActorClosed)?;
                // Objects of a registry the catalog knows prove nothing about this directory:
                // a live peer's (the shared CI engine, say, #545), or an abandoned one's, which
                // any daemon's pass reclaims (#775). This directory's own lost registry was
                // restored above, so only registries the catalog never saw remain.
                let peers = crate::managed_retention::catalog::known_registries();
                prior
                    .objects
                    .retain(|object| !peers.contains(&object.registry_id));
                if prior.has_prior_objects() {
                    // Refuse loudly rather than adopt silently: an empty
                    // database minted here would make every one of these
                    // objects `ForeignRegistry`, unreachable by every GC path
                    // and unreported. Adopting them is an explicit act with an
                    // explicit record, and this daemon does not perform it.
                    let message = prior_registry_refusal(&prior, &db);
                    daemon_log!("{message}");
                    return Err(Error::Protocol(
                        "registry missing but this machine already has Bosn-labelled objects",
                    ));
                }
                if !prior.is_clean() {
                    // The read was incomplete, so "clean" is unproven. That is
                    // not enough to refuse — a machine with a stopped Docker
                    // daemon must still be able to start — but it is far too
                    // much to mint an identity silently.
                    for detail in &prior.unreadable {
                        daemon_log!(
                            "bosn: prior-registry probe could not be completed ({detail}); \
                             this machine is not known to be a clean first run"
                        );
                    }
                }
                let bytes = crate::secure_random::bytes(
                    "registry identity",
                    crate::secure_random::RandomBudget::Short,
                    16,
                )
                .await
                .map_err(|message| {
                    daemon_log!("bosn: {message}");
                    Error::Random
                })?;
                async_engine::launch_blocking(move || Registry::create_writer(&db, &uuid(&bytes)))
                    .await
                    .map_err(|_| Error::ActorClosed)??
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let registry = ready_registry(registry).await?;
        let _run_http = run_http::start(&self.state_dir).await.map_err(Error::Io)?;
        daemon_log!("bosn run output listening on {}", _run_http.local_addr);
        let act_owner = registry.registry_id()?;
        // #545: enroll in the machine catalog, so if this state directory is later deleted the
        // machine daemon can still reclaim what this registry created.
        if let Err(error) = managed_retention::catalog::enroll(&self.state_dir, &act_owner) {
            daemon_log!(
                "bosn retention: could not enroll this registry in the machine catalog: {error}"
            );
        }
        // #645: containers created before #643 still run at the default CPU weight.
        let reweight_owner = act_owner.clone();
        if async_engine::launch_blocking(move || {
            crate::cpu_reweight::reweight_running(&reweight_owner)
        })
        .await
        .is_err()
        {
            daemon_log!("bosn priority: the re-weight pass did not run");
        }
        let compose_owner = act_owner.clone();
        async_engine::launch(async move {
            compose_project::sweep_attached(&DockerEngine::docker(), &compose_owner).await;
        })
        .detach();
        let act_image_proofs = act_engine::bundled_engine_manifests()
            .map_err(|error| Error::Io(std::io::Error::other(error.to_string())))?;
        let ep = endpoint(&self.state_dir)?;
        if ep.target_exists()? {
            retire_stale_socket(&ep)?;
        }
        let listener = AsyncListener::bind_owner_only(&ep)?;
        let (sender, receiver) = async_engine::channel(16);
        let actor = RegistryActor { sender };
        let (job_sender, job_receiver) = async_engine::channel(SETUP_PREPARE_COMMAND_QUEUE);
        let jobs = JobActor {
            sender: job_sender.clone(),
        };
        let capacity = match self.capacity.clone() {
            Some(capacity) => capacity,
            None => {
                #[allow(unused_mut)]
                let mut loaded = capacity::RunnerCapacity::load(&self.state_dir)
                    .map_err(|error| Error::Io(std::io::Error::other(error)))?;
                // Unit-test daemons never route through a real proxy unless
                // a test asks for it with `with_runner_capacity`.
                #[cfg(test)]
                {
                    loaded.docker_proxy = false;
                }
                loaded
            }
        };
        DOCKER_PROXY_ENABLED.store(capacity.docker_proxy, std::sync::atomic::Ordering::Relaxed);
        daemon_log!("bosn runners: {}", capacity.describe());
        let runners = Arc::new(runners::Runners::new(&self.state_dir, capacity.clone()));
        if let Some(dir) = runners.proxy_dir() {
            runners::ensure_proxy_dir(dir)?;
        }
        // Reap what a previous daemon process left running before any new
        // job can start (see `runners`): their streams and leases died with
        // it, so they can only be torn down, never re-adopted.
        {
            let runners = Arc::clone(&runners);
            let _ = async_engine::launch_blocking(move || reap_orphaned_runs(&runners)).await;
        }
        let job_worker = async_engine::launch(job_actor(
            Jobs::with_policy(jobs::SchedulerPolicy {
                runner_slots: capacity.runner_slots,
                control_slots: capacity.control_slots,
            }),
            job_receiver,
            SetupExecutors {
                state_dir: Some(self.state_dir.clone()),
                prepare: Arc::clone(&self.setup_executor),
                task: Arc::clone(&self.setup_task_executor),
                app_task: Arc::clone(&self.setup_app_task_executor),
                ensure: Arc::clone(&self.setup_ensure_executor),
                manifest_ensure: Arc::clone(&self.manifest_ensure_executor),
                manifest_app_task: Arc::clone(&self.manifest_app_task_executor),
                runners: Some(runners),
            },
            job_sender.clone(),
            actor.clone(),
        ));
        let worker = async_engine::launch(registry_actor(
            registry,
            receiver,
            #[cfg(test)]
            None,
        ));
        // The sole registry writer fences stale Act claims before this daemon
        // accepts any new execution. A failed seal is fatal: the control plane
        // must never admit work while startup interruption remains available.
        let act_recovery = act_runtime::recover_startup_act_engines(
            &actor,
            &DockerEngine::docker(),
            &act_owner,
            &act_image_proofs,
            act_runtime::ActStartupRecoveryOptions {
                page_size: 64,
                max_runs: 10000,
                deadline: crate::act_engine::CLEANUP_BUDGET,
            },
            &self.stop.token(),
        )
        .await;
        match act_recovery {
            Ok(report) => {
                for run in report.runs {
                    if let Some(reason) = run.deferred_reason {
                        daemon_log!(
                            "bosn Act startup cleanup deferred for {}: {reason}",
                            run.run_id
                        );
                    }
                }
            }
            Err(error) => {
                jobs.stop().await;
                drop(jobs);
                let _ = job_worker.await;
                actor.stop().await;
                let _ = worker.await;
                return Err(Error::Io(error));
            }
        }
        // Recovery runs before accepting user requests so a newly submitted
        // task cannot race a stopped-container restart. Failure to inspect a
        // local Docker daemon is recorded as a bounded recovery outcome when
        // possible and never prevents the authenticated control plane from
        // coming up.
        let ci = ci::CiRuntime::start_with_release(
            &self.state_dir,
            actor.clone(),
            Arc::clone(&self.act_backend),
            ci::scheduler::default_limit(ci::scheduler::detected_physical_cores().await),
            &self.identity.release,
        );
        ci.configure_task_capacity(&capacity);
        // The opt-in dashboard listener lives as long as the daemon.
        let config = ci::config::load(&self.state_dir);
        if let Ok(config) = &config {
            ci.configure_widget(config.widget.clone());
        }
        let _ui = match config {
            Ok(config) => match ci::ui::start(config.ui, ci.clone()).await {
                Ok(Some(server)) => {
                    ci.attach_ui(Arc::clone(&server.handle));
                    ci.maybe_launch_widget(ci::widget::LaunchTrigger::DaemonStart);
                    daemon_log!("bosn ci: dashboard listening on {}", server.handle.origin);
                    Some(server)
                }
                Ok(None) => None,
                Err(error) => {
                    daemon_log!("bosn ci: dashboard listener failed to start: {error}");
                    None
                }
            },
            Err(error) => {
                daemon_log!("bosn ci: dashboard disabled, config unreadable: {error}");
                None
            }
        };
        let _ = recover_manifest_startup(
            &actor,
            &self.state_dir,
            self.manifest_recovery_executor.as_ref(),
        )
        .await;
        // Unattended maintenance. A machine that opted into autostart should learn about its
        // unowned Docker footprint on its own: #147 recorded 45 hours of normal use in which
        // nothing was ever said. The pass runs on the blocking pool because the census makes
        // bounded child-process calls, and the accept loop must not wait behind them. The
        // wait between passes is cancellable, so shutdown is not delayed by up to an hour.
        //
        // The pass runs on its own detached thread, not the runtime's blocking pool: it reads
        // the real engine with 30 s per-read deadlines, and runtime teardown waits for every
        // blocking task, so a pass in flight held shutdown for seconds to minutes. Shutdown now
        // stops waiting at once; the thread's bounded children end with it. A test daemon never
        // reads the developer's Docker (as with `EmptyIdentityProbe`), so it runs no pass.
        let _maintenance = (!cfg!(test)).then(|| {
            let state_dir = self.state_dir.clone();
            let stop = self.stop.token();
            async_engine::launch(async move {
                let mut window =
                    maintenance_window::MaintenanceWindow::new(Instant::now(), SystemTime::now());
                loop {
                    if !window.ready(Instant::now(), SystemTime::now()) {
                        if async_engine::cancellable(
                            &stop,
                            async_engine::sleep(maintenance_window::TICK),
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                        continue;
                    }
                    let state_dir = state_dir.clone();
                    let (done, finished) = async_engine::oneshot_channel::<()>();
                    let pass = move || {
                        let (scan, warning) = unmanaged::maintenance_pass(
                            &state_dir,
                            bosn_core::CensusConfig::default(),
                        );
                        match warning {
                            Some(warning) => {
                                for line in unmanaged::warning_lines(&warning) {
                                    daemon_log!("bosn maintenance: {line}");
                                }
                            }
                            None if !scan.is_trustworthy() => daemon_log!(
                                "bosn maintenance: the unmanaged census could not be read \
                                 completely, so this machine is not known to be clean"
                            ),
                            None => {}
                        }
                        // Unattended reclamation of what this registry owns (#456). The
                        // unmanaged census above can never do this: it protects everything we
                        // own, which left setup containers, stack/machine volumes and setup
                        // images with no reclamation path at all.
                        //
                        // On by default (#545); `auto_retention = false` in the state directory's
                        // `retention.toml` opts out, and the pass then only reports what it would
                        // remove. A pass whose read is incomplete removes nothing and says so
                        // (see `managed_retention`).
                        managed_retention::maintenance_pass(&state_dir);
                        let _ = done.send(());
                    };
                    if std::thread::Builder::new()
                        .name("bosn-maintenance".into())
                        .spawn(pass)
                        .is_err()
                    {
                        daemon_log!("bosn maintenance: could not start the maintenance thread");
                    } else if async_engine::cancellable(&stop, finished).await.is_err() {
                        break;
                    }
                    window.finished(Instant::now(), SystemTime::now());
                }
            })
        });
        // Existing cohort policy authorizes idle maintenance independently of jobs.
        let cohort_maintenance = {
            let ci = ci.clone();
            let owner = act_owner.clone();
            let stop = self.stop.token();
            async_engine::launch(async move { ci.maintain_existing_cohort(&owner, &stop).await })
        };
        // Retry durable cleanup online; failed retirement must not wait for restart.
        // This worker never uses startup interruption authority or shared prune.
        let _ci_cleanup = {
            let ci = ci.clone();
            let owner = act_owner.clone();
            let stop = self.stop.token();
            async_engine::launch(async move {
                let mut cursor = None;
                let mut helper_cursor = None;
                let mut deferrals = cleanup_log::Deferrals::default();
                loop {
                    if stop.is_cancelled() {
                        break;
                    }
                    let retry = async_engine::timeout(
                        crate::act_engine::CLEANUP_PASS_BUDGET,
                        ci.retry_cleanup(&owner, cursor.clone()),
                    );
                    let pass = async_engine::cancellable(&stop, retry).await;
                    match pass {
                        Ok(Ok(Ok(report))) => {
                            cursor = report.next_cursor;
                            if let Some(run) = report.retired {
                                deferrals.clear(cleanup_log::Kind::Engine, &run);
                                daemon_log!("bosn CI cleanup retry removed {run}");
                            }
                            if let Some(reason) = report.deferred {
                                let id = cursor.as_deref().unwrap_or("unknown");
                                deferrals.log_once(cleanup_log::Kind::Engine, id, &reason, || {
                                    daemon_log!(
                                        "bosn CI cleanup retry deferred for {id}: {reason}"
                                    );
                                });
                            }
                        }
                        Ok(Ok(Err(error))) => daemon_log!("bosn CI cleanup retry failed: {error}"),
                        Ok(Err(_)) => daemon_log!("bosn CI cleanup retry pass deadline exceeded"),
                        Err(_) => break,
                    }
                    // Helper intents survive uncertain create/cleanup and daemon death.
                    // Use an independent cursor and budget; helper failures do not
                    // prevent the next engine cleanup pass from advancing.
                    let retry = async_engine::timeout(
                        Duration::from_secs(200),
                        ci.retry_cache_helper_cleanup(&owner, helper_cursor.clone()),
                    );
                    match async_engine::cancellable(&stop, retry).await {
                        Ok(Ok(Ok(report))) => {
                            helper_cursor = report.next_nonce;
                            if let Some(name) = report.removed {
                                if let Some(nonce) = helper_cursor.as_deref() {
                                    deferrals.clear(cleanup_log::Kind::Helper, nonce);
                                }
                                daemon_log!("bosn CI helper cleanup removed {name}");
                            }
                            if let Some(reason) = report.deferred {
                                let nonce = helper_cursor.as_deref().unwrap_or("unknown");
                                deferrals.log_once(
                                    cleanup_log::Kind::Helper,
                                    nonce,
                                    &reason,
                                    || {
                                        daemon_log!("bosn CI helper cleanup deferred: {reason}");
                                    },
                                );
                            }
                        }
                        Ok(Ok(Err(error))) => daemon_log!("bosn CI helper cleanup failed: {error}"),
                        Ok(Err(_)) => daemon_log!("bosn CI helper cleanup deadline exceeded"),
                        Err(_) => break,
                    }
                    if async_engine::cancellable(
                        &stop,
                        async_engine::sleep(Duration::from_secs(60)),
                    )
                    .await
                    .is_err()
                    {
                        break;
                    }
                }
            })
        };
        let storage_maintenance = crate::registry_storage::spawn(
            actor.storage_checkpointer().await?,
            self.stop.token(),
            #[cfg(test)]
            self.registry_storage_gate,
        );
        let _bridge_recovery = spawn_host_bridge_recovery(
            Arc::clone(&self.self_heal),
            actor.clone(),
            jobs.clone(),
            ci.clone(),
            self.stop.token(),
        );
        let mut clients = async_engine::TaskGroup::new();
        let mut last_active = Instant::now();
        // A short idle limit is checked as often as it can expire.
        let idle_check = self
            .idle_exit
            .map_or(IDLE_CHECK_INTERVAL, |idle| idle.min(IDLE_CHECK_INTERVAL));
        let mut next_idle_check = Instant::now() + idle_check;
        while !self.stop.is_cancelled() {
            if !clients.is_empty() {
                last_active = Instant::now();
            }
            if let Some(idle) = self.idle_exit
                && Instant::now() >= next_idle_check
            {
                next_idle_check = Instant::now() + idle_check;
                if last_active.elapsed() >= idle
                    && idle_exit::stop_and_drain(
                        &self.stop,
                        #[cfg(test)]
                        &self.idle_gate,
                        &listener,
                        &actor,
                        &jobs,
                        &ci,
                    )
                    .await
                {
                    break;
                }
            }
            // TaskGroup retains completed tasks until collected.  Reap only
            // ready completions: awaiting one here would let 32 slow peers
            // prevent the accept loop from serving everyone else.
            while matches!(
                async_engine::timeout(Duration::ZERO, clients.join_next()).await,
                Ok(Some(_))
            ) {}
            let accepted =
                async_engine::timeout(Duration::from_millis(100), listener.accept()).await;
            let stream = match accepted {
                Ok(Ok(stream)) => stream,
                Ok(Err(_)) => {
                    // A persistent listener failure must not turn this foreground
                    // process into a hot loop.  The listener remains owned, so
                    // yield before observing it again.
                    async_engine::sleep(Duration::from_millis(20)).await;
                    continue;
                }
                Err(_) => continue,
            };
            last_active = Instant::now();
            if clients.len() >= 32 {
                // Admission is bounded. Dropping this newly accepted stream is
                // intentional; do not wait for a slow peer to make capacity.
                continue;
            }
            let actor = actor.clone();
            let jobs = jobs.clone();
            let stop = self.stop.clone();
            let doctor = Arc::clone(&self.doctor_executor);
            let reconcile = Arc::clone(&self.setup_reconcile_executor);
            let adopt = Arc::clone(&self.setup_adopt_executor);
            let state_dir = self.state_dir.clone();
            let identity = Arc::clone(&self.identity);
            let ci = ci.clone();
            let admission = ci.admission();
            clients.spawn(async move {
                handle(
                    stream,
                    ConnectionContext {
                        actor,
                        jobs,
                        stop,
                        doctor,
                        adopt,
                        reconcile,
                        state_dir,
                        identity,
                        ci,
                        admission,
                    },
                )
                .await
            });
        }
        finish_ui_listener(listener, _ui).await;
        while clients.join_next().await.is_some() {}
        // Keep the sole registry writer alive while the job actor cancels and
        // drains typed work: a shutdown-cancelled setup ensure still needs its
        // durable terminal audit event before the writer can be released.
        jobs.stop().await;
        drop(jobs);
        let _ = job_worker.await;
        // Finish cancellation while the registry writer can still reconcile helpers.
        let _ = cohort_maintenance.await;
        actor.stop().await;
        let _ = worker.await;
        let _ = storage_maintenance.await;
        self.self_heal.shutdown().await;
        Ok(())
    }
}

/// Periodically checks whether a previously missing host `docker0` bridge has
/// recovered while the daemon is idle, returning from managed rootless Docker
/// back to host Docker as soon as it is safe.
fn spawn_host_bridge_recovery(
    self_heal: Arc<docker_self_heal::DockerSelfHeal>,
    actor: RegistryActor,
    jobs: JobActor,
    ci: ci::CiRuntime,
    stop: async_engine::CancellationToken,
) -> async_engine::Task<()> {
    async_engine::launch(async move {
        const RECHECK_INTERVAL: Duration = Duration::from_secs(60);
        loop {
            if async_engine::cancellable(&stop, async_engine::sleep(RECHECK_INTERVAL))
                .await
                .is_err()
            {
                break;
            }
            if !self_heal.is_active() {
                continue;
            }
            let admission = ci.admission();
            let _guard = admission.lock().await;
            if matches!(handoff::busy_reason(&actor, &jobs, &ci).await, Ok(None)) {
                let _ = self_heal.maybe_return_to_host_while_idle().await;
            }
        }
    })
}

/// How often an idle-exit daemon re-checks whether it is idle.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(30);

pub struct Service {
    #[cfg(test)]
    pub(crate) idle_gate: Option<IdleGate>,
    #[cfg(test)]
    pub(crate) registry_storage_gate: Option<crate::registry_storage::CheckpointGate>,
    pub(crate) act_backend: Arc<dyn ci::engine::ActEngineBackend>,
    pub(crate) state_dir: PathBuf,
    pub(crate) stop: CancellationSource,
    pub(crate) setup_executor: Arc<dyn SetupPrepareExecutor>,
    pub(crate) setup_task_executor: Arc<dyn SetupTaskExecutor>,
    pub(crate) setup_app_task_executor: Arc<dyn SetupAppTaskExecutor>,
    pub(crate) setup_ensure_executor: Arc<dyn SetupEnsureExecutor>,
    pub(crate) manifest_ensure_executor: Arc<dyn ManifestEnsureExecutor>,
    pub(crate) manifest_app_task_executor: Arc<dyn ManifestAppTaskExecutor>,
    pub(crate) setup_adopt_executor: Arc<dyn SetupAdoptExecutor>,
    pub(crate) doctor_executor: Arc<dyn DoctorExecutor>,
    pub(crate) setup_reconcile_executor: Arc<dyn SetupReconcileExecutor>,
    pub(crate) manifest_recovery_executor: Arc<dyn ManifestRecoveryExecutor>,
    /// What this daemon reports on ping (#509).
    pub(crate) identity: Arc<DaemonIdentity>,
    /// Runner capacity from `bosn daemon serve` flags; `None` loads
    /// `runners.toml` and the environment at serve time.
    pub(crate) capacity: Option<capacity::RunnerCapacity>,
    /// Read-only evidence about a previous registry, consulted when the
    /// database is absent (#515).
    pub(crate) identity_probe: Arc<dyn RegistryIdentityProbe>,
    /// Managed rootless Docker self-healer for broken host `docker0` bridges.
    pub(crate) self_heal: Arc<docker_self_heal::DockerSelfHeal>,
    /// See [`Service::with_idle_exit`].
    pub(crate) idle_exit: Option<Duration>,
}

/// Stop every process in a setup container except its idle PID 1, the idle
/// loop's own `sleep 3600` (see [`MANIFEST_LINUX_IDLE_COMMAND`]) and this
/// script: TERM, two seconds' grace, then KILL. Plain POSIX sh, because
/// dash's `kill` rejects the `-1` (all processes) target. Prints
/// `signalled=<n> left=<n>`.
const REAP_SCRIPT: &str = r#"self=$$
idle() { [ "$(tr '\0' ' ' < "/proc/$1/cmdline" 2>/dev/null)" = "sleep 3600 " ]; }
targets() { for p in /proc/[0-9]*; do p=${p#/proc/}; [ "$p" = 1 ] || [ "$p" = "$self" ] || idle "$p" || echo "$p"; done; }
n=0; for p in $(targets); do kill -s TERM "$p" 2>/dev/null && n=$((n+1)); done
[ "$n" = 0 ] || sleep 2
for p in $(targets); do kill -s KILL "$p" 2>/dev/null; done
sleep 0.2; left=0; for p in $(targets); do [ -d "/proc/$p" ] && left=$((left+1)); done
echo "signalled=$n left=$left""#;

/// Tear down every run a previous daemon process recorded, then any run
/// carrying this daemon's label that no ledger names. Returns one line per
/// reaped run, also written to stderr.
pub(crate) fn reap_orphaned_runs(runners: &runners::Runners) -> Vec<String> {
    let mut lines = Vec::new();
    let mut reaped = BTreeSet::new();
    for record in runners.orphaned_runs() {
        let mut detail = String::new();
        if let Some(container) = &record.container {
            // Only one task job runs in a setup container at a time, and no
            // job runs yet: every process but the container's idle PID 1 is
            // the dead daemon's task.
            let stopped = DockerEngine::docker()
                .with_args([
                    "container",
                    "exec",
                    container.as_str(),
                    "sh",
                    "-c",
                    REAP_SCRIPT,
                ])
                .capture(RunOptions::bounded(Duration::from_secs(20), 4096));
            match stopped {
                Ok(result) if result.ok() => {
                    let text = String::from_utf8_lossy(&result.stdout);
                    let count = |key: &str| {
                        text.split_whitespace()
                            .find_map(|word| word.strip_prefix(key))
                            .unwrap_or("?")
                            .to_owned()
                    };
                    detail.push_str(&format!(
                        "signalled {} task process(es), {} still running; ",
                        count("signalled="),
                        count("left=")
                    ));
                }
                _ => detail.push_str("its container was not running; "),
            }
        }
        let teardown = runners.teardown(&record.run);
        detail.push_str(&teardown.summary());
        let line = format!(
            "reaped orphaned job {} ({} {} in {}): {detail}",
            record.job_id, record.stack, record.task, record.workspace
        );
        daemon_log!("bosn runners: {line}");
        lines.push(line);
        reaped.insert(record.run);
    }
    match runners.stray_runs() {
        Ok(stray) => {
            for run in stray.difference(&reaped) {
                let teardown = runners.teardown(run);
                let line = format!("reaped stray run {run}: {}", teardown.summary());
                daemon_log!("bosn runners: {line}");
                lines.push(line);
            }
        }
        Err(error) => daemon_log!("bosn runners: stray-run sweep skipped: {error}"),
    }
    runners.clear_ledger();
    lines
}

/// Complete bounded, resumable pages off the async executor before binding IPC.
async fn ready_registry(mut registry: Registry) -> Result<Registry, Error> {
    loop {
        let (returned, complete) = async_engine::launch_blocking(move || {
            let complete = registry.migrate_ci_step();
            (registry, complete)
        })
        .await
        .map_err(|_| Error::ActorClosed)?;
        registry = returned;
        if complete? {
            return Ok(registry);
        }
        async_engine::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// How long a held writer lock is retried before another daemon is believed to own it.
const WRITER_HOLDER_GRACE: Duration = Duration::from_secs(2);

/// Open the registry writer, retrying a held lock briefly. A clean exit on `WriterAlreadyHeld`
/// never gets restarted (#669), so a holder that is only dying, such as a killed daemon's child
/// that has not reached exec yet, must not be mistaken for a live daemon (#830).
pub(crate) async fn open_writer_past_dying_holder(db: &Path) -> Result<Registry, Error> {
    let deadline = std::time::Instant::now() + WRITER_HOLDER_GRACE;
    loop {
        let path = db.to_path_buf();
        let opened = async_engine::launch_blocking(move || Registry::open_writer(&path))
            .await
            .map_err(|_| Error::ActorClosed)?;
        match opened {
            Err(bosn_registry::Error::WriterAlreadyHeld(_))
                if std::time::Instant::now() < deadline =>
            {
                async_engine::sleep(Duration::from_millis(50)).await;
            }
            other => return Ok(other?),
        }
    }
}

async fn finish_ui_listener(listener: AsyncListener, ui: Option<ci::ui::UiServer>) {
    if let Some(ui) = ui {
        ui.flush_history().await;
    }
    drop(listener);
}
