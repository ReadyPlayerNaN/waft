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
individual identity, because a clean connection EOF ends that identity's
supervisor instead of re-opening it. The process exits only when the daemon
goes away (every hosted connection ends with a clean EOF).

## Crash containment

Every hosted runtime runs under its own supervisor. A panic or runtime error
kills only that identity's connection: the supervisor rebuilds the plugin
(re-invoking its build closure) and reconnects after an exponential backoff
(1 s doubling to a 30 s cap, schedule reset once a runtime lived over a
minute), while the other hosted connections keep running. The daemon keeps
the binary's spawn entry alive as long as any identity remains connected, so
it never spawns a duplicate bundle process while a supervisor is restarting
one identity; once every identity is gone (process death), the standard
crash tracking and respawn apply.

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
