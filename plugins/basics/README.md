# waft-plugin-basics

Built-in plugins **linked into the waft daemon process**: `clock`,
`caffeine`, `internal-apps` and `xdg-apps`. This crate is a library — the
daemon calls [`entries`][0] at startup and hosts each plugin in-process.

## Hosting model

Each built-in plugin runs as a supervised task inside the daemon with a
**virtual daemon connection** (in-memory channels speaking the same
`PluginMessage`/`PluginCommand` protocol as socket plugins). Identities,
URN prefixes, manifests, exclusive actions and plugin-status behave
exactly like separate plugin processes.

**Panic containment**: a plugin panic kills only that identity's runtime
task. The daemon's host supervisor tears the virtual connection down
(`EntityStale` to subscribers) and rebuilds the plugin after an
exponential backoff (1 s doubling to a 30 s cap, schedule reset once a
runtime lived over a minute). Built-in plugins answer
`can_stop() == false`: the daemon never stops an individual identity, it
only rebuilds it after a failure. After the crash circuit breaker trips
(5 crashes in 60 s), the identity stays down until an app demands it
again.

## Configuration

Per-plugin configuration keys are unchanged (hosted identities keep
their plugin ids):

```toml
[[plugins]]
id = "clock"
on_click = "gnome-calendar"   # optional
```

[0]: https://docs.rs/waft-plugin-basics
