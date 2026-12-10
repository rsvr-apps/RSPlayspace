# Store screenshots

1920×1080 renders of RSPlayspace's SteamVR dashboard tab: the real UI,
drawn offscreen with demo values (an offset, three saved profiles, a floor
fix, 1.6 cable turns). Nothing comes from a real headset or settings file.
The layout is exactly the VR one (1067 × 600 points), drawn at 1.8 px per
point instead of 1.5.

| File | Shows |
| --- | --- |
| `overview.png` | all of the below in one shareable image (`python tools/make-overview.py`) |
| `dashboard-move.png` | Move: grab the world, the offset, what a recenter does |
| `dashboard-turn.png` | Turn: snap / smooth turn, turn by hand, cable counter |
| `dashboard-floor.png` | Floor: fix floor with undo |
| `dashboard-autoturn.png` | Auto-turn: walls, untwisting the cable, boundary warning |
| `dashboard-profiles.png` | Profiles: saved offsets, coming from OpenVR Advanced Settings |

Regenerate (after UI changes):

```sh
cargo run -p rsp-app -- --screenshot docs/store
python tools/make-overview.py   # rebuild overview.png (needs Pillow)
```
