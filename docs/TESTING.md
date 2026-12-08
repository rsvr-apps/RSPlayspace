# Testing without a headset

Same rules as RSOverlay: changes are verified automatically, by a person
or an AI agent, without putting on a headset. Headset testing is for what
genuinely needs SteamVR (listed at the end).

```sh
cargo test --workspace                 # everything below that runs anywhere
cargo test --workspace -- --ignored    # + live tests on this PC (see each)
cargo clippy --workspace --all-targets -- -D warnings
```

## Harnesses

| What | Where | How it works |
|---|---|---|
| **Playspace engine** | `crates/rsp-core/src/engine.rs` (tests) | The whole VR loop's decisions (grabbing, hand-over-hand, glitch frames, recenters in reset / keep / automatic mode, room setup, snap and smooth turn, Fix floor and Undo, crash recovery on start, clean exit) run as scripted frames against `Fake`, a stand-in for SteamVR's chaperone working copy, preview and live config. Asserts on what a game would see (a device's standing pose) and on what reached SteamVR (preview on / off, commits). |
| **Playspace math** | `crates/rsp-core/src/space.rs` | Zero poses, seated following standing, bounds staying in the room, grab and turn keeping the grabbed point and the pivot still, zero-pose validation. |
| **Auto-turn and cable counter** | `crates/rsp-core/src/autoturn.rs` | A 3 × 3 m room: straight and slanted approaches, walls behind, re-arm distance, corners, untwisting, smooth turns over time, the counter across the ±180° seam, tracking gaps and recenters. |
| **UI with laser input** | `crates/rsp-app/src/ui.rs` (`laser` tests) | Real egui frames fed with SteamVR-style pointer moves and clicks at each control's drawn spot (`track` records them): tabs, checkboxes changing settings, typing and saving a profile, row buttons, the OVRAS buttons, the About tab (Check now, Install update, Release page, Report a problem, Open logs, Install updates automatically, Include test builds, the install progress and Restart, an automatic install finished: "vX is installed: it starts next time SteamVR starts RSPlayspace" in the footer and About with Restart now, also after a later check, a failed automatic install shown quietly with Try again, "Updated to vX" said once, Skip this version, the footer's update notice, Steam and local builds without update buttons). |
| **Updates: release check** | `crates/rsp-app/src/update.rs` (`tests`) | Sample GitHub `/releases` JSON, no network: newest version wins, semver order with `-beta.N`, pre-releases only with *Include test builds*, drafts and foreign release pages ignored, a skipped version hidden but the next one offered, download URLs outside this repo's releases dropped, checksum files parsed, the issue link carrying the version, local / Steam builds never checking, restart arguments. |
| **Updates: install** | `crates/rsp-app/src/update.rs` (`sandbox`) | A fake release server (transport) and a throwaway `rsplayspace.exe` in a temp folder: download with progress, real SHA-256 (Windows CNG), a changed byte / non-exe / unreadable checksum rejected, foreign URLs never reaching the transport, the swap and the next start's cleanup, a locked exe left untouched, and the restarted copy waiting for a real process to exit. The real `Updater` and worker thread over a fake backend (`Updater::with_backend`): a found version installed with no click and never twice, with automatic installs off only offered (Install still works), a skipped version never installed, a failed checksum not installed and retried only at the next check. |
| **Updates, live** | `update::live::live_check_reaches_github` (ignored) | One real request to GitHub's releases API; prints what it would offer. |
| **Settings** | `crates/rsp-core/src/settings.rs` | TOML round trip, defaults for missing keys, a broken file set aside, the one-time `[updates]` migration (an old beta file gets checks, automatic installs and test builds on, the revision is stored, a later user change sticks), test builds following the build's channel, the once-only "Updated to" version note. |
| **OVRAS import** | `crates/rsp-core/src/migrate.rs` | A sample of OVRAS's Qt ini: every mapped setting, unit conversions, numbered offset profiles, no duplicates on re-import, bad values ignored. |
| **OVRAS import, live** | `migrate::imports_the_real_ovras_ini` (ignored) | Imports this PC's real OVRAS settings into defaults and prints the result. Reads only. |
| **Bindings** | `crates/rsp-app/src/vr.rs` | Action manifest and every default binding parse; held actions never use "double" (SteamVR only pulses it). |
| **OpenVR bindings** | `crates/rsp-openvr` | Built on [rsvr-openvr](https://github.com/rsvr-apps/rsvr-openvr), whose function tables are generated from Valve's headers (IVROverlay_024 etc. from SDK 1.14.15) with compile-time size checks. |
| **Images** | `rsplayspace --screenshot DIR`, `python tools/make-overview.py` | Headless 1920×1080 renders of every dashboard tab (the store pictures in `docs/store`) and the overview, plus About with an update downloading (`dashboard-about-update.png`), installed and waiting for the next start (`dashboard-about-installed.png`) and the first start after an update (`dashboard-about-updated.png`). Set `RSP_NOTES` to a release's notes when building to see What's new filled in. Look at them to check layout. |

## Rules for new work

- Every feature or fix comes with a way to verify it here: a unit /
  scripted-session test, a fake for the SteamVR or OS part, or a render
  to look at. Build the harness as part of the change.
- Never test with side effects on the real desktop or SteamVR (moving the
  real playspace, committing a chaperone, launching SteamVR); use a
  sandbox like the ones above.
- Only call something "needs headset testing" when no harness can reach
  it, and say why.

## Still needs a headset

- **SteamVR's real behaviour with the preview:** that the working-set
  preview moves the origin the same frame, keeps the bounds in the room,
  and that a crash leaves nothing behind. Only the real compositor
  implements it.
- **The Steam Frame's recenter bursts:** the 1.5 s quiet spell is from
  logs, not a live headset.
- **The OVRAS rotation sign:** imported profiles assume OVRAS turns the
  same way we do; check one turned profile.
- **How it feels:** grab comfort, the dashboard's size and text.
