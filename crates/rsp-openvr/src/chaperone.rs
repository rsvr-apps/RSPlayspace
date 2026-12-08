//! Playspace: IVRChaperone (live play area, zero-pose reset) and
//! IVRChaperoneSetup (the working copy that moves the universe).
//!
//! Moving the playspace means rewriting the standing (and seated) zero
//! pose, the transform from the universe origin to raw tracking space,
//! and committing it to the live config. Every app, including SteamVR's
//! own bounds, sees the new origin from the next frame.

use crate::sys::{self, HmdMatrix34_t, HmdQuad_t};
use crate::{OpenVr, OpenVrError};

pub use sys::HmdQuad_t as Quad;

pub struct Chaperone<'a> {
    c: rsvr_openvr::Chaperone<'a>,
}

pub struct ChaperoneSetup<'a> {
    s: rsvr_openvr::ChaperoneSetup<'a>,
}

/// Which config [`ChaperoneSetup::commit`] writes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ConfigFile {
    /// What the compositor and every app use; persisted by SteamVR.
    Live,
    /// Temporary; never written to disk.
    Temp,
}

impl ConfigFile {
    fn raw(self) -> sys::EChaperoneConfigFile {
        match self {
            ConfigFile::Live => sys::EChaperoneConfigFile::EChaperoneConfigFile_Live,
            ConfigFile::Temp => sys::EChaperoneConfigFile::EChaperoneConfigFile_Temp,
        }
    }
}

/// Tracking universe for zero-pose reads and writes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Universe {
    Seated,
    Standing,
}

impl OpenVr {
    /// Acquire IVRChaperone_004.
    pub fn chaperone(&self) -> Result<Chaperone<'_>, OpenVrError> {
        Ok(Chaperone {
            c: self.get("IVRChaperone_004")?,
        })
    }

    /// Acquire IVRChaperoneSetup_006.
    pub fn chaperone_setup(&self) -> Result<ChaperoneSetup<'_>, OpenVrError> {
        Ok(ChaperoneSetup {
            s: self.get("IVRChaperoneSetup_006")?,
        })
    }
}

impl Chaperone<'_> {
    /// Room setup has been done and the chaperone is usable.
    pub fn calibrated(&self) -> bool {
        matches!(
            self.c.get_calibration_state(),
            Ok(sys::ChaperoneCalibrationState::ChaperoneCalibrationState_OK)
        )
    }

    /// Play area width × depth in metres.
    pub fn play_area_size(&self) -> Option<(f32, f32)> {
        self.c.get_play_area_size().ok().flatten()
    }

    /// Re-read the live config (after another app changed it).
    pub fn reload(&self) {
        let _ = self.c.reload_info();
    }

    /// SteamVR's own recenter: the current head position and heading
    /// become the centre of `u`.
    pub fn recenter(&self, u: Universe) {
        let o = match u {
            Universe::Seated => sys::ETrackingUniverseOrigin::TrackingUniverseSeated,
            Universe::Standing => sys::ETrackingUniverseOrigin::TrackingUniverseStanding,
        };
        let _ = self.c.reset_zero_pose(o);
    }

    pub fn bounds_visible(&self) -> bool {
        self.c.are_bounds_visible().unwrap_or(false)
    }

    /// Keep the chaperone bounds drawn (or let SteamVR decide again).
    pub fn force_bounds_visible(&self, on: bool) {
        let _ = self.c.force_bounds_visible(on);
    }
}

impl ChaperoneSetup<'_> {
    /// Write the working copy to `file`. False if SteamVR refused.
    pub fn commit(&self, file: ConfigFile) -> bool {
        self.s.commit_working_copy(file.raw()).unwrap_or(false)
    }

    /// Throw the working copy away (back to live).
    pub fn revert(&self) {
        let _ = self.s.revert_working_copy();
    }

    /// Reload the working copy from `file` (picks up changes made by
    /// SteamVR or other apps since).
    pub fn reload_from_disk(&self, file: ConfigFile) {
        let _ = self.s.reload_from_disk(file.raw());
    }

    /// Working zero pose: universe origin → raw tracking.
    pub fn working_zero_pose(&self, u: Universe) -> Option<HmdMatrix34_t> {
        match u {
            Universe::Seated => self.s.get_working_seated_zero_pose_to_raw_tracking_pose(),
            Universe::Standing => self.s.get_working_standing_zero_pose_to_raw_tracking_pose(),
        }
        .ok()
        .flatten()
    }

    /// Live seated zero pose (seated origin → raw tracking), straight
    /// from the room setup: previews in the working copy don't show here.
    pub fn live_seated_zero_pose(&self) -> Option<HmdMatrix34_t> {
        self.s
            .get_live_seated_zero_pose_to_raw_tracking_pose()
            .ok()
            .flatten()
    }

    pub fn set_working_zero_pose(&self, u: Universe, m: &HmdMatrix34_t) {
        let _ = match u {
            Universe::Seated => self.s.set_working_seated_zero_pose_to_raw_tracking_pose(m),
            Universe::Standing => self
                .s
                .set_working_standing_zero_pose_to_raw_tracking_pose(m),
        };
    }

    /// Collision bounds (wall quads) of the working copy, in standing space.
    pub fn working_bounds(&self) -> Vec<HmdQuad_t> {
        self.s
            .get_working_collision_bounds_info()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// Collision bounds of the live config, in standing space.
    pub fn live_bounds(&self) -> Vec<HmdQuad_t> {
        self.s
            .get_live_collision_bounds_info()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn set_working_bounds(&self, quads: &[HmdQuad_t]) {
        let _ = self.s.set_working_collision_bounds_info(quads);
    }

    /// Working play area rectangle (4 corners, standing space).
    pub fn working_play_area(&self) -> Option<HmdQuad_t> {
        self.s.get_working_play_area_rect().ok().flatten()
    }

    /// Working play area width × depth in metres.
    pub fn working_play_area_size(&self) -> Option<(f32, f32)> {
        self.s.get_working_play_area_size().ok().flatten()
    }

    pub fn set_working_play_area_size(&self, x: f32, z: f32) {
        let _ = self.s.set_working_play_area_size(x, z);
    }

    pub fn show_preview(&self, on: bool) {
        let _ = if on {
            self.s.show_working_set_preview()
        } else {
            self.s.hide_working_set_preview()
        };
    }
}
