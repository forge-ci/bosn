//! A pull and the retention pass that follows it, against one fake Docker (#955).

use super::*;

fn request(image: &str) -> ImagePullRequest {
    ImagePullRequest {
        reference: ImageReference::parse(image).unwrap(),
        deadline: Duration::from_secs(30),
        output_limit: 64 * 1024,
    }
}

fn wire(image: &str) -> Request {
    Request {
        setup_config: image.into(),
        setup_deadline_ms: 30_000,
        setup_output_limit: 64 * 1024,
        ..Request::operation(OPERATION)
    }
}

#[test]
fn a_wire_request_carries_one_image_and_its_budget() {
    assert_eq!(
        ImagePullRequest::from_wire(&wire("alpine:3.20")).unwrap(),
        request("alpine:3.20")
    );
    for refused in [
        wire("--all-tags"),
        wire(""),
        Request {
            setup_deadline_ms: 0,
            ..wire("alpine")
        },
        Request {
            setup_output_limit: u32::MAX,
            ..wire("alpine")
        },
        Request {
            follow_lease_ms: 1,
            ..wire("alpine")
        },
        Request {
            workspace: "/w".into(),
            ..wire("alpine")
        },
    ] {
        assert!(ImagePullRequest::from_wire(&refused).is_err());
    }
}

#[test]
fn pulls_of_one_image_share_a_control_job() {
    let mut jobs = Jobs::new(4);
    let mut requests = BTreeMap::new();
    let (first, created) = admit(&mut jobs, &mut requests, request("alpine")).unwrap();
    assert!(created);
    assert_eq!(jobs.job(first).unwrap().class, jobs::JobClass::Control);
    let same = admit(
        &mut jobs,
        &mut requests,
        request("docker.io/library/alpine:latest"),
    );
    assert_eq!(same.unwrap(), (first, false));
    let (other, created) = admit(&mut jobs, &mut requests, request("alpine:3.20")).unwrap();
    assert!(created && other != first);
}

#[cfg(unix)]
mod lifecycle {
    use super::*;
    use crate::managed_retention::{ManagedRetentionOutcome, managed_retention_pass};
    use bosn_core::retention::RetentionPolicy;
    use kernal_api::platform::fs::TemporaryDirectory;

    /// `images` holds one line per image: id, last tag time, comma-separated references.
    /// `remote` is what the next pull resolves to: id and tag time.
    const DOCKER: &str = r#"
cd '@ROOT@' || exit 9
echo "$*" >> calls
row() { # id time refs
  tags=; for ref in $(echo "$3" | tr , ' '); do tags="$tags${tags:+,}\"$ref\""; done
  printf '{"Id":"%s","Created":"2020-01-01T00:00:00Z","Size":5,"Config":{"Labels":null},"RepoTags":[%s],"RepoDigests":["app@%s"],"Metadata":{"LastTagTime":"%s"}}' "$1" "$tags" "$1" "$2"
}
case "$1 $2" in
"image ls")
  case "$*" in *--filter*) exit 0;; esac
  cut -d' ' -f1 images;;
"image inspect")
  shift 2; code=0; comma=; printf '['
  for want in "$@"; do
    found=
    while read -r id time refs; do
      case ",$id,$refs," in *",$want,"*) printf '%s' "$comma"; row "$id" "$time" "$refs"; comma=,; found=1; break;; esac
    done < images
    [ -n "$found" ] || { echo "Error response from daemon: No such image: $want" >&2; code=1; }
  done
  printf ']\n'; exit $code;;
"image pull")
  [ -f refuse ] && { cat refuse >&2; exit 1; }
  read -r new now < remote
  held=$(awk -v r="$3" '{n=split($3,a,","); for(i=1;i<=n;i++) if(a[i]==r) print $1}' images)
  awk -v r="$3" -v new="$new" -v now="$now" '
    {n=split($3,a,","); refs=""; for(i=1;i<=n;i++) if(a[i]!=r) refs=refs (refs==""?"":",") a[i]
     if($1==new){refs=refs (refs==""?"":",") r; $2=now; seen=1}
     else if(refs!=$3) $2=now
     print $1, $2, refs}
    END{if(!seen) print new, now, r}' images > next && mv next images
  echo "Digest: $new"
  if [ "$held" = "$new" ]; then echo "Status: Image is up to date for $3"
  else echo "Status: Downloaded newer image for $3"; fi;;
rmi*)
  shift
  for want in "$@"; do grep -v -e "^$want " -e " $want\$" images > next; mv next images; done;;
