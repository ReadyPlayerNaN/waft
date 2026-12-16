# waft-basics-daemon

Bundled daemon process hosting four small plugins under one binary and one
tokio runtime, with **one daemon connection per hosted plugin** so each keeps
its identity (name, URN prefix, manifest, actions):

| Hosted plugin | Entity types | Purpose |
|---|---|---|
| `clock` | `clock` | Current time and date, locale-aware, optional `on_click` |
| `caffeine` | `sleep-inhibitor` | Prevent sleep/screensaver (Portal/ScreenSaver), exclusive `toggle` |
| `internal-apps` | `app` | Launchable entries for waft's own apps (`waft-settings`, `open-page`) |
| `xdg-apps` | `app` | Launchable entries discovered from XDG `.desktop` files (live re-scan on changes) |

Hosted plugins answer `can_stop() == false`: the daemon never disconnects an
individual identity because a running bundle has no mechanism to re-open a
single connection. The process exits only when the whole bundle stops.

## Configuration

Per-plugin configuration keys are unchanged (hosted identities keep their
plugin ids):

```toml
[[plugins]]
id = "clock"
on_click = "gnome-calendar"   # optional
```

## Discovery

`waft-basics-daemon provides` prints a manifest whose `bundled` array lists
the hosted identities; the daemon expands each into its own plugin entry
pointing at this binary and spawns it once for all of them.
