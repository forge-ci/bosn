use std::{fs, path::Path};

use bosn_engine::{EngineEvent, MissingBridgeError};

use super::daemon::write_state_atomic;
#[cfg(unix)]
use super::daemon::{RootlessProcess, is_pid_alive, stop_process_sync};
use super::*;

#[cfg(unix)]
fn make_exec(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

#[cfg(not(unix))]
fn make_exec(path: &Path) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, "").unwrap();
}

#[test]
fn discovers_nixos_wrapper_first_and_records_wrapper_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let wrappers = dir.path().join("wrappers");
    let sw_bin = dir.path().join("sw/bin");
    make_exec(&wrappers.join("newuidmap"));
    make_exec(&wrappers.join("newgidmap"));
    make_exec(&sw_bin.join("dockerd-rootless"));

    let ctx = ToolSearchContext {
        path_dirs: vec![sw_bin.clone()],
        system_dirs: vec![wrappers.clone()],
        nix_store_dir: None,
    };
    let (launcher, extra_dirs) = discover_rootless_tools(&ctx).unwrap();
    assert_eq!(
        launcher,
        RootlessLauncher::Wrapper(sw_bin.join("dockerd-rootless"))
    );
    assert!(extra_dirs.contains(&wrappers));
}

#[test]
fn discovers_upstream_script_and_nix_store_helpers_when_wrapper_absent() {
    let dir = tempfile::tempdir().unwrap();
    let usr_bin = dir.path().join("usr/bin");
    let nix_store = dir.path().join("nix/store");
    make_exec(&usr_bin.join("newuidmap"));
    make_exec(&usr_bin.join("newgidmap"));
    make_exec(&nix_store.join("abc-moby-29.7.2/libexec/docker/dockerd-rootless.sh"));
    make_exec(&nix_store.join("def-rootlesskit-2.3.6/bin/rootlesskit"));
    make_exec(&nix_store.join("ghi-slirp4netns-1.3.3/bin/slirp4netns"));
    make_exec(&nix_store.join("jkl-docker-29.7.2/bin/dockerd"));

    let ctx = ToolSearchContext {
        path_dirs: vec![usr_bin],
        system_dirs: vec![],
        nix_store_dir: Some(nix_store.clone()),
    };
    let (launcher, _) = discover_rootless_tools(&ctx).unwrap();
    let RootlessLauncher::Script {
        script,
        extra_path_dirs,
    } = launcher
    else {
        panic!("expected script launcher, got {launcher:?}");
    };
    assert_eq!(
        script,
        nix_store.join("abc-moby-29.7.2/libexec/docker/dockerd-rootless.sh")
    );
    assert!(extra_path_dirs.contains(&nix_store.join("def-rootlesskit-2.3.6/bin")));
    assert!(extra_path_dirs.contains(&nix_store.join("ghi-slirp4netns-1.3.3/bin")));
    assert!(extra_path_dirs.contains(&nix_store.join("jkl-docker-29.7.2/bin")));
}

#[test]
fn discovery_reports_exact_missing_prerequisite() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let ctx = ToolSearchContext {
        path_dirs: vec![bin.clone()],
        system_dirs: vec![],
        nix_store_dir: None,
    };
    assert_eq!(
        discover_rootless_tools(&ctx),
        Err(RootlessPrereqError::MissingTool { tool: "newuidmap" })
    );

    make_exec(&bin.join("newuidmap"));
    assert_eq!(
        discover_rootless_tools(&ctx),
        Err(RootlessPrereqError::MissingTool { tool: "newgidmap" })
    );

    make_exec(&bin.join("newgidmap"));
    assert_eq!(
        discover_rootless_tools(&ctx),
        Err(RootlessPrereqError::MissingLauncher)
    );

    make_exec(&bin.join("dockerd-rootless.sh"));
    assert_eq!(
        discover_rootless_tools(&ctx),
        Err(RootlessPrereqError::MissingTool {
            tool: "rootlesskit"
        })
    );

    make_exec(&bin.join("rootlesskit"));
    assert_eq!(
        discover_rootless_tools(&ctx),
        Err(RootlessPrereqError::MissingTool {
            tool: "slirp4netns"
        })
    );

    make_exec(&bin.join("pasta"));
    assert!(discover_rootless_tools(&ctx).is_ok());
}

#[test]
fn subid_mapping_checks_username_uid_and_positive_range() {
    let valid = "# comment\nniteris:100000:65536\n1001:200000:65536\nzero:300000:0\n";
    assert!(has_subid_entry(valid, Some("niteris"), "1000"));
    assert!(has_subid_entry(valid, Some("other"), "1001"));
    assert!(!has_subid_entry(valid, Some("zero"), "1002"));
    assert!(!has_subid_entry(valid, Some("missing"), "1003"));
    assert!(!has_subid_entry("", Some("niteris"), "1000"));
}

