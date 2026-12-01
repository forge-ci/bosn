use super::*;
use bosn_service::{Service, ci::widget::WidgetPresence};
use kernal_api::platform::fs::TemporaryDirectory;

#[test]
fn widget_registers_again_after_a_daemon_restart_between_polls() {
    let root = TemporaryDirectory::new().unwrap();
    let state = root.path().join("state");
    let client = Client::for_state(&state).unwrap().without_recovery();
    let runtime = async_engine::RuntimeBuilder::multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    runtime.run(async {
        async_engine::timeout(Duration::from_secs(30), async {
            let pid = std::process::id();
            let mut observations = Vec::new();
            for _ in 0..2 {
                let server = async_engine::launch(Service::new(&state).serve());
                while client.ping().await.is_err() {
                    async_engine::sleep(Duration::from_millis(20)).await;
                }
                widget(
                    &client,
                    CiRequest::WidgetCommand {
                        command: WidgetCommand::Toggle,
                    },
                )
                .await
                .unwrap();
                for _ in 0..2 {
                    let (reply, reconnected) =
                        poll_widget(&client, pid, "test-session").await.unwrap();
                    observations.push((reply.presence, reconnected, reply.commands));
                }
                client.shutdown().await.unwrap();
                server.await.unwrap().unwrap();
            }
            assert_eq!(
                observations,
                [
                    (WidgetPresence::Connected, true, vec![]),
                    (
                        WidgetPresence::Connected,
                        false,
                        vec![WidgetCommand::Toggle]
                    ),
                    (WidgetPresence::Connected, true, vec![]),
                    (
                        WidgetPresence::Connected,
                        false,
                        vec![WidgetCommand::Toggle]
                    ),
                ]
            );
        })
        .await
        .unwrap();
    });
}
