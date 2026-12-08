//! IVRSettings: SteamVR's settings store (`steamvr.vrsettings` layered
//! over each driver's defaults). Reads give the value in effect; writes
//! go to the user's file, which SteamVR saves.

use crate::{OpenVr, OpenVrError};
use rsvr_openvr::sys::EVRSettingsError;

pub struct VrSettings<'a> {
    s: rsvr_openvr::Settings<'a>,
}

impl OpenVr {
    /// Acquire IVRSettings_003.
    pub fn settings(&self) -> Result<VrSettings<'_>, OpenVrError> {
        Ok(VrSettings {
            s: self.get("IVRSettings_003")?,
        })
    }
}

impl VrSettings<'_> {
    /// The value in effect (user's or the default); `None` if unknown.
    pub fn get_bool(&self, section: &str, key: &str) -> Option<bool> {
        self.s.get_bool(section, key).ok()
    }

    /// Like [`Self::get_bool`], but a setting nobody set and SteamVR has
    /// no default for reads as `default`. PC SteamVR ships no default for
    /// `steamvr/disableChaperone` (the Steam Frame's does), so "Turn off
    /// the boundary" read nothing there and never wrote it (owner).
    pub fn get_bool_or(&self, section: &str, key: &str, default: bool) -> Option<bool> {
        match self.s.get_bool(section, key) {
            Ok(v) => Some(v),
            Err(rsvr_openvr::Error::Settings(
                EVRSettingsError::VRSettingsError_UnsetSettingHasNoDefault,
            )) => Some(default),
            Err(_) => None,
        }
    }

    pub fn get_i32(&self, section: &str, key: &str) -> Option<i32> {
        self.s.get_int32(section, key).ok()
    }

    pub fn get_f32(&self, section: &str, key: &str) -> Option<f32> {
        self.s.get_float(section, key).ok()
    }

    pub fn set_bool(&self, section: &str, key: &str, v: bool) -> bool {
        self.s.set_bool(section, key, v).is_ok()
    }

    pub fn set_i32(&self, section: &str, key: &str, v: i32) -> bool {
        self.s.set_int32(section, key, v).is_ok()
    }

    pub fn set_f32(&self, section: &str, key: &str, v: f32) -> bool {
        self.s.set_float(section, key, v).is_ok()
    }

    /// Drop the user's value so the default applies again.
    pub fn remove_key(&self, section: &str, key: &str) -> bool {
        self.s.remove_key_in_section(section, key).is_ok()
    }

    /// Drop a whole section (our own, `rsvr_apps`).
    pub fn remove_section(&self, section: &str) -> bool {
        self.s.remove_section(section).is_ok()
    }
}
