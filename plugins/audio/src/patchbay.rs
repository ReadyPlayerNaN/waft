//! PipeWire audio topology. Global IDs are kept private to the owning mainloop;
//! callers address ports by object serial and every edit resolves it anew.
use pipewire as pw;
use pw::spa::utils::dict::DictRef;
use std::collections::BTreeMap;
use waft_plugin::entity::audio::{AudioGraph, GraphPort};

#[derive(Default)]
pub(crate) struct RegistryGraph {
    objects: BTreeMap<u32, (pw::types::ObjectType, BTreeMap<String, String>)>,
}
impl RegistryGraph {
    pub fn insert(&mut self, id: u32, kind: pw::types::ObjectType, props: &DictRef) {
        self.objects.insert(
            id,
            (
                kind,
                props
                    .iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            ),
        );
    }
    pub fn enrich_device(&mut self, id: u32, props: &DictRef) {
        if let Some((_, record)) = self.objects.get_mut(&id) {
            record.extend(props.iter().map(|(k, v)| (k.to_owned(), v.to_owned())));
        }
    }
    pub fn remove(&mut self, id: u32) -> bool {
        self.objects.remove(&id).is_some()
    }
    pub fn snapshot(&self) -> AudioGraph {
        use pw::types::ObjectType::{Port, Link};
        let mut graph = AudioGraph::default();
        let mut ids = BTreeMap::new();
        for (id, (ty, p)) in &self.objects {
            if *ty != Port || !p.get("format.dsp").is_some_and(|s| s.contains("audio")) {
                continue;
            }
            let Some((_, n)) = p
                .get("node.id")
                .and_then(|i| i.parse::<u32>().ok())
                .and_then(|i| self.objects.get(&i))
            else {
                continue;
            };
            let Some(serial) = p.get("object.serial").and_then(|s| s.parse().ok()) else {
                continue;
            };
            let d = n
                .get("device.id")
                .and_then(|i| i.parse::<u32>().ok())
                .and_then(|i| self.objects.get(&i))
                .map(|(_, props)| props);
            let key = |keys: &[&str]| {
                keys.iter()
                    .find_map(|k| d.and_then(|m| m.get(*k)))
                    .cloned()
                    .unwrap_or_default()
            };
            let node = n.get("node.name").cloned().unwrap_or_default();
            let class = n.get("media.class").cloned().unwrap_or_default();
            graph.ports.push(GraphPort {
                serial,
                label: n
                    .get("node.description")
                    .or(n.get("application.name"))
                    .unwrap_or(&node)
                    .clone(),
                node,
                class,
                output: p.get("port.direction").is_some_and(|s| s == "out"),
                port: p.get("port.name").cloned().unwrap_or_default(),
                channel: p.get("audio.channel").cloned().unwrap_or_default(),
                hardware: d.is_some(),
                device: key(&["api.bluez5.address", "device.serial"]),
                model: key(&["device.product.name", "device.nick", "device.description"]),
                connection: key(&[
                    "api.bluez5.path",
                    "device.bus-path",
                    "device.bus-id",
                    "sysfs.path",
                    "object.path",
                ]),
            });
            ids.insert(*id, serial);
        }
        for (ty, p) in self.objects.values() {
            if *ty == Link {
                let get = |k| {
                    p.get(k)
                        .and_then(|v| v.parse::<u32>().ok())
                        .and_then(|id| ids.get(&id))
                        .copied()
                };
                if let (Some(a), Some(b)) = (get("link.output.port"), get("link.input.port")) {
                    graph.cables.push((a, b));
                }
            }
        }
        graph.ports.sort_by_key(|p| p.serial);
        graph.cables.sort_unstable();
        graph
    }
    pub fn edit(
        &self,
        core: &pw::core::CoreRc,
        registry: &pw::registry::RegistryRc,
        a: u64,
        b: u64,
        connect: bool,
        managed: bool,
    ) -> anyhow::Result<Option<pw::link::Link>> {
        use pw::types::ObjectType::{Port, Link};
        let lookup = |serial: u64, dir: &str| {
            self.objects
                .iter()
                .find(|(_, (ty, p))| {
                    *ty == Port
                        && p.get("port.direction").is_some_and(|v| v == dir)
                        && p.get("format.dsp").is_some_and(|v| v.contains("audio"))
                        && p.get("object.serial").and_then(|v| v.parse::<u64>().ok())
                            == Some(serial)
                })
                .map(|(id, _)| id.to_string())
        };
        let a = lookup(a, "out").ok_or_else(|| anyhow::anyhow!("output disappeared"))?;
        let b = lookup(b, "in").ok_or_else(|| anyhow::anyhow!("input disappeared"))?;
        let link = self.objects.iter().find(|(_, (ty, p))| {
            *ty == Link
                && p.get("link.output.port") == Some(&a)
                && p.get("link.input.port") == Some(&b)
        });
        match (connect, link) {
            (true, None) => {
                let props = pw::properties::properties! {"link.output.port"=>a.as_str(),"link.input.port"=>b.as_str(),"object.linger"=>if managed {"false"} else {"true"}};
                let proxy = core.create_object::<pw::link::Link>("link-factory", &props)?;
                if managed {
                    return Ok(Some(proxy));
                }
            }
            (false, Some((id, _))) => {
                registry.destroy_global(*id).into_result()?;
            }
            _ => {}
        }
        Ok(None)
    }
}
