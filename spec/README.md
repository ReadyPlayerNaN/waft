# Daemon verification

Run from the repository root with Spock 0.21.0. The Rust tests replay fixed inputs from the models and export actual observations from `crates/waft/src/daemon/spock.rs`. They use a private socket pair, a synthetic provider connection and `/usr/bin/true` for process spawn bookkeeping. No desktop services or Rust Spock dependency are required.

```sh
set -e
spock spec/
mkdir -p target
export SPOCK_TRACE_DIR="$(mktemp -d "$PWD/target/spock.XXXXXXXX")"
TMPDIR="$SPOCK_TRACE_DIR" cargo test --locked -p waft --lib daemon::spock
for model in demand recovery actions; do
    spock trace "spec/$model.spock" "$SPOCK_TRACE_DIR"/"${model}"_*.ndjson \
        --model "$model" --require-all-actions --require-all-fields-every-state
done
```

- `demand` models two apps and one outstanding stop query, including resubscription during shutdown. `any_apps` proves subscriber protection and the last-unsubscribe rule for arbitrary app sets under those assumptions. The traces exercise stop consent and retry with one app, forcing the retry deadline due rather than measuring elapsed time.
- `recovery` follows one continuously observed URN across five crashes within one window. `spawned` means the daemon recorded a successful spawn, not that a replacement is ready. `signal` is the last notification seen by the client. The model ends at the breaker; it does not cover window rollover, later demand, or hosted backoff.
- `actions` checks three request IDs, two exclusive pairs, completion and a zero timeout. The tests also check the commands and replies. `concurrency` checks reachability separately, since trace replay does not check branching properties.

To regenerate the shortest input sequence for the stale-to-outdated case:

```sh
spock trace gen spec/recovery.spock --model recovery --goal State::escalated \
    --max-depth 10 --limit 1 --inputs-only
```
