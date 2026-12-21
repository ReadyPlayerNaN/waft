//! PulseAudio's application mixer, also exposed by pipewire-pulse.
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tokio::process::Command;
use waft_plugin::entity::audio::MixerTrack;
pub type Tracks = BTreeMap<String, MixerTrack>;
async fn pactl(args: &[&str]) -> Result<Vec<u8>> {
    let out = tokio::time::timeout(
        Duration::from_secs(3),
        Command::new("pactl")
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    if !out.status.success() {
        bail!("pactl: {}", String::from_utf8_lossy(&out.stderr).trim())
    }
    Ok(out.stdout)
}
async fn list(kind: &str) -> Result<Vec<Value>> {
    Ok(serde_json::from_slice(
        &pactl(&["-f", "json", "list", kind]).await?,
    )?)
}
fn destinations(list: &[Value]) -> Vec<(u32, String)> {
    list.iter()
        .filter_map(|v| {
            Some((
                v["index"].as_u64()?.try_into().ok()?,
                v["description"]
                    .as_str()
                    .or_else(|| v["name"].as_str())?
                    .into(),
            ))
        })
        .collect()
}
pub async fn snapshot() -> Result<Tracks> {
    let (sinks, sources, play, record) = tokio::try_join!(
        list("sinks"),
        list("sources"),
        list("sink-inputs"),
        list("source-outputs")
    )?;
    let mut tracks = Tracks::new();
    for (kind, items, dest, key) in [
        ("sink", &sinks, vec![], ""),
        ("source", &sources, vec![], ""),
        ("sink-input", &play, destinations(&sinks), "sink"),
        ("source-output", &record, destinations(&sources), "source"),
    ] {
        for item in items {
            let idx = item["index"].as_u64().context("missing mixer index")?;
            let props = &item["properties"];
            let name = props["application.name"]
                .as_str()
                .or_else(|| item["description"].as_str())
                .or_else(|| props["media.name"].as_str())
                .unwrap_or(kind);
            let channels = item["channel_map"]
                .as_str()
                .unwrap_or_default()
                .split(',')
                .filter_map(|ch| {
                    let ch = ch.trim();
                    Some((
                        ch.into(),
                        item["volume"][ch]["value"].as_u64()?.try_into().ok()?,
                    ))
                })
                .collect();
            tracks.insert(
                format!("{kind}-{idx}"),
                MixerTrack {
                    kind: kind.into(),
                    name: name.into(),
                    channels,
                    muted: item["mute"].as_bool().unwrap_or(false),
                    destination: item[key].as_u64().and_then(|v| v.try_into().ok()),
                    destinations: dest.clone(),
                    writable: item["volume_writable"].as_bool().unwrap_or(true),
                },
            );
        }
    }
    Ok(tracks)
}
pub async fn act(id: &str, action: &str, p: &Value) -> Result<()> {
    // Serialize the entire read-modify-write-readback for this server object.
    // Weak entries avoid retaining a lock per historical playback stream.
    use std::sync::{Arc, LazyLock, Mutex, Weak};
    type Gates = BTreeMap<String, Weak<tokio::sync::Mutex<()>>>;
    static GATES: LazyLock<Mutex<Gates>> = LazyLock::new(Default::default);
    let gate = {
        let mut gates = GATES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gates.retain(|_, g| g.strong_count() != 0);
        let slot = gates.entry(id.to_owned()).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let g = Arc::new(tokio::sync::Mutex::new(()));
            *slot = Arc::downgrade(&g);
            g
        })
    };
    let _guard = gate.lock().await;
    let tracks = snapshot().await?;
    let track = tracks.get(id).context("mixer track no longer exists")?;
    let (_, idx) = id.rsplit_once('-').context("invalid mixer track")?;
    let kind = &track.kind;
    match action {
        "set-channel" => {
            let ch = p["channel"].as_str().context("missing channel")?;
            let gain = p["gain"]
                .as_u64()
                .filter(|v| *v <= 98304)
                .context("invalid gain")?;
            if !track.writable || !track.channels.iter().any(|(c, _)| c == ch) {
                bail!("channel unavailable")
            };
            let cmd = format!("set-{kind}-volume");
            let gains: Vec<_> = track
                .channels
                .iter()
                .map(|(c, v)| if c == ch { gain as u32 } else { *v })
                .map(|v| v.to_string())
                .collect();
            let mut args = vec![cmd.as_str(), idx];
            args.extend(gains.iter().map(String::as_str));
            pactl(&args).await?;
        }
        "set-muted" => {
            let muted = p["muted"].as_bool().context("missing mute state")?;
            pactl(&[
                &format!("set-{kind}-mute"),
                idx,
                if muted { "1" } else { "0" },
            ])
            .await?;
        }
        "move" => {
            let dest: u32 = p["destination"]
                .as_u64()
                .context("missing destination")?
                .try_into()?;
            if !track.destinations.iter().any(|(i, _)| *i == dest) {
                bail!("destination unavailable")
            };
            pactl(&[&format!("move-{kind}"), idx, &dest.to_string()]).await?;
        }
        _ => bail!("unknown mixer action"),
    };
    Ok(())
}
/// Subscribe before taking the snapshot so stream opens/closes during startup aren't lost.
pub async fn monitor(mut publish: impl FnMut(Tracks)) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut child = Command::new("pactl")
        .arg("subscribe")
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("subscribe stdout")?).lines();
    // Prove the subscription is live before enumerating. A short-lived pactl
    // client generates a server event even when there are no audio devices.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            pactl(&["info"]).await?;
            if let Ok(line) =
                tokio::time::timeout(Duration::from_millis(100), lines.next_line()).await
            {
                line?.context("subscribe ended during handshake")?;
                break Ok::<(), anyhow::Error>(());
            }
        }
    })
    .await??;
    publish(snapshot().await?);
    while let Some(line) = lines.next_line().await? {
        if ["sink-input", "source-output", "sink", "source"]
            .iter()
            .any(|kind| line.contains(&format!(" on {kind} #")))
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
            publish(snapshot().await?);
        }
    }
    bail!("mixer subscription ended: {}", child.wait().await?)
}
