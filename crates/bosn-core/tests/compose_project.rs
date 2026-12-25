//! The pure multi-service project plan (#931).

use bosn_core::compose::{
    LABEL_PROJECT, LABEL_PROJECT_MEMBER, ProjectIdentity, ProjectImage, ProjectPlan, ProjectTarget,
    plan_project,
};
use bosn_core::{ComposeError, ResourceKind, ResourceLabels, parse_and_plan_compose_yaml};

const STACK: &str = r#"
services:
  tests:
    image: demo-app
    depends_on:
      app: {condition: service_healthy}
      db: {condition: service_healthy}
    networks: [back]
    command: npm test
    profiles: [test]
    ports: ["9000:9000"]
  app:
    build: ./app
    image: demo-app
    depends_on: {migrate: {condition: service_completed_successfully}}
    networks: [back, front]
    ports: ["8080:80", "0.0.0.0:53:53/udp", "90", "[::1]::91"]
  migrate:
    image: demo-app
    depends_on: {db: {condition: service_healthy}}
    networks: [back]
  db:
    image: postgres:18
    volumes: ["pg:/var/lib/postgresql"]
    networks: [back]
  unrelated:
    image: busybox
    profiles: [other]
networks:
  back: {internal: true, labels: {role: private}}
  front:
volumes:
  pg:
  unused:
"#;

fn identity(name: Option<&str>) -> ProjectIdentity {
    ProjectIdentity {
        registry: "11111111-2222-4333-8444-555555555555".into(),
        workspace_identity: "/work/My App".into(),
        workspace: "/work/My App".into(),
        file: "compose.yaml".into(),
        name: name.map(str::to_owned),
    }
}

fn plan(
    source: &str,
    name: Option<&str>,
    target: ProjectTarget<'_>,
) -> Result<ProjectPlan, ComposeError> {
    plan_project(
        &parse_and_plan_compose_yaml(source).unwrap(),
        identity(name),
        target,
    )
}

fn names(plan: &ProjectPlan) -> Vec<&str> {
    plan.services
        .iter()
        .map(|service| service.name.as_str())
        .collect()
}

#[test]
fn a_run_starts_the_target_after_its_whole_dependency_chain() {
    let args = ["npm".to_owned(), "run one".to_owned()];
    let target = ProjectTarget::Service {
        name: "tests",
        args: &args,
    };
    let plan = plan(STACK, None, target).unwrap();
    assert_eq!(names(&plan), ["db", "migrate", "app", "tests"]);
    let tests = plan.services.last().unwrap();
    assert_eq!(tests.spec.command.as_deref(), Some(&args[..]));
    assert!(tests.ports.is_empty(), "a one-off run publishes no ports");

    let networks: Vec<_> = plan
        .networks
        .iter()
        .map(|network| (network.member.as_str(), network.internal))
        .collect();
    assert_eq!(networks, [("back", true), ("front", false)]);
    assert_eq!(plan.networks[0].labels["role"], "private");
    assert_eq!(plan.volumes.len(), 1, "an unused volume is not created");
    assert_eq!(plan.volume("pg").unwrap().name, format!("{}-pg", plan.key));
}

#[test]
fn an_image_another_service_builds_is_that_build() {
    let target = ProjectTarget::Service {
        name: "tests",
        args: &[],
    };
    let plan = plan(STACK, None, target).unwrap();
    let image = |name: &str| {
        &plan
            .services
            .iter()
            .find(|service| service.name == name)
            .unwrap()
            .image
    };
    assert_eq!(image("tests"), &ProjectImage::BuiltBy("app".into()));
    assert_eq!(image("migrate"), &ProjectImage::BuiltBy("app".into()));
    assert_eq!(image("db"), &ProjectImage::Reference("postgres:18".into()));
    assert!(
        matches!(image("app"), ProjectImage::Build { spec, .. } if spec.context.as_str() == "app")
    );
}

#[test]
fn starting_everything_leaves_profiled_services_out() {
    let plan = plan(STACK, None, ProjectTarget::All).unwrap();
    assert_eq!(names(&plan), ["db", "migrate", "app"]);
    let ports: Vec<_> = plan.services[2]
        .ports
        .iter()
        .map(|port| port.docker_value())
        .collect();
    assert_eq!(
        ports,
        [
            "127.0.0.1:8080:80/tcp",
            "0.0.0.0:53:53/udp",
            "127.0.0.1::90/tcp",
            "[::1]::91/tcp"
        ]
    );
}

#[test]
fn a_service_without_networks_joins_the_default_one() {
    let plan = plan("services: {a: {image: x}}\n", None, ProjectTarget::All).unwrap();
    assert_eq!(plan.networks[0].name, format!("{}-default", plan.key));
    assert_eq!(plan.services[0].networks, [plan.networks[0].name.clone()]);
}

