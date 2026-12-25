use super::*;

fn state(status: &str, exit_code: i32, health: Option<&str>) -> ContainerState {
    ContainerState {
        status: status.into(),
        exit_code,
        health: health.map(|status| Health {
            status: status.into(),
        }),
    }
}

#[test]
fn docker_state_documents_parse_with_and_without_health() {
    let plain: ContainerState =
        serde_json::from_str(r#"{"Status":"exited","Running":false,"ExitCode":3}"#).unwrap();
    assert!(plain.finished() && plain.health.is_none() && plain.exit_code == 3);
    let healthy: ContainerState = serde_json::from_str(
        r#"{"Status":"running","ExitCode":0,"Health":{"Status":"healthy","Log":[]}}"#,
    )
    .unwrap();
    assert_eq!(Condition::Healthy.met(&healthy), Ok(true));
}

#[test]
fn a_condition_is_met_pending_or_impossible() {
    use Condition::{Completed, Healthy, Ready, Started};
    let running = state("running", 0, None);
    let starting = state("running", 0, Some("starting"));
    let healthy = state("running", 0, Some("healthy"));
    let sick = state("running", 0, Some("unhealthy"));
    let done = state("exited", 0, None);
    let failed = state("exited", 4, None);
    for (condition, state, expected) in [
        (Started, &running, Some(true)),
        (Started, &failed, Some(true)),
        (Healthy, &starting, Some(false)),
        (Healthy, &healthy, Some(true)),
        (Healthy, &sick, None),
        (Healthy, &running, None),
        (Healthy, &done, None),
        (Completed, &running, Some(false)),
        (Completed, &healthy, Some(false)),
        (Completed, &done, Some(true)),
        (Completed, &failed, None),
        (Ready, &running, Some(true)),
        (Ready, &starting, Some(false)),
        (Ready, &healthy, Some(true)),
        (Ready, &sick, None),
        (Ready, &done, Some(true)),
        (Ready, &failed, None),
    ] {
        assert_eq!(
            condition.met(state).ok(),
            expected,
            "{condition:?} {state:?}"
        );
    }
}

#[test]
fn a_prefix_marks_lines_not_chunks() {
    let mut prefix = LinePrefix::new("db");
    let mut text = prefix.apply(b"one\ntw");
    text.extend(prefix.apply(b"o\n"));
    text.extend(prefix.apply(b"three"));
    assert_eq!(
        String::from_utf8(text).unwrap(),
        "db | one\ndb | two\ndb | three"
    );
}