esac
exit 0
"#;

    struct Host {
        root: TemporaryDirectory,
        engine: DockerEngine,
        registry: RegistryActor,
    }

    impl Host {
        fn image(id: &str, time: u32, references: &str) -> String {
            format!("sha256:{id} t{time} {references}\n")
        }

        fn images(&self) -> String {
            std::fs::read_to_string(self.root.path().join("images")).unwrap()
        }

        fn set_images(&self, images: &str) {
            std::fs::write(self.root.path().join("images"), images).unwrap();
        }

        async fn pull(&self, image: &str, id: &str, time: u32) -> Result<ImagePullReceipt, String> {
            std::fs::write(
                self.root.path().join("remote"),
                format!("sha256:{id} t{time}\n"),
            )
            .unwrap();
            let (sender, _lines) = async_engine::channel(256);
            execute::pull(
                &self.engine,
                request(image),
                &self.registry,
                &CancellationSource::new().token(),
                &JobLogSink::transient(sender),
            )
            .await
        }

        async fn owns(&self, image: &str, id: &str, time: u32) -> bool {
            let receipt = self.pull(image, id, time).await.unwrap();
            assert_eq!(receipt.image_id, format!("sha256:{id}"));
            receipt.ownership == ImageOwnership::Owned
        }

        /// One retention pass in which every idle image Bosn owns is past its gate.
        async fn collect(&self) -> ManagedRetentionOutcome {
            let (engine, state) = (self.engine.clone(), self.root.path().to_owned());
            let policy = RetentionPolicy {
                image_ttl: Duration::ZERO,
                ..RetentionPolicy::default()
            };
            let outcome = async_engine::launch_blocking(move || {
                managed_retention_pass(&engine, &state, policy, true)
            })
            .await
            .unwrap();
            assert_eq!(outcome.summary.refused, None);
            assert_eq!(outcome.summary.failures, Vec::<String>::new());
            forget_absent(&self.engine, &self.registry).await;
            outcome
        }

        async fn records(&self) -> usize {
            self.registry
                .pulled_images(records::Command::Load)
                .await
                .unwrap()
                .len()
        }
    }

    fn on_host<F: Future<Output = ()>>(images: &str, test: impl FnOnce(Host) -> F) {
        let root = TemporaryDirectory::new().unwrap();
        std::fs::write(root.path().join("images"), images).unwrap();
        let writer = Registry::create_writer(
            root.path().join("registry.sqlite3"),
            "11111111-2222-4333-8444-555555555555",
        )
        .unwrap();
        let script = DOCKER.replace("@ROOT@", root.path().to_str().unwrap());
        let engine =
            DockerEngine::synthetic_for_test("/bin/sh", ["-c", script.as_str(), "fake-docker"]);
        let runtime = async_engine::RuntimeBuilder::multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.run(async {
            let (sender, receiver) = async_engine::channel(16);
            let worker = async_engine::launch(registry_actor(writer, receiver, None));
            test(Host {
                root,
                engine,
                registry: RegistryActor { sender },
            })
            .await;
            let _ = worker.await;
        });
    }

    #[test]
    fn an_image_bosn_brought_is_owned_then_evicted_and_forgotten() {
        on_host("", |host| async move {
            let receipt = host.pull("app:1", "new", 1).await.unwrap();
            assert_eq!(receipt.ownership, ImageOwnership::Owned);
            assert_eq!(receipt.digest.as_deref(), Some("sha256:new"));
            assert_eq!((receipt.size_bytes, host.records().await), (Some(5), 1));
            // The containerd store moves the tag time on every pull, so a repeat re-records it.
            assert!(host.owns("app:1", "new", 2).await);
            assert_eq!(host.collect().await.summary.removed, 1);
            assert_eq!((host.images().as_str(), host.records().await), ("", 0));
        });
    }

    #[test]
    fn an_image_already_here_is_never_owned_or_evicted() {
        on_host(&Host::image("old", 1, "app:1"), |host| async move {
            for time in 2..5 {
                assert!(!host.owns("app:1", "old", time).await);
            }
            // Present under another name only: Docker then reports a newer image downloaded.
            assert!(!host.owns("app:2", "old", 5).await);
            let outcome = host.collect().await;
            assert_eq!((outcome.summary.planned, host.records().await), (0, 0));
            assert!(host.images().contains("sha256:old"));
        });
    }

    #[test]
    fn an_owned_image_someone_else_touches_is_kept() {
        on_host("", |host| async move {
            for touched in [
                Host::image("new", 1, "app:1,mine:x"), // tagged
                Host::image("new", 9, "app:1"),        // pulled, or removed and pulled
            ] {
                host.set_images("");
                assert!(host.owns("app:1", "new", 1).await);
                host.set_images(&touched);
                assert_eq!(host.collect().await.summary.planned, 0, "{touched}");
                assert_eq!(host.images(), touched);
                // Pulling it again does not take it back, and drops the outdated record.
                assert!(!host.owns("app:1", "new", 10).await);
                assert_eq!(host.records().await, 0);
            }
        });
    }

    #[test]
    fn a_moved_tag_leaves_each_image_with_its_own_history() {
        on_host(&Host::image("theirs", 1, "base:1"), |host| async move {
            assert!(host.owns("app:1", "first", 2).await);
            assert!(host.owns("app:1", "second", 3).await);
            assert!(host.owns("base:1", "third", 4).await);
            assert_eq!(host.records().await, 3);
            assert_eq!(host.collect().await.summary.removed, 3);
            assert_eq!(host.images().trim(), "sha256:theirs t4");
        });
    }

    #[test]
    fn every_name_bosn_pulled_goes_with_its_image() {
        on_host("", |host| async move {
            assert!(host.owns("app:1", "new", 1).await);
            assert!(host.owns("mirror/app:1", "new", 2).await);
            assert_eq!(host.collect().await.summary.planned, 1);
            let calls = std::fs::read_to_string(host.root.path().join("calls")).unwrap();
            assert!(calls.contains("\nrmi app:1 mirror/app:1\n"), "{calls}");
        });
    }

    #[test]
    fn a_failed_pull_repeats_dockers_words_and_records_nothing() {
        on_host("", |host| async move {
            std::fs::write(host.root.path().join("refuse"), "manifest unknown\n").unwrap();
            let error = host.pull("app:1", "new", 1).await.unwrap_err();
            assert!(error.contains("manifest unknown"), "{error}");
            assert_eq!(host.records().await, 0);
        });
    }
}