#[test]
fn projects_differ_by_checkout_file_and_name() {
    let source = "services: {a: {image: x}}\n";
    let base = plan(source, None, ProjectTarget::All).unwrap();
    assert_eq!(base.name, "myapp", "the default is the directory's name");
    assert!(base.key.starts_with("bosn-p-myapp-"));
    let again = plan(source, None, ProjectTarget::All).unwrap();
    assert_eq!(base.key, again.key);

    let named = plan(source, Some("two"), ProjectTarget::All).unwrap();
    let document = parse_and_plan_compose_yaml(source).unwrap();
    let mut other = identity(None);
    other.workspace_identity = "/elsewhere/My App".into();
    let elsewhere = plan_project(&document, other, ProjectTarget::All).unwrap();
    let mut other = identity(None);
    other.file = "compose.test.yaml".into();
    let file = plan_project(&document, other, ProjectTarget::All).unwrap();
    let keys = std::collections::BTreeSet::from([base.key, named.key, elsewhere.key, file.key]);
    assert_eq!(keys.len(), 4);
}

#[test]
fn every_kind_of_object_carries_complete_ownership_labels() {
    let plan = plan(STACK, None, ProjectTarget::All).unwrap();
    for kind in [
        ResourceKind::Container,
        ResourceKind::Network,
        ResourceKind::Volume,
        ResourceKind::Image,
    ] {
        let labels = plan.labels(kind, "db", "1798156565").unwrap();
        let parsed = ResourceLabels::parse(labels.clone()).unwrap();
        assert_eq!(parsed.kind, kind);
        assert!(parsed.is_owned_by(&plan.identity.registry));
        assert_eq!(labels[LABEL_PROJECT], plan.key);
        assert_eq!(labels[LABEL_PROJECT_MEMBER], "db");
        assert_eq!(
            labels.contains_key(bosn_core::LABEL_TASK),
            kind == ResourceKind::Image
        );
    }
}

#[test]
fn refuses_what_a_project_run_cannot_honour_with_the_exact_path() {
    let service = |field: &str| format!("services: {{a: {{image: x, {field}}}}}\n");
    let volume = |body: &str| {
        format!("services: {{a: {{image: x, volumes: ['v:/v']}}}}\nvolumes: {{v: {{{body}}}}}\n")
    };
    for (source, path) in [
        (
            service("container_name: fixed"),
            "services.a.container_name",
        ),
        (service("restart: always"), "services.a.restart"),
        (service("ports: ['80:80:80:80']"), "services.a.ports[0]"),
        (service("ports: ['host:80:80']"), "services.a.ports[0]"),
        (service("ports: ['70000']"), "services.a.ports[0]"),
        (service("ports: ['90-80']"), "services.a.ports[0]"),
        (
            service("labels: {com.zackees.bosn.registry: me}"),
            "services.a.labels.com.zackees.bosn.registry",
        ),
        (volume("external: true"), "volumes.v.external"),
        (volume("name: fixed"), "volumes.v.name"),
        (volume("driver: nfs"), "volumes.v.driver"),
        (
            volume("driver_opts: {type: tmpfs}"),
            "volumes.v.driver_opts",
        ),
        (
            "services:\n  a: {image: x, depends_on: [b]}\n  b: {image: x, profiles: [p]}\n".into(),
            "services.a.depends_on.b",
        ),
        (
            "services: {a: {image: x, profiles: [p]}}\n".into(),
            "services",
        ),
    ] {
        let error = plan(&source, None, ProjectTarget::All).unwrap_err();
        assert_eq!(error.path, path, "{source}");
    }
    assert!(plan(&service("restart: 'no'"), None, ProjectTarget::All).is_ok());

    let missing = ProjectTarget::Service {
        name: "nope",
        args: &[],
    };
    assert_eq!(
        plan(STACK, None, missing).unwrap_err().path,
        "services.nope"
    );
    for name in ["", "Upper", "-dash", "a/b"] {
        let error = plan(STACK, Some(name), ProjectTarget::All).unwrap_err();
        assert_eq!(error.path, "name", "{name:?}");
    }
}

#[test]
fn an_optional_dependency_in_an_inactive_profile_is_skipped() {
    let plan = plan(
        "services:\n  a: {image: x, depends_on: {b: {required: false}}}\n  b: {image: x, profiles: [p]}\n",
        None,
        ProjectTarget::All,
    )
    .unwrap();
    assert_eq!(names(&plan), ["a"]);
    assert!(plan.services[0].depends_on.is_empty());
}
