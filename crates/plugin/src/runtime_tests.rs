use super::*;
use crate::plugin::Entity;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

#[tokio::test]
async fn partial_command_survives_interrupted_receive() {
    let (mut writer, reader) = tokio::io::duplex(1024);
    let (tx, mut rx) = mpsc::channel(4);
    let mut tasks = JoinSet::new();
    tasks.spawn(read_loop("test".into(), reader, tx));
    let payload = serde_json::to_vec(&PluginCommand::CanStop).expect("serialize");
    writer
        .write_all(&(payload.len() as u32).to_be_bytes())
        .await
        .expect("length");
    writer.write_all(&payload[..2]).await.expect("fragment");

    // Cancelling the runtime's receive must not discard a partially read frame.
    assert!(
        tokio::time::timeout(Duration::from_millis(20), rx.recv())
            .await
            .is_err()
    );
    writer.write_all(&payload[2..]).await.expect("remainder");
    write_framed(&mut writer, &PluginCommand::CanStop)
        .await
        .expect("next frame");
    for _ in 0..2 {
        let message = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .expect("receive deadline")
            .expect("reader alive")
            .expect("valid frame");
        assert!(matches!(message, Some(PluginCommand::CanStop)));
    }
    drop(writer);
    assert!(
        rx.recv()
            .await
            .expect("EOF event")
            .expect("clean EOF")
            .is_none()
    );
    tasks
        .join_next()
        .await
        .expect("reader task")
        .expect("reader completed");
}

struct DemandPlugin {
    events: mpsc::UnboundedSender<(String, usize, bool)>,
    resume: Notify,
}

#[async_trait::async_trait]
impl Plugin for DemandPlugin {
    fn get_entities(&self) -> Vec<Entity> {
        Vec::new()
    }

    async fn handle_action(
        &self,
        _: Urn,
        _: String,
        _: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::Value::Null)
    }

    async fn handle_subscriber_count_changed(&self, entity_type: String, count: usize) {
        self.events
            .send((entity_type.clone(), count, false))
            .expect("start event");
        if count == 1 {
            self.resume.notified().await;
        }
        self.events
            .send((entity_type, count, true))
            .expect("completion event");
    }
}

#[tokio::test]
async fn subscriber_transitions_are_serial_and_converge_to_latest_demand() {
    let (events, mut events_rx) = mpsc::unbounded_channel();
    let plugin = Arc::new(DemandPlugin {
        events,
        resume: Notify::new(),
    });
    let (tx, _rx) = mpsc::channel(64);
    let ctx = ActionContext {
        plugin: plugin.clone(),
        name: "test".into(),
        tx,
        previous: Arc::new(Mutex::new(HashMap::new())),
        publication_lock: Arc::new(Mutex::new(())),
        omit_entity_type: true,
    };
    let (counts_tx, counts_rx) = watch::channel(HashMap::new());
    let mut tasks = JoinSet::new();
    tasks.spawn(subscriber_count_loop(ctx, counts_rx));
    counts_tx.send_modify(|counts| {
        counts.insert("service".into(), 1);
    });
    assert_eq!(events_rx.recv().await, Some(("service".into(), 1, false)));
    counts_tx.send_modify(|counts| {
        counts.insert("service".into(), 2);
    });
    counts_tx.send_modify(|counts| {
        counts.insert("service".into(), 0);
        counts.insert("timer".into(), 3);
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), events_rx.recv())
            .await
            .is_err()
    );
    plugin.resume.notify_one();
    assert_eq!(events_rx.recv().await, Some(("service".into(), 1, true)));
    let mut transitions = Vec::new();
    for _ in 0..4 {
        transitions.push(
            tokio::time::timeout(Duration::from_secs(1), events_rx.recv())
                .await
                .expect("transition deadline")
                .expect("transition"),
        );
    }
    for (entity_type, count) in [("service", 0), ("timer", 3)] {
        let start = transitions
            .iter()
            .position(|event| *event == (entity_type.into(), count, false))
            .expect("start");
        assert_eq!(transitions[start + 1], (entity_type.into(), count, true));
    }
    // An unchanged demand does not restart monitoring.
    counts_tx.send_modify(|_| {});
    assert!(
        tokio::time::timeout(Duration::from_millis(20), events_rx.recv())
            .await
            .is_err()
    );
    drop(counts_tx);
    tasks
        .join_next()
        .await
        .expect("worker task")
        .expect("worker completed");
}
