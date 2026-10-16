//! `bosn purge` unit tests. A fake transport stands in for Docker: nothing here
//! touches the host's dockerd.

use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use super::{
    purge::{Summary, parse_args, purge},
    purge_exec::{CallOutcome, DockerTransport, Step, next_step},
    purge_plan::{Kind, Scope, Target, WAVES, select},
    purge_prompt::{Chooser, Decision, Key, Outcome, decide, decode_keys},
    purge_restart::{Restarter, daemon_state_dir, restart_argv, restart_refusal},
};

fn handles(targets: &[Target]) -> Vec<&str> {
    targets
        .iter()
        .map(|target| target.handle.as_str())
        .collect()
}

#[test]
fn bosn_scope_keeps_only_names_containing_bosn() {
    let listing = "a1\tbosn-v-1\nb2\tpostgres\nc3\tmy-bosn-ci\n\nd4\t<none>:<none>\n";
    assert_eq!(
        handles(&select(Scope::Bosn, Kind::Containers, listing)),
        ["bosn-v-1", "my-bosn-ci"]
    );
}

#[test]
fn bosn_scope_removes_images_by_tag_and_all_scope_by_id() {
    let listing = "sha1\tbosn/runner:1\nsha1\tother:latest\nsha2\t<none>:<none>\n";
    assert_eq!(
        handles(&select(Scope::Bosn, Kind::Images, listing)),
        ["bosn/runner:1"]
    );
    assert_eq!(
        handles(&select(Scope::All, Kind::Images, listing)),
        ["sha1", "sha2"]
    );
}

#[test]
fn all_scope_keeps_default_networks() {
    let listing = "n1\tbridge\nn2\thost\nn3\tnone\nn4\tproject_default\nn5\tbosn-net\n";
    assert_eq!(
        handles(&select(Scope::All, Kind::Networks, listing)),
        ["bosn-net", "project_default"]
    );
    assert_eq!(handles(&select(Scope::All, Kind::Volumes, "v\tv\n")), ["v"]);
    assert!(Scope::All.prunes_build_cache() && !Scope::Bosn.prunes_build_cache());
}

#[test]
fn waves_run_containers_first_and_images_last() {
    assert_eq!(WAVES[0], [Kind::Containers]);
    assert_eq!(WAVES[1], [Kind::Volumes, Kind::Networks]);
    assert_eq!(WAVES[2], [Kind::Images]);
}

#[test]
fn without_a_terminal_a_scope_is_never_guessed() {
    assert!(decide(None, true, false, false).is_err());
    assert!(decide(None, false, true, false).is_err());
    assert!(decide(Some(Scope::All), false, false, false).is_err());
    assert_eq!(
        decide(Some(Scope::Bosn), true, false, false),
        Ok(Decision::Run(Scope::Bosn))
    );
    assert_eq!(
        decide(Some(Scope::All), false, true, false),
        Ok(Decision::Run(Scope::All))
    );
    assert_eq!(
        decide(Some(Scope::All), false, false, true),
        Ok(Decision::Confirm(Scope::All))
    );
    assert_eq!(decide(None, false, false, true), Ok(Decision::Choose));
}

#[test]
fn arguments_parse_into_types() {
    let parse = |args: &[&str]| parse_args(args.iter().map(OsString::from));
    let parsed = parse(&["--scope", "bosn", "--yes", "--jobs", "8"]).unwrap();
    assert_eq!(parsed.scope, Some(Scope::Bosn));
    assert!(parsed.yes && !parsed.dry_run);
    assert_eq!(parsed.jobs, 8);
    assert_eq!(parse(&[]).unwrap().jobs, 32);
    assert!(parse(&["--scope", "everything"]).is_err());
    assert!(parse(&["--jobs", "0"]).is_err());
    assert!(parse(&["--yes", "--yes"]).is_err());
}

#[test]
fn the_chooser_defaults_to_bosn_and_docker() {
    let mut chooser = Chooser::default();
    assert_eq!(chooser.lines()[1], "  2) [*] bosn and docker");
    assert_eq!(chooser.press(Key::Up), Outcome::Pending);
    assert_eq!(chooser.press(Key::Enter), Outcome::Chosen(Scope::Bosn));
    assert_eq!(chooser.press(Key::Space), Outcome::Pending);
    assert_eq!(chooser.marked, 1);
    assert_eq!(chooser.press(Key::Digit(1)), Outcome::Chosen(Scope::Bosn));
    assert_eq!(chooser.press(Key::Quit), Outcome::Aborted);
    assert_eq!(
        decode_keys(b"\x1b[A\x1b[B 2\r"),
        [Key::Up, Key::Down, Key::Space, Key::Digit(2), Key::Enter]
    );
}

#[test]
fn a_wedged_dockerd_is_restarted_once() {
    assert_eq!(next_step(false, 0), Step::Done);
    assert_eq!(next_step(true, 0), Step::Restart);
    assert_eq!(next_step(true, 1), Step::GiveUp);
}

