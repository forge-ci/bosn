//! An image `VOLUME` the plan does not mount is refused before anything is created.
use super::*;

fn ensure(engine: &FakeEngine, plan: &SetupPlan) -> Result<SetupEnsureResult, SetupEnsureError> {
    let cancellation = CancellationSource::new();
    run(
        engine,
        plan,
        &plan.workspace_root,
        &prepared(plan),
        &cancellation.token(),
        RunOptions::streaming(Duration::from_secs(2), 8192),
    )
}

fn manifest_plan(workspace: &Path) -> SetupPlan {
    let mut plan = plan(workspace);
    plan.app.workdir = None;
    plan.app.command = Some(crate::MANIFEST_LINUX_IDLE_COMMAND.into());
    plan.manifest_keepalive = true;
    plan
}

#[test]
fn an_undeclared_image_volume_is_named_before_any_mutation() {
    let workspace = tempfile::tempdir().unwrap();
    let mut engine = FakeEngine::with_results([absent()]);
    engine.image_volumes = serde_json::json!({"/opt/data": {}, "/var/lib/app.d/": {}});
    let error = ensure(&engine, &manifest_plan(workspace.path())).unwrap_err();
    let text = error.to_string();
    for expected in [
        "[stack.<name>.volumes]",
        r#"data = { scope = "stack", destination = "/opt/data" }"#,
        r#"app-d = { scope = "stack", destination = "/var/lib/app.d" }"#,
    ] {
        assert!(text.contains(expected), "{expected} missing from: {text}");
    }
    assert!(matches!(
        engine.calls.lock().unwrap().as_slice(),
        [
            SetupEnsureCommand::Inspect { .. },
            SetupEnsureCommand::ImageInspect { .. }
        ]
    ));
}

#[test]
fn a_setup_document_is_pointed_at_a_workspace_mount() {
    let workspace = tempfile::tempdir().unwrap();
    let mut plan = plan(workspace.path());
    plan.app.workdir = None;
    let mut engine = FakeEngine::with_results([absent()]);
    engine.image_volumes = serde_json::json!({"/opt/data": {}});
    let text = ensure(&engine, &plan).unwrap_err().to_string();
    assert!(text.contains("/opt/data"), "{text}");
    assert!(text.contains("[[app.mount]]"), "{text}");
    assert!(!text.contains("[stack."), "{text}");
}

#[test]
fn a_container_left_by_an_older_daemon_gets_the_same_explanation() {
    let workspace = tempfile::tempdir().unwrap();
    let plan = manifest_plan(workspace.path());
    let mut left = observed(&plan, false);
    left.configuration["Config"]["Volumes"] = serde_json::json!({"/opt/data": {}});
    let mut engine = FakeEngine::with_results([Ok(SetupEnsureResponse::Inspection(
        Some(left),
        result(0, [], []),
    ))]);
    engine.image_volumes = serde_json::json!({"/opt/data": {}});
    let text = ensure(&engine, &plan).unwrap_err().to_string();
    assert!(text.contains("/opt/data"), "{text}");
}

#[test]
fn a_mount_at_the_image_volume_satisfies_it_in_any_spelling() {
    let workspace = tempfile::tempdir().unwrap();
    let mut plan = manifest_plan(workspace.path());
    plan.app.mounts[0].target = "/opt/data".into();
    let derived = derive_creation(&plan, &plan.workspace_root, &prepared(&plan)).unwrap();
    for spelling in ["/opt/data", "/opt/data/", "/opt/./data"] {
        let mut image = fixture_image();
        image["Config"]["Volumes"] = serde_json::json!({spelling: {}});
        assert!(verify_image_volumes(&derived, &image).is_ok(), "{spelling}");
    }
}
