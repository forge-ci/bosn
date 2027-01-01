//! Published ports: typed `--publish`, exact reuse, identity, and a named start failure (#956).

use super::*;
use bosn_core::manifest::{PortProtocol, StackPort};

fn port(address: &str, host: Option<u16>, container: u16) -> StackPort {
    StackPort {
        address: address.parse().unwrap(),
        host,
        container,
        protocol: PortProtocol::Tcp,
    }
}

fn plan_with(workspace: &Path, ports: &[StackPort]) -> SetupPlan {
    let mut plan = plan(workspace);
    plan.published_ports = ports.to_vec();
    plan
}

fn derived(plan: &SetupPlan) -> DerivedEnsure {
    derive_creation(plan, &plan.workspace_root, &prepared(plan)).unwrap()
}

#[test]
fn published_ports_are_emitted_from_typed_fields_and_change_the_container() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().canonicalize().unwrap();
    let bare = derived(&plan(&workspace));
    assert!(
        !bare
            .create_command()
            .docker_args()
            .contains(&"--publish".to_owned()),
        "a stack without ports keeps its arguments, and so its container"
    );
    let (fixed, free) = (port("127.0.0.1", Some(8080), 80), port("::1", None, 90));
    let both = derived(&plan_with(&workspace, &[fixed, free]));
    let args = both.create_command().docker_args();
    let published: Vec<_> = args
        .windows(2)
        .filter(|pair| pair[0] == "--publish")
        .map(|pair| pair[1].as_str())
        .collect();
    assert_eq!(published, ["127.0.0.1:8080:80/tcp", "[::1]::90/tcp"]);
    assert_ne!(both.container_name, bare.container_name);
    assert_eq!(
        derived(&plan_with(&workspace, &[free, fixed])).container_name,
        both.container_name,
        "declaration order is not identity"
    );
}

#[test]
fn a_macos_guest_plan_refuses_stack_ports() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().canonicalize().unwrap();
    let mut plan = macos_guest_plan(&workspace);
    plan.published_ports = vec![port("127.0.0.1", Some(1), 1)];
    assert!(validate_plan_shape(&plan).is_err());
}

#[test]
fn only_exactly_the_declared_bindings_are_reused() {
    let expected = [
        port("127.0.0.1", Some(8080), 80),
        port("127.0.0.1", None, 90),
    ];
    let check = |bindings: serde_json::Value, expected: &[StackPort]| {
        let host = serde_json::json!({ "PortBindings": bindings });
        crate::ensure::ports::verify_bindings(host.as_object().unwrap(), expected).is_ok()
    };
    let exact = serde_json::json!({
        "80/tcp": [{"HostIp": "127.0.0.1", "HostPort": "8080"}],
        "90/tcp": [{"HostIp": "127.0.0.1", "HostPort": ""}],
    });
    assert!(check(exact.clone(), &expected));
    assert!(check(serde_json::json!({}), &[]));
    assert!(check(serde_json::Value::Null, &[]));
    assert!(!check(exact.clone(), &[]), "undeclared ports");
    assert!(!check(serde_json::json!({}), &expected), "missing ports");
    for (pointer, value) in [
        ("/80~1tcp/0/HostIp", "0.0.0.0"),
        ("/80~1tcp/0/HostIp", ""),
        ("/80~1tcp/0/HostPort", "8081"),
        ("/90~1tcp/0/HostPort", "9000"),
    ] {
        let mut wrong = exact.clone();
        *wrong.pointer_mut(pointer).unwrap() = value.into();
        assert!(!check(wrong, &expected), "{pointer} = {value:?}");
    }
    let mut extra = exact;
    extra["22/tcp"] = serde_json::json!([{"HostIp": "127.0.0.1", "HostPort": "22"}]);
    assert!(!check(extra, &expected), "an extra binding");
}

#[test]
fn a_start_failure_names_the_port_without_private_docker_output() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().canonicalize().unwrap();
    let plan = plan_with(
        &workspace,
        &[
            port("127.0.0.1", Some(808), 79),
            port("127.0.0.1", Some(8080), 80),
        ],
    );
    let fail_with = |stderr: &str| {
        let engine = FakeEngine::with_results([
            absent(),
            command(CONTAINER_ID),
            Ok(SetupEnsureResponse::Command(result(1, [], stderr))),
        ]);
        run(
            &engine,
            &plan,
            &workspace,
            &prepared(&plan),
            &CancellationSource::new().token(),
            RunOptions::bounded(Duration::from_secs(5), 64 * 1024),
        )
        .unwrap_err()
        .to_string()
    };
    // Docker 29.7.2's two wordings, and Docker Desktop's.
    for stderr in [
        "private-canary: driver failed programming external connectivity on endpoint x: Bind for 127.0.0.1:8080 failed: port is already allocated",
        "private-canary: driver failed programming external connectivity on endpoint x: failed to bind host port 127.0.0.1:8080/tcp: address already in use",
        "private-canary: Ports are not available: exposing port TCP 0.0.0.0:8080 -> 127.0.0.1:0: listen tcp 0.0.0.0:8080: bind: address already in use",
    ] {
        let error = fail_with(stderr);
        assert_eq!(
            error,
            "host port 127.0.0.1:8080 (container port 80/tcp) is already in use"
        );
    }
    assert_eq!(
        fail_with(
            "private-canary: driver failed programming external connectivity on endpoint x: failed to bind host port 127.0.0.1:808/tcp: permission denied"
        ),
        "Docker could not bind host port 127.0.0.1:808 (container port 79/tcp)"
    );
    let other = fail_with("private-canary: no such runtime");
    assert!(other.contains("container start failed"), "{other}");
    assert!(!other.contains("private-canary"), "{other}");
}
