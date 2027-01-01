use super::*;
use bosn_core::manifest::PortProtocol;

fn port(address: &str, host: Option<u16>) -> StackPort {
    StackPort {
        address: address.parse().unwrap(),
        host,
        container: 80,
        protocol: PortProtocol::Tcp,
    }
}

#[test]
fn live_bindings_are_read_from_docker_and_named() {
    // Docker 29.7.2's `NetworkSettings.Ports`; an exposed but unpublished port is null.
    let json = r#"{"443/tcp":null,"80/tcp":[{"HostIp":"127.0.0.1","HostPort":"32768"}],"9/udp":[{"HostIp":"::1","HostPort":"39182"}]}"#;
    let ports = parse_live("web", json).unwrap();
    assert_eq!(
        lines(&ports),
        [
            "[ports] web: [::1]:39182 -> 9/udp",
            "[ports] web: 127.0.0.1:32768 -> 80/tcp"
        ]
    );
    assert!(parse_live("web", "{}").unwrap().is_empty());
    assert!(parse_live("web", "null").unwrap().is_empty());
    assert!(parse_live("web", r#"{"80/tcp":[{"HostIp":"","HostPort":"x"}]}"#).is_err());
}

#[test]
fn ports_change_the_generation_and_their_order_and_absence_do_not() {
    let base = "sha256:base".to_owned();
    let (fixed, free) = (port("127.0.0.1", Some(8080)), port("127.0.0.1", None));
    assert_eq!(generation(base.clone(), &[]), base);
    let both = generation(base.clone(), &[fixed, free]);
    assert!(both.starts_with("sha256:"));
    assert_eq!(generation(base.clone(), &[free, fixed]), both);
    for other in [vec![fixed], vec![port("0.0.0.0", Some(8080)), free]] {
        assert_ne!(generation(base.clone(), &other), both);
    }
}

#[test]
fn only_an_overlapping_binding_is_the_holder() {
    let live = |address: &str, host_port| PublishedPort {
        stack: String::new(),
        host_ip: address.into(),
        host_port,
        container_port: 1,
        protocol: "tcp".into(),
    };
    let wanted = port("127.0.0.1", Some(8080));
    assert!(overlaps(&wanted, &live("127.0.0.1", 8080)));
    assert!(overlaps(&wanted, &live("0.0.0.0", 8080)));
    assert!(overlaps(
        &port("0.0.0.0", Some(8080)),
        &live("127.0.0.1", 8080)
    ));
    assert!(!overlaps(&wanted, &live("127.0.0.2", 8080)));
    assert!(!overlaps(&wanted, &live("127.0.0.1", 8081)));
}

#[test]
fn only_a_container_that_never_ran_is_removable() {
    assert!(never_started("false 0001-01-01T00:00:00Z\n"));
    assert!(!never_started("false 2026-12-31T00:00:00.1Z\n"));
    assert!(!never_started("true 0001-01-01T00:00:00Z\n"));
    assert!(!never_started(""));
}

#[test]
fn a_job_status_carries_its_ports_and_an_older_daemon_reports_none() {
    let ports = parse_live(
        "web",
        r#"{"80/tcp":[{"HostIp":"127.0.0.1","HostPort":"49153"}]}"#,
    )
    .unwrap();
    let status = |ports: Vec<PublishedPort>| {
        let wire = crate::wire::ReplyWire {
            code: 50,
            job_id: 7,
            job_state: "Succeeded".into(),
            job_published_ports: ports,
            ..Default::default()
        };
        let wire = crate::wire::ReplyWire::decode(wire.encode_to_vec().as_slice()).unwrap();
        match crate::wire::decode_reply(wire) {
            Ok(Reply::JobStatus(status)) => status.published_ports,
            _ => panic!("not a job status"),
        }
    };
    assert_eq!(status(ports.clone()), ports);
    assert!(status(Vec::new()).is_empty());
}
