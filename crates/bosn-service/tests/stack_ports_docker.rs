//! Opt-in, live-Docker proofs that `ports` on a manifest stack are reachable from the host (#956).
//!
//! They drive the production `bosn` binary through [`StackWorkspace`], so they
//! need a local Docker daemon and the pre-pulled `PINNED_ALPINE` image. Run with:
//! `soldr cargo test -p bosn-service --test integration --locked -- --ignored stack_ports_docker::`

use crate::stack_task_docker::StackWorkspace;
use crate::support::setup_docker::*;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};

/// Serve one line per connection on container port 8080, outliving its task.
const SERVE: &str = "setsid nc -lk -p 8080 -e echo served </dev/null >/dev/null 2>&1 & \
     sleep 0.5; echo serve=started";

fn manifest(marker: &str, ports: &str) -> String {
    format!(
        "[stack.live]\n\
         dockerfile = 'live.Dockerfile'\n\
         default_target_volume = false\n\
         ports = {ports}\n\
         [stack.live.mounts]\n\
         ws = {{ source = '.', destination = '/ws', readonly = true }}\n\
         [stack.live.env]\n\
         BOSN_LIVE_MARKER = '{marker}'\n\
         [task.serve]\nkeep = true\ncmd = '''{SERVE}'''\n\
         [task.once]\ncmd = 'echo once'\n"
    )
}

/// `bosn run --stack live [--json]`: success, stdout, stderr.
fn ensure(stack: &StackWorkspace, extra: &[&str]) -> (bool, String, String) {
    let output = stack
        .bosn_run_target(["--stack", "live"])
        .args(extra)
        .output()
        .expect("run bosn run --stack");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The host port `bosn run --stack live --json` reports for container port 8080.
fn reported_port(stack: &StackWorkspace) -> u16 {
    let (ok, stdout, stderr) = ensure(stack, &["--json"]);
    assert!(ok, "ensure failed: {stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).expect("one JSON document");
    let port = &document["published_ports"][0];
    assert_eq!(document["stack"], "live");
    assert_eq!(port["host_ip"], "127.0.0.1", "{document}");
    assert_eq!(port["container_port"], 8080, "{document}");
    assert_eq!(port["protocol"], "tcp", "{document}");
    u16::try_from(port["host_port"].as_u64().expect("host port")).expect("host port range")
}

/// What the host reads from the published port.
fn fetch(port: u16) -> String {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(5)).expect("host connects");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    let mut text = String::new();
    stream.read_to_string(&mut text).expect("read the reply");
    text
}

fn free_port() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind a free port");
    listener.local_addr().expect("local address").port()
}

#[test]
#[ignore = "requires a local Docker daemon and the pinned Alpine image"]
fn live_docker_the_host_reaches_an_ephemeral_published_port() {
    let stack = StackWorkspace::new(&manifest(&test_unique_suffix(), "['8080']"));
    let text = stack.run_task("serve");
    let port = reported_port(&stack);
    assert!(
        text.contains(&format!("[ports] live: 127.0.0.1:{port} -> 8080/tcp")),
        "the task log names the assigned port {port}: {text}"
    );
    assert_eq!(fetch(port), "served\n");
    assert_eq!(
        reported_port(&stack),
        port,
        "ensuring a running stack keeps its port"
    );
    assert_eq!(stack.containers().len(), 1);

    // A per-run task has its own container, which publishes nothing.
    let once = stack.run_task("once");
    assert!(once.contains("once"), "{once}");
    assert!(
        once.contains("ports are not published for this per-run task"),
        "{once}"
    );
}

#[test]
#[ignore = "requires a local Docker daemon and the pinned Alpine image"]
fn live_docker_a_fixed_port_survives_an_edit_of_its_stack() {
    let unique = test_unique_suffix();
    let port = free_port();
    let ports = format!("['{port}:8080']");
    let mut stack = StackWorkspace::new(&manifest(&format!("{unique}-one"), &ports));
    stack.run_task("serve");
    assert_eq!(reported_port(&stack), port);
    assert_eq!(fetch(port), "served\n");
    let first = stack.containers();

    stack.write_manifest(&manifest(&format!("{unique}-two"), &ports));
    let text = stack.run_task("serve");
    assert!(
        text.contains(&format!("stopped {}", first[0])),
        "the log names the container that held the port: {text}"
    );
    assert_eq!(reported_port(&stack), port);
    assert_eq!(fetch(port), "served\n");
    assert!(!stack.running(&first[0]), "the previous container stopped");
    assert_eq!(stack.containers().len(), 2, "it is kept for GC");
}

#[test]
#[ignore = "requires a local Docker daemon and the pinned Alpine image"]
fn live_docker_a_taken_port_is_named_and_strands_no_container() {
    let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("hold a port");
    let port = holder.local_addr().expect("local address").port();
    let unique = test_unique_suffix();
    let text = manifest(&unique, &format!("['{port}:8080']"));
    let stack = StackWorkspace::new(&text);
    let (ok, _, stderr) = ensure(&stack, &[]);
    assert!(!ok, "a taken port must fail: {stderr}");
    let taken = format!("host port 127.0.0.1:{port} (container port 8080/tcp) is already in use");
    assert!(stderr.contains(&taken), "{stderr}");
    assert!(stack.containers().is_empty(), "no container is left behind");

    drop(holder);
    assert_eq!(reported_port(&stack), port, "the port is free again");

    // Docker drops the network of a stopped container that fails to start; its ports come back.
    let stopped = stack.containers();
    let stop = ["container", "stop", "--time", "1", stopped[0].as_str()];
    assert!(docker_capture(&stack.engine, stop).ok());
    let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("hold the port again");
    let (ok, _, stderr) = ensure(&stack, &[]);
    assert!(!ok && stderr.contains(&taken), "{stderr}");
    assert_eq!(stack.containers(), stopped, "a container that ran is kept");
    drop(holder);
    assert_eq!(reported_port(&stack), port);
    assert_eq!(stack.containers(), stopped);

    // A second checkout of the same manifest names the container in its way.
    let second = StackWorkspace::new(&text);
    let (ok, _, stderr) = ensure(&second, &[]);
    assert!(!ok, "two checkouts cannot share a fixed port: {stderr}");
    assert!(stderr.contains(&taken), "{stderr}");
    let held = stack.containers();
    assert!(
        stderr.contains(&format!("held by container {}", held[0])),
        "{stderr}"
    );
    assert!(stack.running(&held[0]));
    assert!(second.containers().is_empty());
}
