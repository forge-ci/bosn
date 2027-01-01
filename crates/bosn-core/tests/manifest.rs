use bosn_core::{ManifestRoots, Retention, Scope, parse_manifest_toml};

fn roots() -> ManifestRoots {
    ManifestRoots::new("source.toml", "assets/root", "workspace/root")
}

#[test]
fn roots_are_three_distinct_opaque_inputs() {
    let manifest = parse_manifest_toml("[stack.a]\nimage='x'", roots()).unwrap();
    assert_eq!(manifest.roots.source_provenance, "source.toml");
    assert_eq!(manifest.roots.materialization_root, "assets/root");
    assert_eq!(manifest.roots.workspace_root, "workspace/root");
}

#[test]
fn repository_and_workspace_mount_fixtures_parse_without_path_observation() {
    let bosn = parse_manifest_toml(include_str!("../../../bosn.toml"), roots()).unwrap();
    assert_eq!(bosn.default_stack().unwrap().name, "test");
    let mounted = parse_manifest_toml(
        "[stack.perf]\nimage='example.invalid/perf@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\nworkdir='/repo'\n[stack.perf.mounts.repo]\nsource='.'\ndestination='/repo'\nreadonly=true",
        roots(),
    )
    .unwrap();
    assert_eq!(
        mounted.stack("perf").unwrap().workdir.as_deref(),
        Some("/repo")
    );
}

#[test]
fn schema_selection_and_volume_defaults_are_strict() {
    let manifest = parse_manifest_toml("[stack.a]\nimage='x'\ndefault=true\n[stack.a.volumes]\ncache={}\npin={scope='machine',retention='pinned'}\n[task.fallback]\ncmd='x'", roots()).unwrap();
    assert_eq!(manifest.default_stack().unwrap().name, "a");
    assert_eq!(manifest.task("fallback").unwrap().stack, "a");
    assert_eq!(manifest.stack("a").unwrap().volumes[0].scope, Scope::Spec);
    assert_eq!(
        manifest.stack("a").unwrap().volumes[0].mount_at(),
        "/bosn/cache"
    );
    assert_eq!(
        manifest.stack("a").unwrap().volumes[1].retention,
        Retention::Pinned
    );
    assert!(
        parse_manifest_toml(
            "[stack.a]\nimage='x'\ndefault=true\n[stack.b]\nimage='y'\ndefault=true",
            roots()
        )
        .unwrap()
        .default_stack()
        .is_err()
    );
    for invalid in [
        "stakc={}\n[stack.a]\nimage='x'",
        "[stack.a]\nimage='x'\nunknown=1",
        "[stack.a]\nimage='x'\n[task.t]\ncmd='x'\nunknown=1",
        "[stack.a]\nimage=true",
        "[stack.a]\nimage='x'\ndefault='false'",
        "[stack.a]\nimage='x'\n[task.t]\ncmd=true",
    ] {
        assert!(parse_manifest_toml(invalid, roots()).is_err(), "{invalid}");
    }
}

#[test]
fn destinations_guests_and_image_dockerfile_contracts_are_explicit() {
    for destination in [
        "/",
        "/bosn",
        "//bosn/cache",
        "/x/../bosn/cache",
        "/bosn-daemon",
        "/bosn-daemon/heartbeat/x",
    ] {
        let source = format!(
            "[stack.a]\nimage='x'\n[stack.a.mounts.x]\nsource='.'\ndestination='{destination}'"
        );
        assert!(
            parse_manifest_toml(&source, roots()).is_err(),
            "{destination}"
        );
    }
    assert!(parse_manifest_toml("[stack.a]\nimage='x'\nworkdir='/'", roots()).is_ok());
    assert!(parse_manifest_toml("[stack.a]\nimage='x'\ndockerfile='Dockerfile'", roots()).is_ok());
    let guest = parse_manifest_toml(
        "[stack.m]\nimage='x'\nkind='macos-x64-guest'\nacknowledge_macos_license=true",
        roots(),
    )
    .unwrap();
    assert_eq!(
        guest.stack("m").unwrap().guest.as_ref().unwrap().ssh_port,
        2222
    );
    for invalid in [
        "[stack.m]\nimage='x'\nkind='macos-x64-guest'",
        "[stack.m]\nimage='x'\nkind='macos-x64-guest'\nacknowledge_macos_license=true\n[stack.m.mounts.a]\nsource='.'\ndestination='/a'",
        "[stack.m]\nimage='x'\nkind='macos-x64-guest'\nacknowledge_macos_license=true\n[stack.m.guest]\nssh_port=65536",
    ] {
        assert!(parse_manifest_toml(invalid, roots()).is_err());
    }
}

