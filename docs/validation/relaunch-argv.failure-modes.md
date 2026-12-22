# Relaunch replays the launch arguments (Windows and Linux)

This inventory was written before the tests and before changing production
code. It covers `relaunch_app` ("Reset and restart" and the Linux update
restart).

## Cause

On Windows and Linux `relaunch_app` calls `app.request_restart()`. Tauri's
restart spawns the binary again with the original process arguments
(`env.args_os` minus argv[0]). A session that was started by opening or
extracting `a.zip` therefore opens or extracts `a.zip` again after the
restart. macOS uses the helper that runs `open` without arguments, so it is
not affected, except for the dev fallback that also reaches `request_restart`.

## Design

- `relaunch_app` sets the environment variable `ZINNIA_RESTART_REPLAY` to
  `<old pid>:<unix seconds>` right before `request_restart()`, and only on
  the path that really calls it. The restarted process inherits it.
- `main` takes the marker first: it reads it, removes it from the
  environment, and stores one boolean for this process. This happens before
  any thread or child process exists, so nothing else can inherit it.
- While the boolean is true, the launch argv is reduced to argv[0] as if
  Zinnia had been started with no arguments. Both readers of the launch
  arguments (`collect_cli_context` in `main`, and
  `resolve_cli_context_with_handoffs` in `setup`) go through the same
  `cli_argv_lossy`, so one filter covers file-open, `--extract`,
  `--compress` and `--zinnia-shell-handoff`.
- Later opens (single-instance callback, OS open events) never read the
  launch argv and are not filtered.
- The value is `<pid>:<seconds>` so a stale or foreign value cannot hide the
  files of a normal launch: it is accepted only when it parses, the pid is
  not this process's own pid, and the time is within 60 seconds of now. A
  restart spawns the new process within moments of setting the marker.

## Failure inventory

1. No marker: the launch argv must stay untouched, including a launch that
   has file arguments.
2. Marker present and fresh: file, `--extract`, `--compress` and
   `--zinnia-shell-handoff` arguments are all dropped; argv[0] survives.
3. Empty, non-numeric, missing-colon, extra-field or negative marker values
   must be rejected, so a foreign `ZINNIA_RESTART_REPLAY=1` does nothing.
4. A marker older than 60 seconds must be rejected (stale value left by an
   exit that was deferred, or by a shell that exported it).
5. A marker whose pid equals the current pid is rejected: a process never
   restarts itself, so it cannot be a real replay.
6. A marker timestamp slightly in the future (clock step) must still be
   accepted within the same window; a far-future one rejected.
7. The marker must be removed from the environment at startup. If it stayed,
   children of the restarted process would inherit it, and a second restart
   would look fresh by accident. A second restart sets a new value anyway.
8. Arguments must be ignored once: the filter applies to the launch argv
   only; it must not suppress the single-instance callback or open events
   that arrive after the restart.
9. The marker must not be set on macOS when the helper path runs, because
   that path does not call `request_restart()`. It is set only just before
   `request_restart()` (the macOS dev fallback shares that path).
10. Single-instance: the plugin forwards the argv of a second process to the
    primary. If the restarted process starts while the old one is still
    alive, it forwards the replayed argv to the old process, whose callback
    would route them. The old process records that a restart is pending and
    its callback ignores forwarded argv from then on. The old process is
    going away, so nothing the user could still deliver to it is kept. In
    the normal order the old process destroys its single-instance socket
    before the restart is spawned, so the restarted process is the primary
    and its own argv filter applies.
11. E2E/WebDriver launches pass `ZINNIA_E2E*` environment variables and
    plugin arguments, not marker values; they are unaffected unless the
    marker is set, which only `relaunch_app` does.

## Tests

The decision is two pure functions so no test changes the process
environment: `restart_marker_is_fresh(marker, own_pid, now_secs)` and
`launch_args_after_restart(replayed, args)`. Unit tests in
`src-tauri/src/platform/relaunch.rs` cover items 1-6; items 7-10 are covered
by code structure and review. Repeat with:

```sh
cargo test --locked --manifest-path src-tauri/Cargo.toml relaunch
```

Evidence boundary: a real Windows or Linux restart with an archive argument
needs a packaged app and is not run here.
