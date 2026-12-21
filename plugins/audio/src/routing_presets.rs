//! Persistent endpoint routes and recall policy. No runtime PipeWire IDs in saved files.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use waft_plugin::entity::audio::{AudioGraph, GraphPort};

#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
struct Endpoint {
    device: String,
    model: String,
    name: String,
    class: String,
    connection: Option<String>,
    hardware: bool,
    // Distinguish otherwise identical loose endpoints inside one saved setup.
    #[serde(default)]
    slot: usize,
}
impl Endpoint {
    fn new(p: &GraphPort, strict: bool) -> Self {
        Self {
            device: p.device.clone(),
            model: p.model.clone(),
            name: if p.hardware {
                p.label.clone()
            } else {
                p.node.clone()
            },
            class: p.class.clone(),
            connection: strict.then(|| p.connection.clone()),
            hardware: p.hardware,
            slot: 0,
        }
    }
    fn score(&self, p: &GraphPort) -> Option<u32> {
        if self.class != p.class
            || self.hardware != p.hardware
            || self.connection.as_ref().is_some_and(|c| c != &p.connection)
        {
            return None;
        }
        if !self.hardware {
            return (p.node == self.name).then_some(100);
        }
        if !self.device.is_empty() && !p.device.is_empty() && self.device != p.device {
            return None;
        }
        let device = !self.device.is_empty() && self.device == p.device;
        let model = !self.model.is_empty() && self.model == p.model;
        let label = self.name == p.label;
        (device || model || label)
            .then_some(100 * u32::from(device) + 20 * u32::from(model) + 5 * u32::from(label))
    }
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
struct Route {
    from: Endpoint,
    to: Endpoint,
    ports: Option<(String, String)>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
struct Preset {
    hardware: Vec<Endpoint>,
    routes: BTreeSet<Route>,
    auto: bool,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Presets {
    saved: BTreeMap<String, Preset>,
    pub active: Option<String>,
    #[serde(skip)]
    signature: Option<Vec<Endpoint>>,
    #[serde(skip)]
    desired: BTreeSet<(u64, u64)>,
    #[serde(skip)]
    attempted: BTreeSet<(u64, u64)>,
    #[serde(skip)]
    previous_nodes: BTreeMap<Endpoint, String>,
    #[serde(skip)]
    observed: BTreeSet<(u64, u64)>,
    #[serde(skip)]
    disconnected: BTreeSet<(u64, u64)>,
    /// A queued patchbay disconnect wins over a stale snapshot until absence is observed.
    #[serde(skip)]
    awaiting_disconnect: BTreeSet<(u64, u64)>,
    /// Existing managed cables that carry the live sound at capture time.
    /// Save never rewires; an explicit or automatic recall releases them.
    #[serde(skip)]
    captured_live: BTreeSet<(u64, u64)>,
}
fn path() -> Result<std::path::PathBuf> {
    Ok(dirs::config_dir()
        .context("missing config directory")?
        .join("waft/audio-patchbay.json"))
}
impl Presets {
    pub fn load() -> Result<Self> {
        match std::fs::File::open(path()?) {
            Ok(f) => Ok(serde_json::from_reader(f)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn names(&self) -> Vec<String> {
        self.saved.keys().cloned().collect()
    }
    pub fn background(&self) -> bool {
        self.active.is_some() || self.saved.values().any(|p| p.auto)
    }
    fn persist(&self) -> Result<()> {
        use std::io::Write;
        let path = path()?;
        let dir = path.parent().context("missing parent")?;
        std::fs::create_dir_all(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut f, self)?;
        f.flush()?;
        f.persist(path)?;
        Ok(())
    }
    pub fn delete(&mut self, name: &str) -> Result<()> {
        let mut next = self.clone();
        anyhow::ensure!(next.saved.remove(name).is_some(), "unknown preset");
        if next.active.as_deref() == Some(name) {
            next.active = None;
            next.captured_live.clear();
            next.attempted.clear();
        }
        next.persist()?;
        *self = next;
        Ok(())
    }
    pub fn apply(&mut self, name: &str) -> Result<()> {
        anyhow::ensure!(self.saved.contains_key(name), "unknown preset");
        let mut next = self.clone();
        next.observed.clear();
        next.disconnected.clear();
        next.awaiting_disconnect.clear();
        next.active = Some(name.to_owned());
        next.captured_live.clear();
        next.attempted.clear();
        next.persist()?;
        *self = next;
        Ok(())
    }
    pub fn save(
        &mut self,
        name: &str,
        g: &AudioGraph,
        strict: &BTreeSet<String>,
        exact: bool,
        auto: bool,
    ) -> Result<()> {
        let next = self.capture(name, g, strict, exact, auto)?;
        next.persist()?;
        *self = next;
        Ok(())
    }
    fn capture(
        &self,
        name: &str,
        g: &AudioGraph,
        strict: &BTreeSet<String>,
        exact: bool,
        auto: bool,
    ) -> Result<Self> {
        anyhow::ensure!(
            !name.trim().is_empty() && name.len() <= 160,
            "invalid preset name"
        );
        let identities = node_identities(g, strict);
        let identity = |p: &GraphPort| {
            identities
                .get(p.node.as_str())
                .cloned()
                .unwrap_or_else(|| Endpoint::new(p, false))
        };
        let mut hardware: Vec<_> = identities.values().cloned().collect();
        hardware.sort();
        let mut routes = BTreeSet::new();
        let ports: BTreeMap<_, _> = g.ports.iter().map(|p| (p.serial, p)).collect();
        let incoming: BTreeSet<_> = g
            .cables
            .iter()
            .filter_map(|(_, b)| ports.get(b).map(|p| &p.node))
            .collect();
        let outgoing: BTreeSet<_> = g
            .cables
            .iter()
            .filter_map(|(a, _)| ports.get(a).map(|p| &p.node))
            .collect();
        for p in g
            .ports
            .iter()
            .filter(|p| p.output && (exact || terminal(p) || !incoming.contains(&p.node)))
        {
            let mut pending = vec![p.serial];
            let mut seen = BTreeSet::new();
            while let Some(out) = pending.pop() {
                if !seen.insert(out) {
                    continue;
                }
                for (_, id) in g.cables.iter().filter(|(o, _)| *o == out) {
                    let Some(q) = ports.get(id) else { continue };
                    if exact || terminal(q) || !outgoing.contains(&q.node) {
                        routes.insert(Route {
                            from: identity(p),
                            to: identity(q),
                            ports: exact.then(|| (p.port.clone(), q.port.clone())),
                        });
                    } else {
                        pending.extend(
                            g.ports
                                .iter()
                                .filter(|v| {
                                    v.node == q.node
                                        && v.output
                                        && (q.channel.is_empty() || v.channel == q.channel)
                                })
                                .map(|v| v.serial),
                        );
                    }
                }
            }
        }
        let mut next = self.clone();
        if auto {
            for other in next.saved.values_mut() {
                if matches_setup(&other.hardware, g) {
                    other.auto = false;
                }
            }
        }
        next.saved.insert(
            name.into(),
            Preset {
                hardware,
                routes,
                auto,
            },
        );
        next.previous_nodes = identities
            .iter()
            .map(|(node, ep)| (ep.clone(), node.to_string()))
            .collect();
        next.observed.clear();
        next.disconnected.clear();
        next.awaiting_disconnect.clear();
        next.signature = Some(inventory(g, &all_connections(g)));
        next.active = Some(name.into());
        next.attempted = g.cables.iter().copied().collect();
        next.captured_live = self
            .desired
            .intersection(&next.attempted)
            .copied()
            .collect();
        // Capturing a route through an intermediate bus is not an instruction
        // to add a parallel direct cable while the user is saving it.
        let _captured = next.reconcile(g);
        // attempted now suppresses capture-time additions. Keep the *applied*
        // ownership set until the caller's reconciliation delivers removals.
        next.desired = self.desired.clone();
        Ok(next)
    }
    pub fn reset_session(&mut self) {
        self.previous_nodes.clear();
        self.observed.clear();
        self.disconnected.clear();
        self.awaiting_disconnect.clear();
        self.signature = None;
        self.captured_live.clear();
        self.desired.clear();
        self.attempted.clear();
    }
    pub(crate) fn cable_action(
        &mut self,
        output: u64,
        input: u64,
        connect: bool,
        send: impl FnOnce(crate::pipewire_backend::NativeCommand) -> Result<()>,
    ) -> Result<()> {
        send(crate::pipewire_backend::NativeCommand::Cable {
            output,
            input,
            connect,
        })?;
        let pair = (output, input);
        if connect {
            self.awaiting_disconnect.remove(&pair);
            self.disconnected.remove(&pair);
        } else if self.active.is_some() {
            self.awaiting_disconnect.insert(pair);
            self.disconnected.insert(pair);
        }
        Ok(())
    }
    pub(crate) fn confirm_retirements(&mut self, pairs: &BTreeSet<(u64, u64)>) {
        for pair in pairs {
            self.observed.remove(pair);
            self.attempted.remove(pair);
        }
    }
    pub fn reconcile(&mut self, g: &AudioGraph) -> Option<crate::pipewire_backend::NativeCommand> {
        let mut desired = BTreeSet::new();
        let signature = inventory(g, &all_connections(g));
        if self.signature.as_ref() != Some(&signature) {
            if let Some((name, _)) = self
                .saved
                .iter()
                .filter(|(_, p)| p.auto && matches_setup(&p.hardware, g))
                .max_by_key(|(_, p)| p.hardware.iter().filter(|e| e.connection.is_some()).count())
                && self.active.as_ref() != Some(name) {
                    self.observed.clear();
                    self.disconnected.clear();
                    self.awaiting_disconnect.clear();
                    self.active = Some(name.clone());
                    self.captured_live.clear();
                    self.attempted.clear();
                }
            self.signature = Some(signature);
        }
        let Some(preset) = self.active.as_ref().and_then(|n| self.saved.get(n)) else {
            return if self.desired.is_empty() {
                None
            } else {
                self.desired.clear();
                Some(crate::pipewire_backend::NativeCommand::PresetLinks {
                    desired,
                    additions: vec![],
                })
            };
        };
        let live: BTreeSet<_> = g.ports.iter().map(|p| p.serial).collect();
        self.captured_live.retain(|pair| g.cables.contains(pair));
        desired.extend(self.captured_live.iter().copied());
        self.attempted
            .retain(|(a, b)| live.contains(a) && live.contains(b));
        let mut edits = Vec::new();
        let present: BTreeSet<_> = g.cables.iter().copied().collect();
        // Only a cable lost while we still wanted it is a manual override.
        // A cable deliberately retired by the last reconciliation may be retried.
        self.disconnected
            .extend(self.observed.difference(&present).copied());
        self.awaiting_disconnect
            .retain(|pair| present.contains(pair));
        self.disconnected.retain(|pair| {
            live.contains(&pair.0)
                && live.contains(&pair.1)
                && (!present.contains(pair) || self.awaiting_disconnect.contains(pair))
        });
        let assigned = assignment(&preset.hardware, g, &self.previous_nodes);
        self.previous_nodes = assigned
            .iter()
            .map(|(ep, node)| (ep.clone(), node.to_string()))
            .collect();
        for route in &preset.routes {
            let src = resolve(&route.from, g, true, &assigned);
            let dst = resolve(&route.to, g, false, &assigned);
            for a in &src {
                for b in &dst {
                    let matches = match &route.ports {
                        Some((x, y)) => a.port == *x && b.port == *y,
                        None => a.channel == b.channel || src.len() == 1 || dst.len() == 1,
                    };
                    let pair = (a.serial, b.serial);
                    if matches {
                        desired.insert(pair);
                    }
                    if matches
                        && self.attempted.insert(pair)
                        && !present.contains(&pair)
                        && !self.disconnected.contains(&pair)
                    {
                        edits.push(pair);
                    }
                }
            }
        }
        self.observed = desired.intersection(&present).copied().collect();
        self.attempted.retain(|pair| desired.contains(pair));
        if self.desired == desired && edits.is_empty() {
            None
        } else {
            self.desired = desired.clone();
            Some(crate::pipewire_backend::NativeCommand::PresetLinks {
                desired,
                additions: edits,
            })
        }
    }
}

fn terminal(p: &GraphPort) -> bool {
    p.hardware || p.class.starts_with("Stream/")
}
fn all_connections(g: &AudioGraph) -> BTreeSet<String> {
    g.ports
        .iter()
        .filter(|p| p.hardware)
        .map(|p| p.node.clone())
        .collect()
}
fn hardware_nodes(g: &AudioGraph) -> Vec<&GraphPort> {
    let mut seen = BTreeSet::new();
    g.ports
        .iter()
        .filter(|p| p.hardware && seen.insert(&p.node))
        .collect()
}
fn node_identities<'a>(
    g: &'a AudioGraph,
    strict: &BTreeSet<String>,
) -> BTreeMap<&'a str, Endpoint> {
    let mut nodes = hardware_nodes(g);
    nodes.sort_by_key(|p| &p.node);
    let mut counts = BTreeMap::new();
    nodes
        .into_iter()
        .map(|p| {
            let mut ep = Endpoint::new(p, strict.contains(&p.node));
            let count = counts.entry(ep.clone()).or_insert(0);
            ep.slot = *count;
            *count += 1;
            (p.node.as_str(), ep)
        })
        .collect()
}
fn inventory(g: &AudioGraph, strict: &BTreeSet<String>) -> Vec<Endpoint> {
    let mut eps: Vec<_> = node_identities(g, strict).into_values().collect();
    eps.sort();
    eps
}
fn matches_setup(saved: &[Endpoint], g: &AudioGraph) -> bool {
    saved.len() == hardware_nodes(g).len()
        && assignment(saved, g, &BTreeMap::new()).len() == saved.len()
}

/// Minimum-cost one-to-one assignment (rectangular Hungarian algorithm). A
/// dummy column per saved device leaves missing endpoints pending. Prefer a
/// complete assignment, then the strongest total identity evidence; never
/// assign a conflicting device. Stable node order breaks genuine ties.
fn assignment<'a>(
    saved: &[Endpoint],
    g: &'a AudioGraph,
    previous: &BTreeMap<Endpoint, String>,
) -> BTreeMap<Endpoint, &'a str> {
    let mut nodes = hardware_nodes(g);
    nodes.sort_by_key(|p| &p.node);
    let n = saved.len();
    let m = nodes.len() + n;
    let unmatched = (n as i64 + 1) * 256;
    let cost = |r: usize, c: usize| {
        if c >= nodes.len() {
            unmatched * (n as i64 + 1)
        } else {
            saved[r]
                .score(nodes[c])
                .map_or(unmatched * 2 * (n as i64 + 1), |s| {
                    // Continuity breaks ties; even all continuity bonuses together
                    // cannot override a single point of stronger identity evidence.
                    (128 - i64::from(s) - i64::from(saved[r].connection.is_some())) * (n as i64 + 1)
                        + i64::from(previous.get(&saved[r]) != Some(&nodes[c].node))
                })
        }
    };
    let mut u = vec![0; n + 1];
    let mut v = vec![0; m + 1];
    let mut owner = vec![0; m + 1];
    let mut prev = vec![0; m + 1];
    for i in 1..=n {
        owner[0] = i;
        let mut j = 0;
        let mut slack = vec![i64::MAX; m + 1];
        let mut visited = vec![false; m + 1];
        loop {
            visited[j] = true;
            let row = owner[j];
            let mut next = 0;
            let mut delta = i64::MAX;
            for k in 1..=m {
                if visited[k] {
                    continue;
                }
                let d = cost(row - 1, k - 1) - u[row] - v[k];
                if d < slack[k] {
                    slack[k] = d;
                    prev[k] = j;
                }
                if slack[k] < delta {
                    delta = slack[k];
                    next = k;
                }
            }
            for k in 0..=m {
                if visited[k] {
                    u[owner[k]] += delta;
                    v[k] -= delta;
                } else {
                    slack[k] -= delta;
                }
            }
            j = next;
            if owner[j] == 0 {
                break;
            }
        }
        while j != 0 {
            let k = prev[j];
            owner[j] = owner[k];
            j = k;
        }
    }
    nodes
        .iter()
        .enumerate()
        .filter_map(|(j, p)| {
            owner[j + 1]
                .checked_sub(1)
                .map(|i| (saved[i].clone(), p.node.as_str()))
        })
        .collect()
}
fn resolve<'a>(
    ep: &Endpoint,
    g: &'a AudioGraph,
    output: bool,
    assigned: &BTreeMap<Endpoint, &str>,
) -> Vec<&'a GraphPort> {
    if ep.hardware {
        return g
            .ports
            .iter()
            .filter(|p| p.output == output && assigned.get(ep).copied() == Some(p.node.as_str()))
            .collect();
    }
    let best = g
        .ports
        .iter()
        .filter(|p| p.output == output)
        .filter_map(|p| {
            ep.score(p)
                .map(|s| (s, std::cmp::Reverse(p.serial), &p.node))
        })
        .max();
    match best {
        Some((_, _, name)) => g
            .ports
            .iter()
            .filter(|p| p.output == output && p.node == *name)
            .collect(),
        None => vec![],
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn headphone(serial: u64, adapter: &str) -> GraphPort {
        GraphPort {
            serial,
            hardware: true,
            device: "11:22:33:44:55:66".into(),
            model: "Headphones".into(),
            class: "Audio/Sink".into(),
            connection: adapter.into(),
            label: "My headphones".into(),
            node: format!("headset-{adapter}"),
            channel: "FL".into(),
            ..Default::default()
        }
    }
    #[test]
    fn capture_over_managed_bus_preserves_path_until_recall() {
        let ports = [
            (1, "app", true),
            (2, "bus", false),
            (3, "bus", true),
            (4, "sink", false),
        ]
        .map(|(serial, n, output)| GraphPort {
            serial,
            node: n.into(),
            output,
            channel: "FL".into(),
            ..Default::default()
        });
        let g = AudioGraph {
            ports: ports.to_vec(),
            cables: vec![(1, 2), (3, 4)],
            ..Default::default()
        };
        let old = Presets {
            desired: g.cables.iter().copied().collect(),
            ..Default::default()
        };
        let mut captured = old
            .capture("logical", &g, &Default::default(), false, false)
            .expect("capture over managed bus preserves path until recall");
        if let Some(crate::pipewire_backend::NativeCommand::PresetLinks { desired, additions }) =
            captured.reconcile(&g)
        {
            assert!(additions.is_empty());
            assert!(g.cables.iter().all(|p| desired.contains(p)));
        }
        assert!(g.cables.iter().all(|p| captured.desired.contains(p)));
        captured.captured_live.clear();
        captured.attempted.clear();
        assert!(
            matches!(captured.reconcile(&g),Some(crate::pipewire_backend::NativeCommand::PresetLinks{desired,additions}) if desired==[(1,4)].into() && additions==[(1,4)])
        );
    }
    #[test]
    fn hotplug_preserves_equal_match_and_retries_only_policy_retired_routes() {
        use crate::pipewire_backend::NativeCommand::PresetLinks;
        let saved = headphone(10, "B");
        let mut weak = saved.clone();
        weak.device.clear();
        let player = GraphPort {
            serial: 31,
            node: "player".into(),
            class: "Stream/Output/Audio".into(),
            output: true,
            channel: "FL".into(),
            ..Default::default()
        };
        let capture = AudioGraph {
            ports: vec![player.clone(), saved],
            cables: vec![(31, 10)],
            ..Default::default()
        };
        let mut presets = Presets::default()
            .capture("music", &capture, &Default::default(), false, true)
            .expect("hotplug preserves equal match and retries only policy retired routes");
        presets.reset_session();
        let mut g = AudioGraph {
            ports: vec![player, weak.clone()],
            ..Default::default()
        };
        assert!(
            matches!(presets.reconcile(&g),Some(PresetLinks{additions,..}) if additions==[(31,10)])
        );
        g.cables.push((31, 10));
        assert!(presets.reconcile(&g).is_none());
        let mut a = headphone(5, "A");
        a.device.clear();
        g.ports.push(a);
        assert!(
            presets.reconcile(&g).is_none(),
            "equal evidence must not displace B"
        );
        g.ports.pop();
        assert!(presets.reconcile(&g).is_none());
        // Queue the patchbay disconnect, then let policy retire the very same
        // link before the registry reports the manual removal. Even a policy
        // acknowledgement must not win over the explicit user action.
        let mut manual = presets.clone();
        let mut overlap = g.clone();
        manual
            .cable_action(31, 10, false, |cmd| {
                assert!(matches!(
                    cmd,
                    crate::pipewire_backend::NativeCommand::Cable {
                        output: 31,
                        input: 10,
                        connect: false
                    }
                ));
                Ok(())
            })
            .expect("hotplug preserves equal match and retries only policy retired routes");
        overlap.ports.push(headphone(5, "A"));
        assert!(
            matches!(manual.reconcile(&overlap),Some(PresetLinks{desired,..}) if !desired.contains(&(31,10)))
        );
        overlap.cables.clear();
        manual.confirm_retirements(&BTreeSet::from([(31, 10)]));
        manual.reconcile(&overlap);
        overlap.ports.pop();
        assert!(
            matches!(manual.reconcile(&overlap),Some(PresetLinks{additions,..}) if additions.is_empty())
        );
        // Better evidence really does retire B. Its ports stay live throughout.
        g.ports.push(headphone(5, "A"));
        assert!(
            matches!(presets.reconcile(&g),Some(PresetLinks{additions,..}) if additions==[(31,5)])
        );
        // A disappears first, while the registry *still reports* the retired B
        // cable. Its subsequent removal is policy confirmation, not a user edit.
        let mut delayed = presets.clone();
        let mut stale = g.clone();
        stale.ports.pop();
        assert!(
            matches!(delayed.reconcile(&stale),Some(PresetLinks{additions,..}) if additions.is_empty())
        );
        stale.cables.clear();
        delayed.confirm_retirements(&BTreeSet::from([(31, 10)]));
        assert!(
            matches!(delayed.reconcile(&stale),Some(PresetLinks{additions,..}) if additions==[(31,10)])
        );
        assert!(delayed.reconcile(&stale).is_none());
        g.cables = vec![(31, 5)];
        assert!(presets.reconcile(&g).is_none());
        g.ports.pop();
        g.cables.clear();
        assert!(
            matches!(presets.reconcile(&g),Some(PresetLinks{additions,..}) if additions==[(31,10)])
        );
        g.cables.push((31, 10));
        presets.reconcile(&g);
        g.cables.clear();
        assert!(presets.reconcile(&g).is_none(), "manual disconnect");
        g.ports.push(headphone(5, "A"));
        presets.reconcile(&g);
        g.ports.pop();
        assert!(
            matches!(presets.reconcile(&g),Some(PresetLinks{additions,..}) if additions.is_empty()),
            "remember manual disconnect across reassignment"
        );
    }
    #[test]
    fn auto_recall_assigns_two_distinct_cables_with_identical_outputs() {
        let mut a = headphone(22, "A");
        a.device.clear();
        let mut b = headphone(10, "B");
        b.device.clear();
        let player = GraphPort {
            serial: 31,
            node: "player".into(),
            class: "Stream/Output/Audio".into(),
            output: true,
            channel: "FL".into(),
            ..Default::default()
        };
        for strict in [BTreeSet::from([b.node.clone()]), BTreeSet::new()] {
            let graph = AudioGraph {
                ports: vec![player.clone(), b.clone(), a.clone()],
                cables: vec![(31, 10), (31, 22)],
                ..Default::default()
            };
            let captured = Presets::default()
                .capture("both", &graph, &strict, false, true)
                .expect("auto recall assigns two distinct cables with identical outputs");
            let mut recalled: Presets =
                serde_json::from_slice(&serde_json::to_vec(&captured).expect("auto recall assigns two distinct cables with identical outputs")).expect("auto recall assigns two distinct cables with identical outputs");
            recalled.active = None;
            let mut live = graph;
            live.cables.clear();
            let Some(crate::pipewire_backend::NativeCommand::PresetLinks { desired, additions }) =
                recalled.reconcile(&live)
            else {
                panic!("missing recall")
            };
            assert_eq!(recalled.active.as_deref(), Some("both"));
            assert_eq!(desired, BTreeSet::from([(31, 10), (31, 22)]));
            assert_eq!(additions.into_iter().collect::<BTreeSet<_>>(), desired);
        }
    }
    #[test]
    fn loose_match_cannot_consume_only_pinned_candidate() {
        let mut a = headphone(1, "A");
        a.device.clear();
        let mut b = headphone(2, "B");
        b.device.clear();
        let saved = [Endpoint::new(&a, false), Endpoint::new(&b, true)];
        for ports in [vec![a.clone(), b.clone()], vec![b, a]] {
            assert!(matches_setup(
                &saved,
                &AudioGraph {
                    ports,
                    ..Default::default()
                }
            ));
        }
    }
    #[test]
    fn headphones_match_across_adapters_unless_pinned() {
        let a = headphone(10, "A");
        let b = headphone(22, "B");
        let loose = Endpoint::new(&a, false);
        assert!(loose.score(&b).is_some());
        assert!(Endpoint::new(&a, true).score(&b).is_none());
        let mut similar = b.clone();
        similar.device = "a different serial".into();
        assert_eq!(loose.score(&similar), None);
        assert!(!matches_setup(
            std::slice::from_ref(&loose),
            &AudioGraph {
                ports: vec![similar.clone()],
                ..Default::default()
            }
        ));
        similar.device.clear();
        assert!(loose.score(&b) > loose.score(&similar));
    }
    #[test]
    fn unknown_hardware_does_not_replace_active_preset_and_apps_are_not_hardware() {
        let a = headphone(1, "A");
        let app = GraphPort {
            serial: 2,
            node: "player".into(),
            class: "Stream/Output/Audio".into(),
            output: true,
            channel: "FL".into(),
            ..Default::default()
        };
        let g = AudioGraph {
            ports: vec![a.clone(), app.clone()],
            ..Default::default()
        };
        let setup = inventory(&g, &Default::default());
        let mut p = Presets::default();
        p.saved.insert(
            "known".into(),
            Preset {
                hardware: setup,
                routes: [Route {
                    from: Endpoint::new(&app, false),
                    to: Endpoint::new(&a, false),
                    ports: None,
                }]
                .into(),
                auto: true,
            },
        );
        assert!(p.reconcile(&g).is_some());
        assert_eq!(p.active.as_deref(), Some("known"));
        assert!(
            p.reconcile(&g).is_none(),
            "do not reassert a manually disconnected cable"
        );
        let mut changed = g.clone();
        let mut extra = headphone(4, "C");
        extra.node = "other".into();
        changed.ports.push(extra);
        assert!(!matches_setup(&p.saved["known"].hardware, &changed));
        p.reconcile(&changed);
        assert_eq!(p.active.as_deref(), Some("known"));
        assert!(
            p.reconcile(&g).is_none(),
            "unrelated device removal must not undo the manual disconnect"
        );
        let mut without_app = g.clone();
        without_app.ports.pop();
        p.reconcile(&without_app);
        assert!(
            p.reconcile(&g).is_some(),
            "complete pending route on app return"
        );
    }
}
