//! The image name a pull accepts, in the short form Docker reports it back in.

use std::fmt;

/// Longest reference a pull accepts.
const MAX_BYTES: usize = 512;

/// A repository and either a tag or a digest. As with `docker pull`, a digest wins over a tag
/// given beside it, and a bare name means `latest`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageReference {
    repository: String,
    version: Version,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Version {
    Tag(String),
    Digest(String),
}

impl ImageReference {
    /// Parse `IMAGE[:TAG|@DIGEST]`. Docker keeps the last word on repository spelling; this
    /// refuses only what could be read as something other than one image name.
    pub fn parse(value: &str) -> Result<Self, String> {
        let invalid = || format!("{value:?} is not an image reference (IMAGE[:TAG|@DIGEST])");
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._-/:@+[]".contains(&byte);
        if value.is_empty()
            || value.len() > MAX_BYTES
            || !value.bytes().all(allowed)
            || value.starts_with(['-', '/', ':', '@'])
        {
            return Err(invalid());
        }
        let (name, digest) = match value.split_once('@') {
            Some((name, digest)) if valid_digest(digest) => (name, Some(digest)),
            Some(_) => return Err(invalid()),
            None => (value, None),
        };
        // A colon before the last slash is a registry port.
        let path = name.rfind('/').map_or(0, |slash| slash + 1);
        let (repository, tag) = match name[path..].split_once(':') {
            Some((last, tag)) if valid_tag(tag) => (&name[..path + last.len()], Some(tag)),
            Some(_) => return Err(invalid()),
            None => (name, None),
        };
        if repository.split('/').any(str::is_empty) {
            return Err(invalid());
        }
        Ok(Self {
            repository: familiar(repository).to_owned(),
            version: match (digest, tag) {
                (Some(digest), _) => Version::Digest(digest.to_owned()),
                (None, tag) => Version::Tag(tag.unwrap_or("latest").to_owned()),
            },
        })
    }

    pub(super) fn repository(&self) -> &str {
        &self.repository
    }
}

impl fmt::Display for ImageReference {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.version {
            Version::Tag(tag) => write!(formatter, "{}:{tag}", self.repository),
            Version::Digest(digest) => write!(formatter, "{}@{digest}", self.repository),
        }
    }
}

/// Docker Hub names without their implied registry and `library/` namespace.
fn familiar(repository: &str) -> &str {
    let Some(hub) = ["docker.io/", "index.docker.io/"]
        .iter()
        .find_map(|registry| repository.strip_prefix(registry))
    else {
        return repository;
    };
    hub.strip_prefix("library/")
        .filter(|name| !name.contains('/'))
        .unwrap_or(hub)
}

fn valid_tag(tag: &str) -> bool {
    let word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    tag.len() <= 128
        && tag.bytes().next().is_some_and(word)
        && tag
            .bytes()
            .all(|byte| word(byte) || matches!(byte, b'.' | b'-'))
}

fn valid_digest(digest: &str) -> bool {
    [("sha256:", 64), ("sha512:", 128)]
        .iter()
        .any(|(algorithm, length)| {
            digest.strip_prefix(algorithm).is_some_and(|hex| {
                hex.len() == *length
                    && hex
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(value: &str) -> Option<String> {
        ImageReference::parse(value).ok().map(|r| r.to_string())
    }

    #[test]
    fn references_take_the_form_docker_reports() {
        let digest = format!("sha256:{}", "a".repeat(64));
        for (given, expected) in [
            ("alpine", "alpine:latest".to_owned()),
            ("docker.io/library/alpine:3.20", "alpine:3.20".into()),
            ("docker.io/team/app", "team/app:latest".into()),
            ("library/alpine", "library/alpine:latest".into()),
            (
                "localhost:5000/team/app",
                "localhost:5000/team/app:latest".into(),
            ),
            ("ghcr.io/o/r:v1.2_x-y", "ghcr.io/o/r:v1.2_x-y".into()),
            (&format!("alpine@{digest}"), format!("alpine@{digest}")),
            (&format!("alpine:3.20@{digest}"), format!("alpine@{digest}")),
        ] {
            assert_eq!(canonical(given), Some(expected), "{given}");
        }
    }

    #[test]
    fn anything_but_one_image_name_is_refused() {
        let long = "a".repeat(MAX_BYTES + 1);
        for given in [
            "",
            "-q",
            "--all-tags",
            "a b",
            "a\nb",
            "a:",
            ":tag",
            "a:.x",
            "a@sha256:abc",
            "a//b",
            "a/",
            "/a",
            "$(x)",
            "a:b:c",
            &long,
        ] {
            assert_eq!(canonical(given), None, "{given:?}");
        }
    }
}
