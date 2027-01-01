//! What RSPlayspace syncs between a Steam Frame and a PC (see
//! [`crate::sync`]): the user's preferences. Whatever describes one
//! machine or its tracking space stays per device.
//!
//! Every field of [`Settings`] is listed here, one side or the other; a
//! test fails when a new field is in neither list, so it cannot sync (or
//! stay behind) by accident.

use crate::settings::Settings;
use crate::sync::{Hub, Schema};

/// TCP port of the PC copy's listener (UDP discovery answers on the same
/// number). RSOverlay uses 24317.
pub const PORT: u16 = 24318;

pub static SCHEMA: Schema = Schema {
    app: "RSPlayspace",
    port: PORT,
    synced: &[
        // Grab, turn, recenter and auto-turn preferences.
        "grab",
        "turn",
        "height",
        "lying",
        "recenter",
        "autoturn",
        // Put the last offset back at start (the switch, not the offset).
        "offsets.restore",
        // Saved named offsets.
        "offsets.profiles",
    ],
    device: &[
        // Which grab-defaults revision this install has had.
        "grab.defaults_rev",
        // Where this room's floor is.
        "floor",
        // SteamVR boundary options: they write this machine's SteamVR settings.
        "boundary",
        // Each headset has its own room to warn about.
        "warning",
        // Update channel, skipped version, last version run.
        "updates",
        "debug",
        // The offset in effect and the room setup behind it: this tracking space.
        "offsets.last",
        "offsets.headset",
        "offsets.others",
        "offsets.room",
        // The sync switch itself is per device.
        "sync",
        // Each desktop has its own window.
        "window",
    ],
    atomic: &["offsets.profiles"],
    empty_lists: &[],
    empty_maps: &[],
};

pub type SettingsHub = Hub<Settings>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space::{Offset, M34};
    use toml::Value;

    /// Settings with every optional field filled in.
    fn full() -> Settings {
        let mut s = Settings::default();
        s.floor.last_fix = Some(0.02);
        s.floor.original = Some(M34::default());
        s.offsets.room = Some(crate::settings::Room::default());
        s.offsets.profiles.push(crate::settings::Profile {
            name: "desk".into(),
            offset: Offset::default(),
        });
        s.boundary.alpha = Default::default();
        s
    }

    #[test]
    fn every_field_is_classified() {
        let doc = Value::try_from(full()).unwrap();
        let all = SCHEMA.flatten(&doc);
        assert!(all.len() > 20);
        let unclassified: Vec<_> = all
            .keys()
            .filter(|p| SCHEMA.classify(p).is_none())
            .collect();
        assert!(
            unclassified.is_empty(),
            "not in synced or device: {unclassified:?}"
        );
    }

    #[test]
    fn device_specific_fields_never_sync() {
        let doc = Value::try_from(full()).unwrap();
        let synced = SCHEMA.synced_fields(&doc);
        for bad in [
            "floor",
            "boundary",
            "updates",
            "debug",
            "offsets.last",
            "offsets.room",
            "sync",
            "window",
            "grab.defaults_rev",
        ] {
            assert!(
                synced
                    .keys()
                    .all(|p| !(p == bad || p.starts_with(&format!("{bad}.")))),
                "{bad} must stay on the device"
            );
            assert!(!SCHEMA.is_synced(bad));
        }
        for good in [
            "grab.left",
            "grab.speed",
            "turn.snap_deg",
            "recenter.offsets",
            "autoturn.enabled",
            "offsets.restore",
            "offsets.profiles",
        ] {
            assert!(synced.contains_key(good), "{good}");
        }
    }

    #[test]
    fn a_synced_copy_keeps_its_own_room_and_boundary() {
        use crate::sync::{Field, Role};
        let dir = std::env::temp_dir().join(format!("rsp-sync-{}", std::process::id()));
        let hub = Hub::<Settings>::new(&SCHEMA, &dir);
        let mut mine = Settings::default();
        mine.boundary.turned_off = true;
        mine.floor.last_fix = Some(0.5);
        mine.offsets.last = Offset {
            pos: [1.0, 0.0, 2.0],
            yaw: 0.5,
            ..Offset::ZERO
        };
        hub.exchange(&mut mine);
        let take = |p: &str, v: Value| Field {
            path: p.into(),
            ts: crate::sync::now_ms(),
            value: v,
        };
        hub.merge_remote(
            vec![
                take("grab.speed", Value::Float(2.5)),
                take("boundary.turned_off", Value::Boolean(false)),
                take("offsets.last.yaw", Value::Float(3.0)),
                take("floor.last_fix", Value::Float(9.0)),
            ],
            Role::Pc,
            crate::sync::now_ms(),
            true,
            false,
        )
        .unwrap();
        assert!(hub.exchange(&mut mine));
        assert_eq!(mine.grab.speed, 2.5);
        assert!(mine.boundary.turned_off);
        assert_eq!(mine.floor.last_fix, Some(0.5));
        assert_eq!(mine.offsets.last.yaw, 0.5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