#[test]
fn daemon_command_lines_name_their_state_dir() {
    assert_eq!(
        daemon_state_dir("/s/daemon/bosn-daemon daemon serve --state-dir /home/u/.bosn"),
        Some(PathBuf::from("/home/u/.bosn"))
    );
    assert_eq!(
        daemon_state_dir("bosn daemon serve --state-dir /a b --runner-slots 2"),
        Some(PathBuf::from("/a b"))
    );
    assert_eq!(daemon_state_dir("bosn daemon stop --state-dir /x"), None);
    assert_eq!(daemon_state_dir("vim daemon.rs"), None);
}

#[test]
fn restart_uses_sudo_without_prompting_unless_root() {
    assert_eq!(restart_argv(true), ["systemctl", "restart", "docker"]);
    assert_eq!(restart_argv(false)[..2], ["sudo", "-n"]);
    assert!(
        restart_refusal("sudo: a password is required").contains("sudo systemctl restart docker")
    );
}

/// Answers listings from a script; the first `hang_first` calls naming `hang_on` hang.
struct FakeDocker {
    calls: Mutex<Vec<Vec<String>>>,
    hang_on: &'static str,
    hangs_left: AtomicUsize,
}

impl FakeDocker {
    fn new(hang_on: &'static str, hangs: usize) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            hang_on,
            hangs_left: AtomicUsize::new(hangs),
        }
    }

    fn removals(&self) -> Vec<String> {
        let removal_verbs = ["rm", "rmi"];
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| {
                removal_verbs.contains(&call[0].as_str()) || call.get(1).is_some_and(|v| v == "rm")
            })
            .map(|call| call.join(" "))
            .collect()
    }
}

impl DockerTransport for FakeDocker {
    fn call(&self, args: &[String], _deadline: Duration) -> CallOutcome {
        self.calls.lock().unwrap().push(args.to_vec());
        if args.iter().any(|arg| arg == self.hang_on)
            && self
                .hangs_left
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
        {
            return CallOutcome::Hung;
        }
        let listing = match args[0].as_str() {
            "ps" => "c1\tbosn-runner\n",
            "volume" if args[1] == "ls" => "bosn-v-1\tbosn-v-1\n",
            "network" if args[1] == "ls" => "n1\tbridge\nn2\tbosn-net\n",
            "images" => "i1\tbosn/act:1\ni2\tpostgres:16\n",
            _ => "",
        };
        CallOutcome::Ok(listing.to_owned())
    }
}

struct FakeRestarter(AtomicUsize);

impl Restarter for FakeRestarter {
    fn restart(&self) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn run_fake(docker: &FakeDocker, restarter: &FakeRestarter) -> Result<Summary, String> {
    purge(docker, restarter, Scope::Bosn, 4, false, &mut |_| {})
}

#[test]
fn removals_follow_the_waves() {
    let docker = FakeDocker::new("never", 0);
    let restarter = FakeRestarter(AtomicUsize::new(0));
    let summary = run_fake(&docker, &restarter).unwrap();
    assert_eq!(summary.removed, 4);
    assert_eq!(summary.restarts, 0);
    let removals = docker.removals();
    assert_eq!(removals[0], "rm -f bosn-runner");
    assert_eq!(removals[3], "rmi -f bosn/act:1");
    assert!(removals[1..3].contains(&"volume rm -f bosn-v-1".to_owned()));
    assert!(removals[1..3].contains(&"network rm bosn-net".to_owned()));
}

#[test]
fn a_hung_listing_restarts_dockerd_and_rediscovers() {
    let docker = FakeDocker::new("ps", 1);
    let restarter = FakeRestarter(AtomicUsize::new(0));
    let summary = run_fake(&docker, &restarter).unwrap();
    assert_eq!(restarter.0.load(Ordering::SeqCst), 1);
    assert_eq!(summary.restarts, 1);
    assert_eq!(summary.removed, 4);
}

#[test]
fn a_hung_removal_stops_the_waves_before_images() {
    let docker = FakeDocker::new("bosn-runner", 1);
    let restarter = FakeRestarter(AtomicUsize::new(0));
    let summary = run_fake(&docker, &restarter).unwrap();
    assert_eq!(summary.restarts, 1);
    let removals = docker.removals();
    // The first attempt stopped after wave 1; the rerun removed everything.
    assert_eq!(removals[0], "rm -f bosn-runner");
    assert_eq!(removals[1], "rm -f bosn-runner");
    assert_eq!(removals.len(), 5);
}

#[test]
fn a_dockerd_that_wedges_again_is_given_up_on() {
    let docker = FakeDocker::new("ps", 2);
    let restarter = FakeRestarter(AtomicUsize::new(0));
    assert!(run_fake(&docker, &restarter).is_err());
    assert_eq!(restarter.0.load(Ordering::SeqCst), 1);
}