#[test]
fn layout_stays_under_state_dir_for_short_paths_and_shortens_deep_socket_paths() {
    let short = Path::new("/tmp/bosn");
    let layout = RootlessLayout::for_state_dir(short, "1000");
    assert_eq!(layout.root_dir, short.join("rootless-docker"));
    assert_eq!(layout.runtime_base, layout.root_dir);
    assert_eq!(layout.data_dir, short.join("rootless-docker/data"));
    assert_eq!(
        layout.socket_path,
        short.join("rootless-docker/docker.sock")
    );
    assert_eq!(
        layout.docker_host(),
        format!("unix://{}", layout.socket_path.display())
    );

    let deep = Path::new(
        "/tmp/very/deep/nested/workspace/state/directory/path/that/exceeds/unix/socket/limit",
    );
    let deep_layout = RootlessLayout::for_state_dir(deep, "1000");
    assert_eq!(deep_layout.root_dir, deep.join("rootless-docker"));
    assert_eq!(deep_layout.data_dir, deep.join("rootless-docker/data"));
    assert_ne!(deep_layout.runtime_base, deep_layout.root_dir);
    assert!(
        deep_layout
            .exec_dir
            .join("containerd/containerd.sock")
            .as_os_str()
            .len()
            <= 96
    );
}

#[test]
fn command_spec_sets_isolated_flags_and_environment() {
    let layout = RootlessLayout::for_state_dir(Path::new("/tmp/bosn-state"), "1000");
    let launcher = RootlessLauncher::Script {
        script: PathBuf::from("/usr/bin/dockerd-rootless.sh"),
        extra_path_dirs: vec![PathBuf::from("/nix/store/rk/bin")],
    };
    let base_path = std::ffi::OsString::from("/usr/bin:/bin");
    let spec = build_rootless_command(
        &launcher,
        &layout,
        Some(&base_path),
        &[PathBuf::from("/run/wrappers/bin")],
    );
    assert_eq!(spec.program, PathBuf::from("/usr/bin/dockerd-rootless.sh"));
    let args: Vec<String> = spec
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        vec![
            format!("--host=unix://{}", layout.socket_path.display()),
            format!("--data-root={}", layout.data_dir.display()),
            format!("--exec-root={}", layout.exec_dir.display()),
            format!("--pidfile={}", layout.pid_file.display()),
        ]
    );
    let env_map: std::collections::BTreeMap<String, String> = spec
        .env
        .iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    assert_eq!(
        env_map["XDG_RUNTIME_DIR"],
        layout.xdg_runtime_dir.to_string_lossy()
    );
    assert_eq!(
        env_map["DOCKERD_ROOTLESS_ROOTLESSKIT_STATE_DIR"],
        layout.rootlesskit_state_dir.to_string_lossy()
    );
    assert_eq!(
        env_map["CONTAINERD_ROOTLESS_ROOTLESSKIT_STATE_DIR"],
        layout.containerd_rootless_dir.to_string_lossy()
    );
    assert!(env_map["PATH"].contains("/nix/store/rk/bin"));
    assert!(env_map["PATH"].contains("/run/wrappers/bin"));
}

#[test]
fn persisted_state_requires_live_pid_and_existing_socket() {
    let dir = tempfile::tempdir().unwrap();
    let layout = RootlessLayout::for_state_dir(dir.path(), "1000");
    fs::create_dir_all(&layout.root_dir).unwrap();
    fs::create_dir_all(&layout.runtime_base).unwrap();
    fs::write(&layout.socket_path, "").unwrap();

    let live = ActiveSelfHealState::new("docker0", &layout, std::process::id());
    write_state_atomic(&layout.state_file, &live).unwrap();
    let observed = read_active_state(dir.path()).unwrap();
    assert_eq!(observed.broken_bridge, "docker0");
    assert_eq!(observed.pid, std::process::id());
    assert!(
        observed
            .remediation
            .contains("sudo systemctl restart docker")
    );

    // Missing socket invalidates state.
    fs::remove_file(&layout.socket_path).unwrap();
    assert!(read_active_state(dir.path()).is_none());

    // Dead/zero PID invalidates state even if socket exists.
    fs::write(&layout.socket_path, "").unwrap();
    let dead = ActiveSelfHealState::new("docker0", &layout, 0);
    write_state_atomic(&layout.state_file, &dead).unwrap();
    assert!(read_active_state(dir.path()).is_none());
}

#[test]
fn bridge_error_watcher_handles_chunked_stderr_and_ignores_benign_output() {
    let watcher = BridgeErrorWatcher::new();
    watcher.observe(&EngineEvent::Stdout(b"Step 1/2 : FROM alpine\n".to_vec()));
    watcher.observe(&EngineEvent::Stderr(
        b"failed to create endpoint abc on network bridge: adding inter".to_vec(),
    ));
    watcher.observe(&EngineEvent::Stderr(
        b"face veth123 to bridge docker0 failed: Device does not exist\n".to_vec(),
    ));
    assert_eq!(
        watcher.finish(),
        Some(MissingBridgeError {
            bridge: "docker0".into()
        })
    );

    let clean = BridgeErrorWatcher::new();
    clean.observe(&EngineEvent::Stdout(
        b"Successfully built 123456\n".to_vec(),
    ));
    assert_eq!(clean.finish(), None);
}

