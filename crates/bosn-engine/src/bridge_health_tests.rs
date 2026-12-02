use super::*;

#[test]
fn classifies_exact_docker_run_and_buildkit_missing_bridge_errors() {
    let run_err = "docker: Error response from daemon: failed to set up container networking: \
        failed to create endpoint fervent_lederberg on network bridge: \
        adding interface vethe91c048 to bridge docker0 failed: Device does not exist";
    assert_eq!(
        classify_missing_bridge_error(run_err),
        Some(MissingBridgeError {
            bridge: "docker0".into()
        })
    );

    let buildkit_err = "ERROR: failed to build: failed to solve: process \"/bin/sh -c echo ok\" \
        did not complete successfully: failed to create endpoint 80oww5dx3ckqzdnk1d2hcaa2a \
        on network bridge: adding interface vethf4ecf18 to bridge docker0 failed: Device does not exist";
    assert_eq!(
        classify_missing_bridge_error(buildkit_err),
        Some(MissingBridgeError {
            bridge: "docker0".into()
        })
    );

    let custom_bridge = "adding interface veth12345 to bridge custom-br0 failed: no such device";
    assert_eq!(
        classify_missing_bridge_error(custom_bridge),
        Some(MissingBridgeError {
            bridge: "custom-br0".into()
        })
    );
}

#[test]
fn unrelated_errors_do_not_trigger_missing_bridge_classification() {
    for unrelated in [
        "",
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock",
        "Error: No such container: abc",
        "adding interface eth0 to bridge docker0 failed: permission denied",
        "open /dev/foo: Device does not exist",
        "network mode \"custom\" not supported by buildkit",
    ] {
        assert_eq!(
            classify_missing_bridge_error(unrelated),
            None,
            "unexpected match for: {unrelated}"
        );
    }
}

#[test]
fn command_result_detects_missing_bridge_on_stderr_or_stdout() {
    let failed = CommandResult {
        stderr_abandoned: false,
        exit_code: 125,
        stdout: Vec::new(),
        stderr: b"adding interface veth123 to bridge docker0 failed: Device does not exist\n"
            .to_vec(),
    };
    assert_eq!(
        failed.missing_bridge_error(),
        Some(MissingBridgeError {
            bridge: "docker0".into()
        })
    );

    let ok = CommandResult {
        stderr_abandoned: false,
        exit_code: 0,
        stdout: Vec::new(),
        stderr: b"adding interface veth123 to bridge docker0 failed: Device does not exist\n"
            .to_vec(),
    };
    assert_eq!(ok.missing_bridge_error(), None);
}

#[test]
fn local_root_docker_host_distinguishes_default_from_custom_endpoints() {
    assert!(is_local_root_docker_host(None));
    assert!(is_local_root_docker_host(Some("")));
    assert!(is_local_root_docker_host(Some(
        "unix:///var/run/docker.sock"
    )));
    assert!(is_local_root_docker_host(Some("unix:///run/docker.sock")));
    assert!(!is_local_root_docker_host(Some("tcp://127.0.0.1:2375")));
    assert!(!is_local_root_docker_host(Some(
        "unix:///run/user/1000/docker.sock"
    )));
    assert!(!is_local_root_docker_host(Some(
        "unix:///tmp/bosn/rootless-docker/docker.sock"
    )));
}

#[test]
fn evaluate_bridge_health_handles_all_host_conditions() {
    let base = BridgeProbeFacts {
        is_linux: true,
        docker_host: None,
        in_container: false,
        security_options: Some("[name=seccomp,profile=builtin name=cgroupns]"),
        default_bridge_name: Some("docker0"),
        bridge_interface_exists: false,
    };
    assert_eq!(
        evaluate_bridge_health(&base),
        BridgeHealth::MissingBridge {
            bridge: "docker0".into()
        }
    );

    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            bridge_interface_exists: true,
            ..base.clone()
        }),
        BridgeHealth::Healthy {
            bridge: "docker0".into()
        }
    );

    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            is_linux: false,
            ..base.clone()
        }),
        BridgeHealth::NotApplicable
    );
    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            in_container: true,
            ..base.clone()
        }),
        BridgeHealth::NotApplicable
    );
    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            docker_host: Some("unix:///tmp/custom/docker.sock"),
            ..base.clone()
        }),
        BridgeHealth::NotApplicable
    );
    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            security_options: Some("[name=seccomp name=rootless]"),
            ..base.clone()
        }),
        BridgeHealth::NotApplicable
    );
    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            security_options: None,
            ..base.clone()
        }),
        BridgeHealth::NotApplicable
    );
    assert_eq!(
        evaluate_bridge_health(&BridgeProbeFacts {
            default_bridge_name: None,
            ..base
        }),
        BridgeHealth::NotApplicable
    );
}

#[test]
fn parse_bridge_name_defaults_empty_and_rejects_invalid_names() {
    assert_eq!(parse_bridge_name(""), Some("docker0".into()));
    assert_eq!(parse_bridge_name("<no value>\n"), Some("docker0".into()));
    assert_eq!(parse_bridge_name("br-main\n"), Some("br-main".into()));
    assert_eq!(parse_bridge_name("../escape"), None);
    assert_eq!(parse_bridge_name("a-bridge-name-too-long"), None);
}

#[test]
fn active_host_override_applies_only_to_default_endpoint_and_disables_host_slice() {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            set_active_docker_host_override(None);
        }
    }
    let _reset = ResetGuard;

    let rootless = "unix:///tmp/bosn/rootless-docker/docker.sock".to_owned();
    set_active_docker_host_override(Some(rootless.clone()));
    assert_eq!(
        active_docker_host_override().as_deref(),
        Some(rootless.as_str())
    );

    // Default endpoint picks up the override.
    assert_eq!(
        effective_docker_host_override(&[], true).as_deref(),
        Some(rootless.as_str())
    );
    // Explicit DOCKER_HOST on the command wins over the process-wide override.
    let explicit = vec![(
        OsString::from("DOCKER_HOST"),
        OsString::from("unix:///var/run/docker.sock"),
    )];
    assert_eq!(effective_docker_host_override(&explicit, true), None);
    // docker_without_override() / synthetic engines never pick up the override.
    assert_eq!(effective_docker_host_override(&[], false), None);

    // A self-healed rootless endpoint never attempts to join host bosn.slice.
    assert_eq!(effective_placement(&[], true), Placement::WeightOnly);
}
