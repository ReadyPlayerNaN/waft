use super::resync_with_signals;
use futures_util::StreamExt;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test]
async fn resync_buffers_a_burst_then_continues_with_live_signals() {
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
        .build()
        .await
        .expect("server");
    let client = zbus::connection::Builder::address(address.as_str())
        .expect("address")
        .max_queued(8)
        .build()
        .await
        .expect("client");
    let proxy = zbus::fdo::DBusProxy::new(&client).await.expect("bus proxy");
    proxy
        .add_match_rule(
            zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.waft.SnapshotTest")
                .expect("interface")
                .build(),
        )
        .await
        .expect("match rule");

    let snapshot = async {
        for i in 0..129u32 {
            server
                .emit_signal(
                    None::<&str>,
                    "/test",
                    "org.waft.SnapshotTest",
                    "Changed",
                    &(i,),
                )
                .await
                .expect("snapshot-time signal");
        }
        // Give the bus reader time to consume the burst while resync is pending.
        tokio::time::sleep(Duration::from_millis(20)).await;
        true
    };
    let (changed, mut stream) = tokio::time::timeout(
        Duration::from_secs(3),
        resync_with_signals(&client, snapshot),
    )
    .await
    .expect("resync deadline")
    .expect("resync");
    assert!(changed);
    server
        .emit_signal(
            None::<&str>,
            "/test",
            "org.waft.SnapshotTest",
            "Changed",
            &(129u32,),
        )
        .await
        .expect("live signal");
    tokio::time::timeout(Duration::from_secs(3), async {
        for expected in 0..130u32 {
            loop {
                let message = stream.next().await.expect("stream alive").expect("message");
                if message
                    .header()
                    .interface()
                    .is_some_and(|name| name.as_str() == "org.waft.SnapshotTest")
                {
                    let (actual,): (u32,) = message.body().deserialize().expect("sequence");
                    assert_eq!(actual, expected);
                    break;
                }
            }
        }
    })
    .await
    .expect("buffered and live signals must arrive in order");
    drop(stream);
    drop(server);
    bus.kill().await.expect("stop bus");
    bus.wait().await.expect("reap bus");
}
