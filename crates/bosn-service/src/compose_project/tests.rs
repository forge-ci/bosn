use super::*;
use bosn_core::compose::{LABEL_PROJECT, LABEL_PROJECT_LIFETIME};
use kernal_api::platform::fs::TemporaryDirectory;

const REGISTRY: &str = "11111111-2222-4333-8444-555555555555";
const FILE: &str = r#"
services:
  tests:
    build: {context: app, dockerfile: Dockerfile}
    entrypoint: [sh, -c]
    command: ["echo hi"]
    working_dir: /work
    environment: {TOKEN: secret}
    networks: [back, front]
    volumes: ["pg:/data:ro", "./app:/src"]
    healthcheck: {test: [CMD, test, "it's ok"], interval: 2s, retries: 4}
    depends_on: {db: {condition: service_healthy}}
  db:
    image: postgres:17-alpine
    networks: [back]
    ports: ["5432:5432"]
networks: {back: {internal: true}, front: {}}
volumes: {pg: {}}
"#;

fn checkout() -> TemporaryDirectory {
    let root = TemporaryDirectory::new().unwrap();
    std::fs::create_dir(root.path().join("app")).unwrap();
    std::fs::write(root.path().join("app/Dockerfile"), "FROM scratch\n").unwrap();
    std::fs::write(root.path().join("compose.yaml"), FILE).unwrap();
    root
}

fn load(root: &Path, file: &str) -> Result<sources::ProjectSource, String> {
    sources::load(root, file, REGISTRY.into(), Some("demo".into()))
}

fn target() -> ProjectTarget<'static> {
    ProjectTarget::Service {
        name: "tests",
        args: &[],
    }
}

/// Whether `values` appear next to each other in `args`.
fn has(args: &[String], values: &[&str]) -> bool {
    args.windows(values.len()).any(|window| window == values)
}

#[test]
fn every_container_is_low_priority_limited_labelled_and_reachable_by_name() {
    let root = checkout();
    let project = load(root.path(), "compose.yaml")
        .unwrap()
        .project(target())
        .unwrap();
    let key = &project.plan.key;
    for service in &project.plan.services {
        let args = commands::create_container(
            &project,
            service,
            "sha256:abc",
            &["--cpus=2".into()],
            ProjectLifetime::Attached,
            "7",
        )
        .unwrap();
        assert!(has(&args, &[bosn_engine::LOW_CPU_PRIORITY_ARG, "--cpus=2"]));
        assert!(has(&args, &["--pull", "never"]));
        assert!(has(&args, &["--network", &format!("{key}-back")]));
        assert!(has(&args, &["--network-alias", &service.name]));
        for label in [
            format!("{}={REGISTRY}", bosn_core::LABEL_REGISTRY),
            format!("{}=container", bosn_core::LABEL_KIND),
            format!("{LABEL_PROJECT}={key}"),
            format!("{LABEL_PROJECT_LIFETIME}=attached"),
        ] {
            assert!(has(&args, &["--label", &label]), "{label}: {args:?}");
        }
    }
    let tests = project.plan.services.last().unwrap();
    assert_eq!(
        commands::connect(tests, &tests.networks[1]),
        [
            "network",
            "connect",
            "--alias",
            "tests",
            &format!("{key}-front"),
            &format!("{key}-tests")
        ]
    );
}

#[test]
fn a_service_is_translated_without_losing_argument_boundaries() {
    let root = checkout();
    let project = load(root.path(), "compose.yaml")
        .unwrap()
        .project(target())
        .unwrap();
    let service = project.plan.services.last().unwrap();
    let lifetime = ProjectLifetime::Detached;
    let args =
        commands::create_container(&project, service, "sha256:abc", &[], lifetime, "7").unwrap();
    assert!(args.ends_with(&["sha256:abc".into(), "-c".into(), "echo hi".into()]));
    assert!(has(&args, &["--entrypoint", "sh"]));
    assert!(has(&args, &["--env", "TOKEN=secret"]));
    assert!(has(&args, &["--health-cmd", r"'test' 'it'\''s ok'"]));
    assert!(has(&args, &["--health-interval", "2s"]));
    assert!(has(&args, &["--health-retries", "4"]));
    let volume = format!("type=volume,src={}-pg,dst=/data,readonly", project.plan.key);
    assert!(has(&args, &["--mount", &volume]), "{args:?}");
    let source = root.path().canonicalize().unwrap().join("app");
    let bind = format!("type=bind,src={},dst=/src", source.display());
    assert!(has(&args, &["--mount", &bind]), "{args:?}");
}

