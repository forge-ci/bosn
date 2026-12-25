//! Pure derivation of every Docker argument a project uses.

use super::sources::{BuildPaths, Project};
use bosn_core::ResourceKind;
use bosn_core::compose::{
    HealthcheckSpec, LABEL_PROJECT_LIFETIME, MountSpec, ProjectLifetime, ProjectNetwork,
    ProjectService, ProjectVolume,
};
use std::collections::BTreeMap;

/// An image's labels are part of its content, so its creation label is a constant: a real time
/// would make every rebuild a new image. Docker records when it was really built.
const IMAGE_CREATED: &str = "0";

fn owned(
    project: &Project,
    kind: ResourceKind,
    member: &str,
    declared: &BTreeMap<String, String>,
    created: &str,
) -> Result<Vec<String>, String> {
    let mut labels = declared.clone();
    labels.extend(
        project
            .plan
            .labels(kind, member, created)
            .map_err(|error| format!("invalid ownership labels: {error:?}"))?,
    );
    Ok(labels
        .iter()
        .flat_map(|(key, value)| ["--label".to_owned(), format!("{key}={value}")])
        .collect())
}

pub(super) fn create_volume(
    project: &Project,
    volume: &ProjectVolume,
    created: &str,
) -> Result<Vec<String>, String> {
    let mut args = vec!["volume".to_owned(), "create".into()];
    args.extend(owned(
        project,
        ResourceKind::Volume,
        &volume.member,
        &volume.labels,
        created,
    )?);
    args.push(volume.name.clone());
    Ok(args)
}

pub(super) fn create_network(
    project: &Project,
    network: &ProjectNetwork,
    created: &str,
) -> Result<Vec<String>, String> {
    let mut args = Vec::from(["network", "create", "--driver", "bridge"].map(String::from));
    if network.internal {
        args.push("--internal".into());
    }
    args.extend(owned(
        project,
        ResourceKind::Network,
        &network.member,
        &network.labels,
        created,
    )?);
    args.push(network.name.clone());
    Ok(args)
}

pub(super) fn build(
    project: &Project,
    service: &str,
    tag: &str,
    paths: &BuildPaths,
) -> Result<Vec<String>, String> {
    // Without provenance the image ID is the platform image's, as `bosn-setup` needs too.
    let mut args = vec![
        "build".to_owned(),
        "--provenance=false".into(),
        "--tag".into(),
        tag.into(),
        "--file".into(),
        paths.dockerfile.to_string_lossy().into_owned(),
    ];
    args.extend(owned(
        project,
        ResourceKind::Image,
        service,
        &BTreeMap::new(),
        IMAGE_CREATED,
    )?);
    args.push(paths.context.to_string_lossy().into_owned());
    Ok(args)
}

/// Create, but do not start, one service's container on its first network.
pub(super) fn create_container(
    project: &Project,
    service: &ProjectService,
    image: &str,
    limits: &[String],
    lifetime: ProjectLifetime,
    created: &str,
) -> Result<Vec<String>, String> {
    let spec = &service.spec;
    let mut args = Vec::from(
        [
            "container",
            "create",
            "--name",
            service.container.as_str(),
            "--pull",
            "never",
            bosn_engine::LOW_CPU_PRIORITY_ARG,
        ]
        .map(String::from),
    );
    args.extend(limits.iter().cloned());
    args.extend(owned(
        project,
        ResourceKind::Container,
        &service.name,
        &spec.labels,
        created,
    )?);
    let mut option = |flag: &str, value: String| args.extend([flag.to_owned(), value]);
    option(
        "--label",
        format!("{LABEL_PROJECT_LIFETIME}={}", lifetime.as_str()),
    );
    if let Some(network) = service.networks.first() {
        option("--network", network.clone());
        option("--network-alias", service.name.clone());
    }
    for port in &service.ports {
        option("--publish", port.docker_value());
    }
    for (name, value) in &spec.environment {
        option("--env", format!("{name}={value}"));
    }
    for mount in &spec.mounts {
        option("--mount", mount_value(project, mount)?);
    }
    if let Some(directory) = &spec.working_dir {
        option("--workdir", directory.clone());
    }
    let mut command = Vec::new();
    if let Some(entrypoint) = &spec.entrypoint {
        // Docker takes one entrypoint word; the rest lead the command. As in Compose, the
        // image's own CMD then no longer applies.
        option(
            "--entrypoint",
            entrypoint.first().cloned().unwrap_or_default(),
        );
        command.extend(entrypoint.iter().skip(1).cloned());
    }
    if let Some(healthcheck) = &spec.healthcheck {
        args.extend(health_args(healthcheck));
    }
    command.extend(spec.command.iter().flatten().cloned());
    args.push(image.into());
    args.extend(command);
    Ok(args)
}

/// Join a further network under the service's name.
pub(super) fn connect(service: &ProjectService, network: &str) -> Vec<String> {
    [
        "network",
        "connect",
        "--alias",
        &service.name,
        network,
        &service.container,
    ]
    .map(String::from)
    .into()
}

fn mount_value(project: &Project, mount: &MountSpec) -> Result<String, String> {
    let (value, read_only) = match mount {
        MountSpec::Bind {
            source,
            target,
            read_only,
        } => {
            let path = project
                .binds
                .get(source.as_str())
                .ok_or("bind source was not resolved")?;
            let value = format!("type=bind,src={},dst={target}", path.display());
            (value, *read_only)
        }
        MountSpec::Volume {
            source,
            target,
            read_only,
        } => {
            let volume = project
                .plan
                .volume(source)
                .ok_or("volume was not planned")?;
            let value = format!("type=volume,src={},dst={target}", volume.name);
            (value, *read_only)
        }
        MountSpec::Tmpfs { target } => (format!("type=tmpfs,dst={target}"), false),
    };
    Ok(if read_only {
        format!("{value},readonly")
    } else {
        value
    })
}

fn health_args(healthcheck: &HealthcheckSpec) -> Vec<String> {
    if healthcheck.disable {
        return vec!["--no-healthcheck".into()];
    }
    let command = match healthcheck.test.split_first() {
        // The CLI has only the shell form, so an exec-form test is quoted into one.
        Some((kind, words)) if kind == "CMD" => words
            .iter()
            .map(|word| shell_quote(word))
            .collect::<Vec<_>>()
            .join(" "),
        Some((_, words)) => words.concat(),
        None => return Vec::new(),
    };
    let mut args = vec!["--health-cmd".to_owned(), command];
    let retries = healthcheck.retries.map(|retries| retries.to_string());
    for (flag, value) in [
        ("--health-interval", &healthcheck.interval),
        ("--health-timeout", &healthcheck.timeout),
        ("--health-start-period", &healthcheck.start_period),
        ("--health-start-interval", &healthcheck.start_interval),
        ("--health-retries", &retries),
    ] {
        if let Some(value) = value {
            args.extend([flag.to_owned(), value.clone()]);
        }
    }
    args
}

fn shell_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}