#[test]
fn task_secrets_are_declared_by_name_only() {
    let manifest = parse_manifest_toml(
        "[stack.a]\nimage='x'\n[task.ci]\ncmd='true'\nsecrets=['github_token']\n[task.plain]\ncmd='true'\n",
        roots(),
    )
    .unwrap();
    assert_eq!(manifest.task("ci").unwrap().secrets, vec!["github_token"]);
    assert!(manifest.task("plain").unwrap().secrets.is_empty());
    for bad in [
        "secrets='github_token'",
        "secrets=['unknown']",
        "secrets=['github_token','github_token']",
        "secrets=[1]",
        "secrets=['/home/me/token']",
    ] {
        let source = format!("[stack.a]\nimage='x'\n[task.ci]\ncmd='true'\n{bad}\n");
        assert!(parse_manifest_toml(&source, roots()).is_err(), "{bad}");
    }
}

#[test]
fn task_github_api_proxy_is_opt_in_and_carries_no_value() {
    let manifest = parse_manifest_toml(
        "[stack.a]\nimage='x'\n[task.ci]\ncmd='true'\ngithub_api='proxy'\n[task.plain]\ncmd='true'\n",
        roots(),
    )
    .unwrap();
    assert!(manifest.task("ci").unwrap().github_api_proxy);
    assert!(!manifest.task("plain").unwrap().github_api_proxy);
    for bad in [
        "github_api=true",
        "github_api='token'",
        "github_api='http://127.0.0.1:1'",
        "github_api=['proxy']",
    ] {
        let source = format!("[stack.a]\nimage='x'\n[task.ci]\ncmd='true'\n{bad}\n");
        assert!(parse_manifest_toml(&source, roots()).is_err(), "{bad}");
    }
}

#[test]
fn job_caches_are_validated_and_default_to_exclusive_repo_scope() {
    let manifest = parse_manifest_toml(
        r#"
[stack.ci]
image = "docker@sha256:0000000000000000000000000000000000000000000000000000000000000000"
[stack.ci.job_caches.toolcache]
volume = "act-toolcache"
scope = "machine"
replicas = 2
[stack.ci.job_caches.cargo]
destination = "/root/.cargo/registry/"
mode = "shared"
"#,
        roots(),
    )
    .unwrap();
    let caches = &manifest.stack("ci").unwrap().job_caches;
    assert_eq!(caches.len(), 2);
    let cargo = caches.iter().find(|c| c.name == "cargo").unwrap();
    assert_eq!(cargo.destination.as_deref(), Some("/root/.cargo/registry"));
    assert_eq!(
        (cargo.scope.as_str(), cargo.mode.as_str()),
        ("repo", "shared")
    );
    let toolcache = caches.iter().find(|c| c.name == "toolcache").unwrap();
    assert_eq!(toolcache.volume.as_deref(), Some("act-toolcache"));
    assert_eq!(toolcache.replicas, 2);
    assert_eq!(toolcache.mode, "exclusive");

    for (body, needle) in [
        (
            "[stack.ci.job_caches.x]\nscope = \"machine\"",
            "must set `volume`",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"a/b\"",
            "Docker volume name",
        ),
        (
            "[stack.ci.job_caches.x]\ndestination = \"rel\"",
            "absolute path",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"v\"\nscope = \"galaxy\"",
            "`scope`",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"v\"\nmode = \"rw\"",
            "`mode`",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"v\"\nreplicas = 0",
            "1..=64",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"v\"\nmode = \"shared\"\nreplicas = 2",
            "only to exclusive",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"v\"\nbogus = 1",
            "unknown key",
        ),
        (
            "[stack.ci.job_caches.x]\nvolume = \"v\"\n[stack.ci.job_caches.y]\nvolume = \"v\"",
            "same volume",
        ),
        (
            "[stack.ci.job_caches.\"bad name\"]\nvolume = \"v\"",
            "cache name",
        ),
    ] {
        let text = format!(
            "[stack.ci]\nimage = \"docker@sha256:0000000000000000000000000000000000000000000000000000000000000000\"\n{body}\n"
        );
        let error = parse_manifest_toml(&text, roots()).unwrap_err().to_string();
        assert!(error.contains(needle), "{body}: {error}");
    }
}