#[test]
fn a_rebuild_gets_identical_labels_so_it_can_be_the_same_image() {
    let root = checkout();
    let project = load(root.path(), "compose.yaml")
        .unwrap()
        .project(target())
        .unwrap();
    let args = commands::build(&project, "tests", "tag", &project.builds["tests"]).unwrap();
    assert!(has(&args, &["build", "--provenance=false", "--tag", "tag"]));
    let created = format!("{}=0", bosn_core::LABEL_CREATED);
    assert!(has(&args, &["--label", &created]));
}

#[cfg(unix)]
#[test]
fn paths_that_leave_the_project_or_do_not_exist_are_refused() {
    let root = checkout();
    let outside = TemporaryDirectory::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
    for (volume, expected) in [
        ("./escape:/x", "leaves the project directory"),
        ("./absent:/x", "bind source absent"),
    ] {
        let text = format!("services: {{a: {{image: x, volumes: ['{volume}']}}}}\n");
        std::fs::write(root.path().join("other.yaml"), text).unwrap();
        let error = load(root.path(), "other.yaml")
            .unwrap()
            .project(ProjectTarget::All)
            .err()
            .unwrap();
        assert!(error.contains(expected), "{error}");
    }
    assert!(load(root.path(), "none.yaml").is_err());
}

#[test]
fn one_project_runs_one_operation_at_a_time() {
    let held = lock::ProjectLock::acquire("a-project").unwrap();
    assert!(lock::ProjectLock::acquire("a-project").is_err());
    assert!(lock::ProjectLock::acquire("another-project").is_ok());
    drop(held);
    assert!(lock::ProjectLock::acquire("a-project").is_ok());
}

fn wire(action: Option<u32>, service: &str) -> Request {
    Request {
        workspace: "/w".into(),
        setup_config: "compose.yaml".into(),
        setup_task_name: service.into(),
        compose_action: action,
        setup_deadline_ms: 1_000,
        setup_output_limit: 1_024,
        ..Request::operation(OPERATION)
    }
}

#[test]
fn every_action_survives_the_wire() {
    for (code, service) in [(1, "tests"), (2, ""), (3, ""), (4, ""), (5, "")] {
        let parsed = parse_compose_request_wire(wire(Some(code), service)).unwrap();
        assert_eq!(parsed.action.wire(), code);
        assert_eq!(parsed.project, None);
    }
}

#[test]
fn the_wire_refuses_unknown_actions_stray_fields_and_paths() {
    let stray = |change: fn(&mut Request)| {
        let mut request = wire(Some(1), "tests");
        change(&mut request);
        request
    };
    for request in [
        wire(None, "tests"),
        wire(Some(6), ""),
        wire(Some(1), ""),
        wire(Some(4), "tests"),
        stray(|request| request.gc_confirm = true),
        stray(|request| request.digest = "x".into()),
        stray(|request| request.workspace = "relative".into()),
        stray(|request| request.setup_config = "../compose.yaml".into()),
        stray(|request| request.setup_config = "sub/compose.yaml".into()),
        stray(|request| request.setup_deadline_ms = 0),
        stray(|request| request.follow_lease_ms = 1),
        stray(|request| request.task_args = vec!["\0".into()]),
    ] {
        assert!(
            parse_compose_request_wire(request.clone()).is_err(),
            "{request:?}"
        );
    }
}

#[test]
fn an_older_daemon_is_refused_before_any_job_submission() {
    let temporary = TemporaryDirectory::new().unwrap();
    let state = temporary.path().join("state");
    async_engine::RuntimeBuilder::current_thread()
        .enable_all()
        .build()
        .unwrap()
        .run(async {
            let service = Service::new(state.clone()).with_protocol_window(4, MIN_PROTOCOL - 1);
            let server = async_engine::launch(service.serve());
            let client = crate::tests::wait_for_client(&state).await;
            let request = parse_compose_request_wire(wire(Some(1), "tests")).unwrap();
            let error = client.submit_compose(request, None).await.unwrap_err();
            let text = error.to_string();
            assert!(
                text.contains("protocol 6") && text.contains("bosn daemon stop"),
                "{text}"
            );
            let stop = Request {
                client_protocol: MIN_PROTOCOL - 1,
                ..Request::operation(3)
            };
            client.call(stop).await.unwrap();
            server.await.unwrap().unwrap();
        });
}
