//! #666 slice 3: `clean` and `wait` on the manifest app task wire (op 23).

use super::*;

/// Operation 23 as a client that predates #666 encodes it: no tags 30 and 31.
#[derive(prost::Message)]
struct LegacyAppTaskRequest {
    #[prost(uint32, tag = "1")]
    protocol_version: u32,
    #[prost(uint32, tag = "2")]
    operation: u32,
    #[prost(string, tag = "3")]
    workspace: String,
    #[prost(string, tag = "4")]
    stack: String,
    #[prost(string, tag = "9")]
    setup_config: String,
    #[prost(uint64, tag = "11")]
    setup_deadline_ms: u64,
    #[prost(uint32, tag = "12")]
    setup_output_limit: u32,
    #[prost(string, tag = "13")]
    setup_task_name: String,
}

fn legacy() -> LegacyAppTaskRequest {
    LegacyAppTaskRequest {
        protocol_version: PROTOCOL_VERSION,
        operation: 23,
        workspace: "/workspace".into(),
        stack: "app".into(),
        setup_config: "bosn.toml".into(),
        setup_deadline_ms: 1,
        setup_output_limit: 1,
        setup_task_name: "check".into(),
    }
}

fn request(clean: CleanScope, wait: bool) -> ManifestAppTaskJobRequest {
    ManifestAppTaskJobRequest {
        workspace: "/workspace".into(),
        manifest: "bosn.toml".into(),
        stack: "app".into(),
        task_name: "check".into(),
        deadline: Duration::from_secs(1),
        output_limit: 64,
        clean,
        wait,
    }
}

#[test]
fn an_old_client_without_clean_or_wait_reads_as_none_and_false() {
    let decoded = Request::decode(legacy().encode_to_vec().as_slice()).unwrap();
    assert_eq!(decoded.task_clean, 0);
    assert!(!decoded.task_wait);
    assert!(validate_manifest_app_task_request_wire(&decoded).is_ok());
    assert_eq!(
        CleanScope::from_wire_code(decoded.task_clean),
        Some(CleanScope::None)
    );
}

#[test]
fn clean_and_wait_round_trip_and_an_old_daemon_still_decodes_them() {
    for scope in [CleanScope::None, CleanScope::Checkout, CleanScope::All] {
        let sent = Request {
            task_clean: scope.wire_code(),
            task_wait: true,
            ..Request::decode(legacy().encode_to_vec().as_slice()).unwrap()
        };
        let bytes = sent.encode_to_vec();
        let decoded = Request::decode(bytes.as_slice()).unwrap();
        assert_eq!(CleanScope::from_wire_code(decoded.task_clean), Some(scope));
        assert!(decoded.task_wait);
        assert!(validate_manifest_app_task_request_wire(&decoded).is_ok());
        // An older daemon ignores the unknown tags and reads the same task.
        let old = LegacyAppTaskRequest::decode(bytes.as_slice()).unwrap();
        assert_eq!(old.setup_task_name, "check");
    }
    let bogus = Request {
        task_clean: 3,
        ..Request::decode(legacy().encode_to_vec().as_slice()).unwrap()
    };
    assert!(validate_manifest_app_task_request_wire(&bogus).is_err());
}

#[test]
fn a_default_request_keeps_its_job_digest() {
    let plain = request(CleanScope::None, false);
    assert_ne!(
        manifest_app_task_digest(&plain),
        manifest_app_task_digest(&request(CleanScope::All, false))
    );
    assert_ne!(
        manifest_app_task_digest(&plain),
        manifest_app_task_digest(&request(CleanScope::None, true))
    );
}

#[test]
fn the_executor_refuses_clean_and_wait_until_ephemeral_containers_land() {
    assert!(refuse_unimplemented_run_flags(&request(CleanScope::None, false)).is_ok());
    for (clean, wait) in [
        (CleanScope::Checkout, false),
        (CleanScope::All, false),
        (CleanScope::None, true),
    ] {
        assert_eq!(
            refuse_unimplemented_run_flags(&request(clean, wait)),
            Err(RUN_FLAGS_UNIMPLEMENTED.to_owned())
        );
    }
}