fn one_mount(keys: &str) -> Result<bosn_core::manifest::Mount, bosn_core::ManifestError> {
    let source = format!(
        "[stack.a]\nimage='x'\n[stack.a.volumes.up]\n[stack.a.mounts.src]\nsource='.'\ndestination='/src'\n{keys}"
    );
    parse_manifest_toml(&source, roots()).map(|m| m.stack("a").unwrap().mounts[0].clone())
}

#[test]
fn mount_mode_parses_with_its_readonly_alias() {
    use bosn_core::manifest::{MountMode, OverlayUpper};
    assert_eq!(one_mount("").unwrap().mode, MountMode::Rw);
    assert_eq!(one_mount("mode='rw'").unwrap().mode, MountMode::Rw);
    assert_eq!(one_mount("mode='ro'").unwrap().mode, MountMode::Ro);
    assert_eq!(one_mount("readonly=true").unwrap().mode, MountMode::Ro);
    assert_eq!(one_mount("readonly=false").unwrap().mode, MountMode::Rw);
    assert_eq!(
        one_mount("mode='ro'\nreadonly=true").unwrap().mode,
        MountMode::Ro
    );
    let overlay = one_mount("mode='overlay'").unwrap();
    assert_eq!(overlay.mode, MountMode::Overlay);
    assert_eq!(overlay.upper, Some(OverlayUpper::Tmpfs));
    assert_eq!(
        one_mount("mode='overlay'\nupper='up'").unwrap().upper,
        Some(OverlayUpper::Volume("up".into()))
    );
    assert_eq!(one_mount("").unwrap().upper, None);
}

#[test]
fn mount_mode_conflicts_and_invalid_values_are_refused() {
    for keys in [
        "mode='ro'\nreadonly=false",
        "mode='rw'\nreadonly=true",
        "mode='overlay'\nreadonly=true",
        "mode='bind'",
        "mode=1",
        "upper='tmpfs'",
        "mode='ro'\nupper='up'",
        "mode='overlay'\nupper='missing'",
        "mode='overlay'\nupper=3",
        "propagation='shared'",
    ] {
        assert!(one_mount(keys).is_err(), "{keys} parsed");
    }
}

#[test]
fn volume_mode_defaults_by_scope_and_rejects_unknown_values() {
    use bosn_core::manifest::VolumeMode;
    let parse = |body: &str| {
        parse_manifest_toml(
            &format!("[stack.a]\nimage='x'\n[stack.a.volumes.v]\n{body}"),
            roots(),
        )
        .map(|m| m.stack("a").unwrap().volumes[0].mode)
    };
    assert_eq!(parse("").unwrap(), VolumeMode::Exclusive);
    assert_eq!(parse("scope='stack'").unwrap(), VolumeMode::Exclusive);
    assert_eq!(parse("scope='machine'").unwrap(), VolumeMode::Shared);
    assert_eq!(
        parse("scope='machine'\nmode='exclusive'").unwrap(),
        VolumeMode::Exclusive
    );
    assert_eq!(
        parse("scope='stack'\nmode='shared'").unwrap(),
        VolumeMode::Shared
    );
    assert!(parse("mode='locked'").is_err());
    assert!(parse("replicas=2").is_err());
}

#[test]
fn task_keep_and_default_target_volume_are_typed_booleans() {
    let parse = |stack: &str, task: &str| {
        parse_manifest_toml(
            &format!("[stack.a]\nimage='x'\n{stack}\n[task.t]\ncmd='x'\n{task}"),
            roots(),
        )
    };
    let plain = parse("", "").unwrap();
    assert!(!plain.task("t").unwrap().keep);
    assert!(plain.stack("a").unwrap().default_target_volume);
    let set = parse("default_target_volume=false", "keep=true").unwrap();
    assert!(set.task("t").unwrap().keep);
    assert!(!set.stack("a").unwrap().default_target_volume);
    assert!(parse("", "keep='yes'").is_err());
    assert!(parse("default_target_volume='no'", "").is_err());
    assert!(parse("", "ephemeral=true").is_err());
}

#[test]
fn task_cpu_requests_are_typed_and_unknown_keys_stay_rejected() {
    for value in ["2", "0.25", "\"auto\""] {
        let text =
            format!("[stack.dev]\nimage = 'test'\n[task.test]\ncmd = 'true'\ncpus = {value}");
        assert!(
            parse_manifest_toml(&text, roots()).unwrap().tasks["test"]
                .cpus
                .is_some()
        );
    }
    for setting in [
        "cpus = 0",
        "cpus = -1",
        "cpus = nan",
        "cpus = 'bad'",
        "cpu = 2",
    ] {
        let text = format!("[stack.dev]\nimage = 'test'\n[task.test]\ncmd = 'true'\n{setting}");
        assert!(
            parse_manifest_toml(&text, roots())
                .unwrap_err()
                .0
                .contains("task.test")
        );
    }
}

