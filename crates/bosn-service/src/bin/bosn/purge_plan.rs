//! `bosn purge`: what to remove, parsed into types before anything runs.
//!
//! Pure: scope, listing formats, name filtering and the dependency waves. Nothing here
//! calls Docker, so every decision is unit-tested without a daemon.

/// The substring that marks an object as Bosn's in the `bosn` scope.
pub(crate) const NEEDLE: &str = "bosn";

/// Docker's built-in networks: never removable, so never listed for removal.
pub(crate) const DEFAULT_NETWORKS: [&str; 3] = ["bridge", "host", "none"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// Every object whose name contains [`NEEDLE`].
    Bosn,
    /// Every container, volume and image, every non-default network and the build cache.
    All,
}

impl Scope {
    pub(crate) fn parse(value: &str) -> Result<Self, ()> {
        match value {
            "bosn" => Ok(Self::Bosn),
            "all" => Ok(Self::All),
            _ => Err(()),
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Bosn => "just bosn",
            Self::All => "bosn and docker",
        }
    }

    pub(crate) const fn prunes_build_cache(self) -> bool {
        matches!(self, Self::All)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Containers,
    Volumes,
    Networks,
    Images,
}

/// Dependency order: a container holds its volumes, networks and image, so containers go
/// first; volumes and networks do not depend on each other; images go last.
pub(crate) const WAVES: [&[Kind]; 3] = [
    &[Kind::Containers],
    &[Kind::Volumes, Kind::Networks],
    &[Kind::Images],
];

pub(crate) const ALL_KINDS: [Kind; 4] = [
    Kind::Containers,
    Kind::Volumes,
    Kind::Networks,
    Kind::Images,
];

impl Kind {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Containers => "containers",
            Self::Volumes => "volumes",
            Self::Networks => "networks",
            Self::Images => "images",
        }
    }

    /// Every listing prints `<id>\t<name>`, so one parser reads them all.
    pub(crate) fn list_argv(self) -> Vec<String> {
        let (verb, format): (&[&str], &str) = match self {
            Self::Containers => (&["ps", "-a"], "{{.ID}}\t{{.Names}}"),
            Self::Volumes => (&["volume", "ls"], "{{.Name}}\t{{.Name}}"),
            Self::Networks => (&["network", "ls"], "{{.ID}}\t{{.Name}}"),
            Self::Images => (&["images"], "{{.ID}}\t{{.Repository}}:{{.Tag}}"),
        };
        argv(verb.iter().copied().chain(["--format", format]))
    }

    pub(crate) fn remove_argv(self, target: &Target) -> Vec<String> {
        let verb: &[&str] = match self {
            Self::Containers => &["rm", "-f"],
            Self::Volumes => &["volume", "rm", "-f"],
            Self::Networks => &["network", "rm"],
            Self::Images => &["rmi", "-f"],
        };
        argv(verb.iter().copied().chain([target.handle.as_str()]))
    }
}

pub(crate) fn argv<'a>(parts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    parts.into_iter().map(str::to_owned).collect()
}

/// One object to remove: `handle` is what the removal command names, `name` what is shown.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Target {
    pub(crate) handle: String,
    pub(crate) name: String,
}

/// One listed row, parsed eagerly from `<id>\t<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row<'a> {
    id: &'a str,
    name: &'a str,
}

fn rows(listing: &str) -> impl Iterator<Item = Row<'_>> {
    listing.lines().filter_map(|line| {
        let (id, name) = line.trim().split_once('\t')?;
        (!id.is_empty()).then_some(Row { id, name })
    })
}

/// Choose the objects `scope` removes from one listing, sorted and de-duplicated.
///
/// In the `bosn` scope an image is removed by `repository:tag`, so a shared image keeps
/// its other tags; in the `all` scope it is removed by ID, which also catches untagged
/// (`<none>`) images.
pub(crate) fn select(scope: Scope, kind: Kind, listing: &str) -> Vec<Target> {
    let mut targets: Vec<Target> = rows(listing)
        .filter(|row| wanted(scope, kind, row.name))
        .map(|row| Target {
            handle: match (scope, kind) {
                (Scope::All, Kind::Images) => row.id.to_owned(),
                _ => row.name.to_owned(),
            },
            name: row.name.to_owned(),
        })
        .collect();
    targets.sort();
    targets.dedup_by(|a, b| a.handle == b.handle);
    targets
}

fn wanted(scope: Scope, kind: Kind, name: &str) -> bool {
    match scope {
        Scope::Bosn => !name.contains("<none>") && name.contains(NEEDLE),
        Scope::All => kind != Kind::Networks || !DEFAULT_NETWORKS.contains(&name),
    }
}
