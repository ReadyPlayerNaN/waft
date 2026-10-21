//! Exercise the real monitor on a disposable bus, including a burst during GetManagedObjects.
use super::*;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use zbus::zvariant::OwnedObjectPath;

struct SnapshotWithSignals;

#[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
impl SnapshotWithSignals {
    async fn get_managed_objects(
        &self,
        #[zbus(connection)] conn: &Connection,
    ) -> dbus::ManagedObjects {
        // More than the default receive capacity: snapshot and stream must be
        // driven concurrently, not merely subscribed in the correct order.
        for i in 0..129 {
            conn.emit_signal(
                None::<&str>,
                "/org/bluez/hci0",
                IFACE_PROPERTIES,
                "PropertiesChanged",
                &(
                    IFACE_ADAPTER1,
                    HashMap::from([("Powered", OwnedValue::from(i % 2 == 0))]),
                    Vec::<String>::new(),
                ),
            )
            .await
            .expect("property signal");
        }
        // The snapshot began before these changes and contains the old value.
        HashMap::from([(
            OwnedObjectPath::try_from("/org/bluez/hci0").expect("adapter path"),
            HashMap::from([(
                IFACE_ADAPTER1.into(),
                HashMap::from([("Powered".into(), OwnedValue::from(false))]),
            )]),
        )])
    }
}

#[tokio::test]
async fn snapshot_replays_signals_received_while_loading_state() {
    let mut bus = tokio::process::Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("dbus-daemon required");
    let mut lines = BufReader::new(bus.stdout.take().expect("stdout")).lines();
    let address = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
        .await
        .expect("bus startup deadline")
        .expect("read address")
        .expect("address");
    let server = zbus::connection::Builder::address(address.as_str())
        .expect("address")
        .name(BLUEZ_DEST)
        .expect("name")
        .serve_at("/", SnapshotWithSignals)
        .expect("object manager")
        .build()
        .await
        .expect("server");
    let client = zbus::connection::Builder::address(address.as_str())
        .expect("address")
        .build()
        .await
        .expect("client");
    let state = Arc::new(StdMutex::new(State::default()));
    let (notifier, mut changes) = EntityNotifier::new_pair();
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(monitor_bluez_signals(client, state.clone(), notifier));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            changes.changed().await.expect("monitor running");
            if state
                .lock_or_recover()
                .adapters
                .first()
                .is_some_and(|adapter| adapter.powered)
            {
                break;
            }
        }
    })
    .await
    .expect("signals during snapshot must be replayed without stalling");
    tasks.shutdown().await;
    drop(server);
    bus.kill().await.expect("stop bus");
    bus.wait().await.expect("reap bus");
}