#[test]
fn a_task_can_name_a_compose_service_instead_of_a_stack() {
    let parsed = parse_manifest_toml(
        "[task.e2e]\ncompose = 'deploy/compose.yaml'\nservice = 'tests'\nargs = false\n",
        roots(),
    )
    .unwrap();
    assert!(parsed.stacks.is_empty() && parsed.tasks.is_empty());
    let task = &parsed.compose_tasks["e2e"];
    assert_eq!(
        (task.compose.as_str(), task.service.as_str(), task.args),
        ("deploy/compose.yaml", "tests", false)
    );

    for (body, expected) in [
        ("compose = 'c.yaml'", "service"),
        ("service = 'tests'", "needs `compose`"),
        (
            "compose = '../c.yaml'\nservice = 'tests'",
            "inside the manifest",
        ),
        (
            "compose = '/c.yaml'\nservice = 'tests'",
            "inside the manifest",
        ),
        ("compose = 'c.yaml'\nservice = ''", "must set `service`"),
        (
            "compose = 'c.yaml'\nservice = 'tests'\ncmd = 'x'",
            "unknown key \"cmd\"",
        ),
        (
            "compose = 'c.yaml'\nservice = 'tests'\nstack = 'x'",
            "unknown key \"stack\"",
        ),
    ] {
        let error = parse_manifest_toml(&format!("[task.e2e]\n{body}\n"), roots())
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{body}: {error}");
    }
}

fn ports(list: &str) -> Result<Vec<String>, String> {
    parse_manifest_toml(&format!("[stack.a]\nimage='x'\nports={list}"), roots())
        .map_err(|error| error.to_string())
        .map(|manifest| {
            manifest.stacks["a"]
                .ports
                .iter()
                .map(bosn_core::manifest::StackPort::docker_value)
                .collect()
        })
}

#[test]
fn stack_ports_bind_loopback_unless_an_address_is_given() {
    assert_eq!(
        ports("['8080:80', '90', '127.0.0.1::91', '0.0.0.0:53:53/udp', '[::1]:92:92']").unwrap(),
        [
            "127.0.0.1:8080:80/tcp",
            "127.0.0.1::90/tcp",
            "127.0.0.1::91/tcp",
            "0.0.0.0:53:53/udp",
            "[::1]:92:92/tcp",
        ]
    );
    assert!(ports("[]").unwrap().is_empty());
    // One container port may be reachable at two addresses, and tcp and udp do not collide.
    assert!(ports("['8080:80', '8081:80', '8080:80/udp', '80', '80/udp']").is_ok());
}

#[test]
fn stack_ports_refuse_what_they_cannot_represent() {
    for (list, expected) in [
        ("'8080:80'", "must be an array of strings"),
        ("[8080]", "must be an array of strings"),
        ("['']", "is not [[address:]host:]container"),
        ("['0:80']", "is not [[address:]host:]container"),
        ("['70000']", "is not [[address:]host:]container"),
        ("[':80']", "is not [[address:]host:]container"),
        ("['localhost:80:80']", "is not [[address:]host:]container"),
        ("['80/sctp']", "is not [[address:]host:]container"),
        ("['1:2:3:4']", "is not [[address:]host:]container"),
        ("['8000-8001:80-81']", "is a range"),
        ("['8000-8001:80']", "is a range"),
        ("['8080:80', '8080:81']", "both use host port 8080/tcp"),
        (
            "['8080:80', '0.0.0.0:8080:80']",
            "both use host port 8080/tcp",
        ),
        ("['80', '127.0.0.1::80']", "declared twice"),
    ] {
        let error = ports(list).unwrap_err();
        assert!(error.contains("[stack.a]"), "{list}: {error}");
        assert!(error.contains(expected), "{list}: {error}");
    }
    let many: Vec<String> = (1..=65).map(|port| format!("'{port}'")).collect();
    let error = ports(&format!("[{}]", many.join(","))).unwrap_err();
    assert!(error.contains("at most 64"), "{error}");

    let guest = "[stack.g]\nimage='x'\nkind='macos-x64-guest'\nacknowledge_macos_license=true\nports=['80']";
    let error = parse_manifest_toml(guest, roots()).unwrap_err().to_string();
    assert!(error.contains("ssh_port"), "{error}");
}
