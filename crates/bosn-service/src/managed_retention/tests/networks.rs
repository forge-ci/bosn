//! Owned networks through a whole retention pass, against a shell standing in for Docker.

use super::*;

const REGISTRY_ID: &str = "11111111-2222-4333-8444-555555555555";
const SCRIPT: &str = r#"
case "$1 $2" in
  "network ls") echo net-id; exit 0 ;;
  "network inspect")
    if [ -f "$FD_STATE/gone" ]; then
      echo '[]'; echo 'Error response from daemon: network net-id not found' >&2; exit 1
    fi
    printf '%s' "$FD_NETWORK"; exit 0 ;;
  "network rm") printf '%s\n' "$*" >> "$FD_STATE/removed"; exit 0 ;;
esac
if [ "$1" = "ps" ]; then
  case "$*" in
    *network=net-id*)
      n=$(cat "$FD_STATE/reads" 2>/dev/null || echo 0); n=$((n + 1))
      printf '%s' "$n" > "$FD_STATE/reads"
      [ -f "$FD_STATE/unreadable" ] && exit 9
      [ -f "$FD_STATE/attach-at-$n" ] && echo container-id ;;
  esac
fi
exit 0
"#;

fn pass(name: &str, registry: &str, created: &str, files: &[&str]) -> (u64, String) {
    let dir = std::env::temp_dir().join(format!("bosn-networks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    bosn_registry::Registry::create_writer(dir.join("registry.sqlite3"), REGISTRY_ID).unwrap();
    for file in files {
        std::fs::write(dir.join(file), "").unwrap();
    }
    let labels: BTreeMap<&str, &str> = bosn_core::REQUIRED_LABELS
        .into_iter()
        .map(|key| match key {
            bosn_core::LABEL_REGISTRY => (key, registry),
            bosn_core::LABEL_KIND => (key, "network"),
            bosn_core::LABEL_SCOPE => (key, "stack"),
            bosn_core::LABEL_WORKSPACE => (key, "/w"),
            _ => (key, "1"),
        })
        .collect();
    let document = serde_json::json!([{
        "Id": "net-id", "Name": "project_default", "Created": created, "Labels": labels,
    }]);
    let engine = DockerEngine::synthetic_for_test("/bin/sh", ["-c", SCRIPT, "fake-docker"])
        .env("FD_STATE", dir.as_os_str())
        .env("FD_NETWORK", document.to_string());
    let outcome =
        retention_with_backing_disk(&engine, &dir, RetentionPolicy::default(), true, None);
    assert_eq!(outcome.summary.refused, None);
    let removed = std::fs::read_to_string(dir.join("removed")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    (outcome.summary.removed, removed)
}

const OLD: &str = "2020-01-01T00:00:00.123456789-08:00";

#[test]
fn an_idle_owned_network_is_removed_by_its_id() {
    assert_eq!(
        pass("idle", REGISTRY_ID, OLD, &[]),
        (1, "network rm net-id\n".into())
    );
}

#[test]
fn a_foreign_attached_or_unreadable_network_is_kept() {
    let kept = (0, String::new());
    let foreign = "99999999-2222-4333-8444-555555555555";
    assert_eq!(pass("foreign", foreign, OLD, &[]), kept);
    assert_eq!(pass("attached", REGISTRY_ID, OLD, &["attach-at-1"]), kept);
    assert_eq!(pass("unreadable", REGISTRY_ID, OLD, &["unreadable"]), kept);
}

#[test]
fn a_container_attached_after_the_plan_keeps_its_network() {
    assert_eq!(
        pass("raced", REGISTRY_ID, OLD, &["attach-at-2"]),
        (0, String::new())
    );
}

#[test]
fn a_network_younger_than_the_idle_floor_is_kept() {
    // The future is clamped to age zero, as a clock step would produce.
    assert_eq!(
        pass("young", REGISTRY_ID, "2999-01-01T00:00:00Z", &[]),
        (0, String::new())
    );
}

#[test]
fn a_network_that_vanished_is_not_an_unreadable_one() {
    assert_eq!(
        pass("gone", REGISTRY_ID, OLD, &["gone"]),
        (0, String::new())
    );
}