#[test]
fn self_heal_policy_and_warnings_are_explicit_and_actionable() {
    assert!(self_heal_enabled_from_value(None));
    assert!(self_heal_enabled_from_value(Some("1")));
    assert!(self_heal_enabled_from_value(Some("true")));
    for disabled in ["0", "false", "FALSE", "off", "no", "disabled"] {
        assert!(!self_heal_enabled_from_value(Some(disabled)), "{disabled}");
    }

    let warn = activation_warning("docker0", "unix:///tmp/r/docker.sock", 4242);
    assert!(warn.contains("docker0"));
    assert!(warn.contains("unix:///tmp/r/docker.sock"));
    assert!(warn.contains("4242"));
    assert!(warn.contains("sudo systemctl restart docker"));

    let fail = unavailable_warning("docker0", "missing rootlesskit");
    assert!(fail.contains("docker0"));
    assert!(fail.contains("missing rootlesskit"));
    assert!(fail.contains("sudo systemctl restart docker"));
}

#[cfg(unix)]
#[test]
fn stop_process_terminates_managed_child_cleans_socket_and_preserves_data() {
    use std::os::unix::process::CommandExt;

    let dir = tempfile::tempdir().unwrap();
    let layout = RootlessLayout::for_state_dir(dir.path(), "1000");
    fs::create_dir_all(&layout.data_dir).unwrap();
    fs::create_dir_all(&layout.runtime_base).unwrap();
    let marker = layout.data_dir.join("cache-marker");
    fs::write(&marker, "preserved").unwrap();
    fs::write(&layout.socket_path, "").unwrap();

    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", "sleep 30"]).process_group(0);
    let child = cmd.spawn().unwrap();
    let pid = child.id();
    assert!(is_pid_alive(pid));
    let state = ActiveSelfHealState::new("docker0", &layout, pid);
    write_state_atomic(&layout.state_file, &state).unwrap();

    stop_process_sync(RootlessProcess {
        child: Some(child),
        pid,
        layout: layout.clone(),
    });

    assert!(!is_pid_alive(pid));
    assert!(!layout.state_file.exists());
    assert!(!layout.socket_path.exists());
    assert_eq!(fs::read_to_string(&marker).unwrap(), "preserved");
}

#[test]
fn diagnostic_serializes_active_and_host_missing_shapes() {
    let active = SelfHealDiagnostic::Active {
        mode: "rootless".into(),
        broken_bridge: "docker0".into(),
        docker_host: "unix:///tmp/bosn/rootless-docker/docker.sock".into(),
        pid: 4242,
        remediation: bosn_engine::missing_bridge_remediation("docker0"),
    };
    let active_json = serde_json::to_value(&active).unwrap();
    assert_eq!(active_json["status"], "active");
    assert_eq!(active_json["mode"], "rootless");
    assert_eq!(active_json["broken_bridge"], "docker0");
    assert_eq!(active_json["pid"], 4242);

    let missing = SelfHealDiagnostic::HostBridgeMissing {
        broken_bridge: "docker0".into(),
        remediation: bosn_engine::missing_bridge_remediation("docker0"),
    };
    let missing_json = serde_json::to_value(&missing).unwrap();
    assert_eq!(missing_json["status"], "host_bridge_missing");
    assert_eq!(missing_json["broken_bridge"], "docker0");
}

#[test]
fn docker_api_prefers_active_self_heal_override() {
    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            bosn_engine::set_active_docker_host_override(None);
        }
    }
    let _reset = ResetGuard;

    let path = "/tmp/bosn-unit-override-test/docker.sock";
    bosn_engine::set_active_docker_host_override(Some(format!("unix://{path}")));
    let api = crate::docker_api::DockerApi::from_environment().unwrap();
    assert_eq!(api.socket(), Path::new(path));
}

#[test]
fn run_with_retry_passes_through_unrelated_errors_and_annotates_disabled_bridge_error() {
    let dir = tempfile::tempdir().unwrap();
    let self_heal = DockerSelfHeal::new(dir.path().to_path_buf());
    let runtime = kernal_api::async_engine::RuntimeBuilder::current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.run(async {
        let (tx, _rx) = kernal_api::async_engine::channel(8);
        let logs = crate::raw_run_log::JobLogSink::transient(tx);

        let unrelated: Result<(), String> = self_heal
            .run_with_retry(&logs, |_| async { Err("ordinary compile error".into()) })
            .await;
        assert_eq!(unrelated.unwrap_err(), "ordinary compile error");

        let bridge_err: Result<(), String> = self_heal
            .run_with_retry(&logs, |watcher| async move {
                watcher.observe(&EngineEvent::Stderr(
                    b"adding interface veth1 to bridge docker0 failed: Device does not exist\n"
                        .to_vec(),
                ));
                Err("Docker build failed: command exited with status 1".into())
            })
            .await;
        let msg = bridge_err.unwrap_err();
        assert!(msg.contains("Docker build failed"), "{msg}");
        assert!(msg.contains("self-healing is disabled"), "{msg}");
    });
}
