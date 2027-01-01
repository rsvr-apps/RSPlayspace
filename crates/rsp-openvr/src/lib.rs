//! RSPlayspace's OpenVR layer, on top of the shared
//! [`rsvr_openvr`](https://github.com/rsvr-apps/rsvr-openvr) crate.
//!
//! rsvr-openvr loads `openvr_api` at runtime (next to the exe, the library
//! path, then SteamVR's own install), so the repo builds without the
//! OpenVR SDK and desktop preview mode doesn't need the library. This
//! crate keeps the app-shaped API (mouse events, controllers, batteries,
//! …) and the exact interface versions the app was verified with:
//! IVROverlay_024, IVRSystem_022, IVRApplications_007 and IVRInput_010
//! from SDK 1.14.15; IVRCompositor_029, IVRChaperone_004,
//! IVRChaperoneSetup_006 and IVRSettings_003 from the current SDK.

pub mod chaperone;
pub mod settings;

use rsvr_openvr::legacy::v1_14_15 as v1;
use rsvr_openvr::sys::legacy::v1_14_15 as osys;
use rsvr_openvr::{AppType, Context};
use thiserror::Error;

pub use chaperone::{Chaperone, ChaperoneSetup, ConfigFile, Universe};
pub use osys::Texture_t;
pub use rsvr_openvr::sys;
pub use rsvr_openvr::sys::{HmdMatrix34_t, VROverlayHandle_t};
pub use settings::VrSettings;

#[derive(Debug, Error)]
pub enum OpenVrError {
    #[error("could not load openvr_api dynamic library: {0}")]
    LoadLib(String),
    #[error("OpenVR runtime not installed")]
    RuntimeMissing,
    #[error("No HMD present")]
    NoHmd,
    #[error("VR_InitInternal failed with code {0}: {}", init_error_hint(*.0))]
    InitFailed(i32),
    #[error("OpenVR interface not available (code {0})")]
    InterfaceMissing(i32),
    #[error("OpenVR {op} failed: {source}")]
    Call {
        op: &'static str,
        source: rsvr_openvr::Error,
    },
    #[error("Invalid overlay key: contains nul byte")]
    InvalidKey,
}

impl OpenVrError {
    /// Map an rsvr-openvr error from the call `op`.
    fn from_vr(op: &'static str) -> impl FnOnce(rsvr_openvr::Error) -> Self {
        move |e| match e {
            rsvr_openvr::Error::Nul(_) => Self::InvalidKey,
            rsvr_openvr::Error::InterfaceUnavailable { error, .. } => {
                Self::InterfaceMissing(error.0)
            }
            rsvr_openvr::Error::Init(e) => Self::InitFailed(e.0),
            source => Self::Call { op, source },
        }
    }
}

/// Plain-language reasons for the EVRInitError codes users actually hit.
pub fn init_error_hint(code: i32) -> &'static str {
    match code {
        108 => "no headset found — is it plugged in and powered on?",
        110 => "SteamVR isn't running — start SteamVR first",
        126 => "headset not detected by SteamVR",
        200 => "headset driver failed to load",
        205 => "headset is in use by another runtime",
        206 => "headset needs room setup — run SteamVR room setup",
        208 | 213 => "headset display not found — check the cable / display port",
        215 => "wireless headset not connected — wake it / reconnect it, then retry",
        301 => "SteamVR is still starting up — retry in a moment",
        _ => "see SteamVR's status window for details",
    }
}

/// Where OpenVR keeps `openvrpaths.vrpath`: `%LOCALAPPDATA%\openvr`
/// (Windows), `$XDG_CONFIG_HOME/openvr` or `~/.config/openvr` (Linux),
/// then the older `~/.openvr`.
fn vrpath_files() -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    #[cfg(windows)]
    let dirs = vec![env("LOCALAPPDATA").map(|b| b.join("openvr"))];
    #[cfg(not(windows))]
    let dirs = vec![
        env("XDG_CONFIG_HOME").map(|b| b.join("openvr")),
        env("HOME").map(|h| h.join(".config").join("openvr")),
        env("HOME").map(|h| h.join(".openvr")),
    ];
    dirs.into_iter()
        .flatten()
        .map(|d| d.join("openvrpaths.vrpath"))
        .collect()
}

/// SteamVR's extension answer: names separated by spaces, nul-terminated.
pub fn parse_extension_list(buf: &[u8]) -> Vec<String> {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end])
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Pull the `"runtime": [ ... ]` string array out of the vrpath JSON.
fn parse_runtime_paths(json: &str) -> Vec<std::path::PathBuf> {
    parse_path_array(json, "runtime")
}

/// Pull one `"key": [ ... ]` string array out of the vrpath JSON.
/// Hand-rolled to avoid a serde_json dependency for one array; handles
/// the `\` escaping Windows paths carry.
fn parse_path_array(json: &str, key: &str) -> Vec<std::path::PathBuf> {
    let Some(k) = json.find(&format!("\"{key}\"")) else {
        return Vec::new();
    };
    let rest = &json[k..];
    let (Some(open), Some(close)) = (rest.find('['), rest.find(']')) else {
        return Vec::new();
    };
    if close < open {
        return Vec::new();
    }
    rest[open + 1..close]
        .split('"')
        .skip(1)
        .step_by(2)
        .map(|s| std::path::PathBuf::from(s.replace("\\\\", "\\").replace(r"\/", "/")))
        .collect()
}

/// SteamVR's install folders from its own path registry: the runtime
/// roots (they hold `drivers/`) and the external driver folders other
/// vendors registered. Both empty when SteamVR was never installed.
pub fn steamvr_dirs() -> (Vec<std::path::PathBuf>, Vec<std::path::PathBuf>) {
    let mut runtime = Vec::new();
    let mut external = Vec::new();
    for t in vrpath_files()
        .into_iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
    {
        runtime.extend(parse_runtime_paths(&t));
        external.extend(parse_path_array(&t, "external_drivers"));
    }
    (runtime, external)
}

/// Current-SDK matrix → the 1.14.15 tables' own (identical) type.
fn old(m: &HmdMatrix34_t) -> osys::HmdMatrix34_t {
    osys::HmdMatrix34_t { m: m.m }
}

/// 1.14.15 matrix → the public current-SDK type.
fn new(m: osys::HmdMatrix34_t) -> HmdMatrix34_t {
    HmdMatrix34_t { m: m.m }
}

/// Safe RAII handle to the OpenVR runtime. Shuts down on drop.
pub struct OpenVr {
    ctx: Context,
}

impl OpenVr {
    /// Load `openvr_api` and initialize the runtime as an Overlay application.
    pub fn init() -> Result<Self, OpenVrError> {
        let rt = sys::Runtime::load().map_err(|e| OpenVrError::LoadLib(e.to_string()))?;
        if let Some(p) = rt.library_path() {
            tracing::info!("loaded {}", p.display());
        }
        if !rt.is_runtime_installed() {
            return Err(OpenVrError::RuntimeMissing);
        }
        if !rt.is_hmd_present() {
            return Err(OpenVrError::NoHmd);
        }
        let ctx =
            Context::init_with(rt, AppType::Overlay).map_err(OpenVrError::from_vr("VR_Init"))?;
        Ok(Self { ctx })
    }

    /// The rsvr-openvr connection, for anything this layer doesn't wrap.
    pub fn context(&self) -> &Context {
        &self.ctx
    }

    fn get<'c, W: rsvr_openvr::Wrapper<'c>>(&'c self, op: &'static str) -> Result<W, OpenVrError> {
        self.ctx.get::<W>().map_err(OpenVrError::from_vr(op))
    }

    /// Acquire IVROverlay_024.
    pub fn overlay(&self) -> Result<Overlay<'_>, OpenVrError> {
        Ok(Overlay {
            ov: self.get("IVROverlay_024")?,
        })
    }

    /// Acquire IVRSystem_022 (tracked devices + properties).
    pub fn system(&self) -> Result<System<'_>, OpenVrError> {
        Ok(System {
            sys: self.get("IVRSystem_022")?,
        })
    }

    /// Acquire IVRCompositor_029 (frame timing). `Err` = no frame stats
    /// on this runtime.
    pub fn compositor(&self) -> Result<Compositor<'_>, OpenVrError> {
        Ok(Compositor {
            c: self.get("IVRCompositor_029")?,
        })
    }
}

/// SteamVR laser-mouse event on one of our overlays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseEvent {
    pub kind: MouseKind,
    /// Mouse-scale units, y down from the top.
    pub x: f32,
    pub y: f32,
    /// 1 left, 2 right, 4 middle.
    pub button: u32,
    /// The controller doing it.
    pub device: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MouseKind {
    Move,
    Down,
    Up,
    /// SteamVR's laser entered / left this overlay.
    Enter,
    Leave,
    /// Smooth scroll (x, y delta) from the stick / touchpad.
    Scroll(f32, f32),
}

/// One compositor frame, as far as performance stats need it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameSample {
    /// Time between the game's frames, ms.
    pub interval_ms: f32,
    /// GPU time for the frame (game + compositor), ms.
    pub gpu_ms: f32,
    /// CPU time for the frame: the game's from new poses to submit, plus
    /// the compositor's (what SteamVR's own timing graph shows), ms.
    pub cpu_ms: f32,
    /// Times the compositor showed this frame (> 1 = reprojected).
    pub presents: u32,
    pub dropped: u32,
}

pub struct Compositor<'a> {
    c: rsvr_openvr::Compositor<'a>,
}

impl Compositor<'_> {
    /// The tracking space the game set (its last poses are in it):
    /// 0 seated, 1 standing, 2 raw.
    pub fn tracking_space(&self) -> i32 {
        self.c.get_tracking_space().map_or(1, |o| o.0)
    }

    /// The pose SteamVR last rendered device `index` with: where its
    /// controller-attached overlays (our beam) were actually drawn. In
    /// the game's tracking space ([`Self::tracking_space`]).
    pub fn last_render_pose(&self, index: u32) -> Option<HmdMatrix34_t> {
        let (render, _game) = self.c.get_last_pose_for_tracked_device_index(index).ok()?;
        render
            .bPoseIsValid
            .then_some(render.mDeviceToAbsoluteTracking)
    }

    /// Instance extensions SteamVR needs on the app's `VkInstance`.
    pub fn vulkan_instance_extensions(&self) -> Vec<String> {
        self.c
            .get_vulkan_instance_extensions_required()
            .map(|s| parse_extension_list(s.as_bytes()))
            .unwrap_or_default()
    }

    /// Device extensions SteamVR needs on a `VkDevice` made from
    /// `physical_device`.
    ///
    /// # Safety
    /// `physical_device` must be a live `VkPhysicalDevice` handle.
    pub unsafe fn vulkan_device_extensions(
        &self,
        physical_device: *mut std::os::raw::c_void,
    ) -> Vec<String> {
        // SAFETY: the caller's contract.
        unsafe {
            self.c
                .get_vulkan_device_extensions_required(physical_device.cast())
        }
        .map(|s| parse_extension_list(s.as_bytes()))
        .unwrap_or_default()
    }

    /// The last `n` frames (newest first), at most 128.
    pub fn frame_samples(&self, n: u32) -> Vec<FrameSample> {
        let n = n.clamp(1, 128);
        let size = std::mem::size_of::<sys::Compositor_FrameTiming>() as u32;
        let mut buf = vec![
            sys::Compositor_FrameTiming {
                m_nSize: size,
                ..Default::default()
            };
            n as usize
        ];
        let got = self.c.get_frame_timings(&mut buf).unwrap_or(0).min(n) as usize;
        buf[..got]
            .iter()
            .map(|t| FrameSample {
                interval_ms: t.m_flClientFrameIntervalMs,
                gpu_ms: t.m_flTotalRenderGpuMs,
                cpu_ms: (t.m_flNewFrameReadyMs - t.m_flNewPosesReadyMs).max(0.0)
                    + t.m_flCompositorRenderCpuMs.max(0.0),
                presents: t.m_nNumFramePresents,
                dropped: t.m_nNumDroppedFrames,
            })
            .collect()
    }
}

pub struct Overlay<'a> {
    ov: v1::Overlay<'a>,
}

impl Overlay<'_> {
    pub fn create(&self, key: &str, name: &str) -> Result<VROverlayHandle_t, OpenVrError> {
        self.ov
            .create_overlay(key, name)
            .map_err(OpenVrError::from_vr("CreateOverlay"))
    }

    pub fn destroy(&self, handle: VROverlayHandle_t) -> Result<(), OpenVrError> {
        self.ov
            .destroy_overlay(handle)
            .map_err(OpenVrError::from_vr("DestroyOverlay"))
    }

    pub fn show(&self, handle: VROverlayHandle_t) -> Result<(), OpenVrError> {
        self.ov
            .show_overlay(handle)
            .map_err(OpenVrError::from_vr("ShowOverlay"))
    }

    pub fn hide(&self, handle: VROverlayHandle_t) -> Result<(), OpenVrError> {
        self.ov
            .hide_overlay(handle)
            .map_err(OpenVrError::from_vr("HideOverlay"))
    }

    /// Block / unblock the game's controller input while this overlay is
    /// visible (`MakeOverlaysInteractiveIfVisible`).
    pub fn set_input_capture(
        &self,
        handle: VROverlayHandle_t,
        on: bool,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_flag(
                handle,
                osys::VROverlayFlags::VROverlayFlags_MakeOverlaysInteractiveIfVisible,
                on,
            )
            .map_err(OpenVrError::from_vr("SetOverlayFlag"))
    }

    /// Let SteamVR's own laser pointer drive this overlay: SteamVR draws
    /// the beam and cursor in the compositor and sends mouse events in
    /// `w` x `h` units (see [`Overlay::mouse_events`]). Active outside
    /// the SteamVR menu only while [`Overlay::set_input_capture`] is on.
    pub fn set_mouse_input(
        &self,
        handle: VROverlayHandle_t,
        w: f32,
        h: f32,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_input_method(
                handle,
                osys::VROverlayInputMethod::VROverlayInputMethod_Mouse,
            )
            .map_err(OpenVrError::from_vr("SetOverlayInputMethod"))?;
        self.ov
            .set_overlay_mouse_scale(handle, &osys::HmdVector2_t { v: [w, h] })
            .map_err(OpenVrError::from_vr("SetOverlayMouseScale"))?;
        self.ov
            .set_overlay_flag(
                handle,
                osys::VROverlayFlags::VROverlayFlags_SendVRSmoothScrollEvents,
                true,
            )
            .map_err(OpenVrError::from_vr("SetOverlayFlag"))
    }

    /// Stop SteamVR's laser from hitting this overlay (faded / hidden
    /// panels must not be an invisible wall in front of others).
    pub fn set_mouse_off(&self, handle: VROverlayHandle_t) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_input_method(
                handle,
                osys::VROverlayInputMethod::VROverlayInputMethod_None,
            )
            .map_err(OpenVrError::from_vr("SetOverlayInputMethod"))
    }

    /// Drain SteamVR's laser-mouse events for this overlay. Positions are
    /// in the mouse-scale units, y down from the top (SteamVR sends y up
    /// from the bottom; flipped here with `h`).
    pub fn mouse_events(&self, handle: VROverlayHandle_t, h: f32) -> Vec<MouseEvent> {
        use osys::EVREventType as E;
        let mut out = Vec::new();
        while let Ok(Some(ev)) = self.ov.poll_next_overlay_event(handle) {
            // Copy out first: VREvent_t is packed on Linux.
            let (ty, device, data) = (ev.eventType, ev.trackedDeviceIndex, ev.data);
            // SAFETY: plain-data union; VREvent_Mouse_t { x, y, button }
            // and VREvent_Scroll_t { xdelta, ydelta, .. } share the start,
            // and any bit pattern is a valid f32 / u32.
            let (m, s) = unsafe { (data.mouse, data.scroll) };
            let kind = match E(ty as i32) {
                E::VREvent_MouseMove => MouseKind::Move,
                E::VREvent_MouseButtonDown => MouseKind::Down,
                E::VREvent_MouseButtonUp => MouseKind::Up,
                E::VREvent_FocusEnter => MouseKind::Enter,
                E::VREvent_FocusLeave => MouseKind::Leave,
                E::VREvent_ScrollSmooth => MouseKind::Scroll(s.xdelta, s.ydelta),
                _ => continue,
            };
            out.push(MouseEvent {
                kind,
                x: m.x,
                y: h - m.y,
                button: m.button,
                device,
            });
        }
        out
    }

    /// Where the laser can hit this overlay: rectangles in mouse-scale
    /// units (x, y, w, h). `y_from_top`: SteamVR's header doesn't say
    /// which way y runs for masks, so the caller passes the convention
    /// it verified (see `vr_logic::MaskCalibration`); y is converted
    /// here. Empty = no mask (the whole overlay). At most 32.
    pub fn set_hit_mask(
        &self,
        handle: VROverlayHandle_t,
        rects: &[[f32; 4]],
        h: f32,
        y_from_top: bool,
    ) -> Result<(), OpenVrError> {
        let prims: Vec<osys::VROverlayIntersectionMaskPrimitive_t> = rects
            .iter()
            .take(32)
            .map(|&[x, y, w, rh]| osys::VROverlayIntersectionMaskPrimitive_t {
                m_nPrimitiveType:
                    osys::EVROverlayIntersectionMaskPrimitiveType::OverlayIntersectionPrimitiveType_Rectangle,
                m_Primitive: osys::VROverlayIntersectionMaskPrimitive_Data_t {
                    m_Rectangle: osys::IntersectionMaskRectangle_t {
                        m_flTopLeftX: x,
                        m_flTopLeftY: if y_from_top { y } else { h - y - rh },
                        m_flWidth: w,
                        m_flHeight: rh,
                    },
                },
            })
            .collect();
        // An empty slice goes over as (null, 0): clears the mask.
        self.ov
            .set_overlay_intersection_mask(handle, &prims)
            .map_err(OpenVrError::from_vr("SetOverlayIntersectionMask"))
    }

    /// World pose of a point on the overlay, in mouse-scale units with
    /// y from the top (converted to SteamVR's lower-left origin here).
    pub fn point_pose(
        &self,
        handle: VROverlayHandle_t,
        x: f32,
        y: f32,
        h: f32,
    ) -> Option<HmdMatrix34_t> {
        self.ov
            .get_transform_for_overlay_coordinates(
                handle,
                osys::ETrackingUniverseOrigin::TrackingUniverseStanding,
                osys::HmdVector2_t { v: [x, h - y] },
            )
            .ok()
            .map(new)
    }

    /// Click tick on whichever controller SteamVR's laser is on.
    pub fn laser_haptic(&self, handle: VROverlayHandle_t, seconds: f32, amplitude: f32) {
        let _ = self.ov.trigger_laser_mouse_haptic_vibration(
            handle,
            seconds,
            160.0,
            amplitude.clamp(0.0, 1.0),
        );
    }

    /// Place an overlay relative to another overlay (its centre, +Z its
    /// face); moves with it, wherever that one is attached.
    pub fn set_transform_overlay_relative(
        &self,
        handle: VROverlayHandle_t,
        parent: VROverlayHandle_t,
        m: &HmdMatrix34_t,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_transform_overlay_relative(handle, parent, &old(m))
            .map_err(OpenVrError::from_vr("SetOverlayTransformOverlayRelative"))
    }

    /// Create our tab in the SteamVR dashboard: (main, thumbnail).
    pub fn create_dashboard(
        &self,
        key: &str,
        name: &str,
    ) -> Result<(VROverlayHandle_t, VROverlayHandle_t), OpenVrError> {
        self.ov
            .create_dashboard_overlay(key, name)
            .map_err(OpenVrError::from_vr("CreateDashboardOverlay"))
    }

    /// Set an overlay's image from a PNG on disk (the dashboard icon).
    pub fn set_from_file(
        &self,
        handle: VROverlayHandle_t,
        path: &std::path::Path,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_from_file(handle, &path.to_string_lossy())
            .map_err(OpenVrError::from_vr("SetOverlayFromFile"))
    }

    /// Our dashboard tab is the one being shown.
    pub fn is_active_dashboard(&self, handle: VROverlayHandle_t) -> bool {
        self.ov.is_active_dashboard_overlay(handle).unwrap_or(false)
    }

    /// Open the SteamVR dashboard on the overlay with this key.
    pub fn show_dashboard(&self, key: &str) {
        let _ = self.ov.show_dashboard(Some(key));
    }

    /// SteamVR's own dashboard (system menu) is open.
    pub fn is_dashboard_visible(&self) -> bool {
        self.ov.is_dashboard_visible().unwrap_or(false)
    }

    /// Multiply the overlay's colour in the compositor (0..=1 per
    /// channel). Used for night light — zero render cost on our side.
    pub fn set_color(&self, handle: VROverlayHandle_t, rgb: [f32; 3]) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_color(handle, rgb[0], rgb[1], rgb[2])
            .map_err(OpenVrError::from_vr("SetOverlayColor"))
    }

    pub fn set_alpha(&self, handle: VROverlayHandle_t, alpha: f32) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_alpha(handle, alpha)
            .map_err(OpenVrError::from_vr("SetOverlayAlpha"))
    }

    /// Parent the overlay to a tracked device (controller / HMD); `m`
    /// is the device-local transform. The compositor follows the device
    /// every frame — no per-frame updates needed from us.
    pub fn set_transform_device_relative(
        &self,
        handle: VROverlayHandle_t,
        device: u32,
        m: &HmdMatrix34_t,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_transform_tracked_device_relative(handle, device, &old(m))
            .map_err(OpenVrError::from_vr(
                "SetOverlayTransformTrackedDeviceRelative",
            ))
    }

    /// Texel width:height. Lets a strip overlay keep a constant
    /// thickness while its width (length) changes every frame.
    pub fn set_texel_aspect(
        &self,
        handle: VROverlayHandle_t,
        aspect: f32,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_texel_aspect(handle, aspect)
            .map_err(OpenVrError::from_vr("SetOverlayTexelAspect"))
    }

    /// Higher draws on top among overlapping overlays.
    pub fn set_sort_order(&self, handle: VROverlayHandle_t, order: u32) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_sort_order(handle, order)
            .map_err(OpenVrError::from_vr("SetOverlaySortOrder"))
    }

    pub fn set_curvature(
        &self,
        handle: VROverlayHandle_t,
        curvature: f32,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_curvature(handle, curvature.clamp(0.0, 1.0))
            .map_err(OpenVrError::from_vr("SetOverlayCurvature"))
    }

    /// Cast a ray (standing-space origin + direction) at the overlay.
    /// Returns the hit UV (as OpenVR reports it) and distance in metres.
    /// The compositor accounts for curvature and texture bounds.
    pub fn intersect(
        &self,
        handle: VROverlayHandle_t,
        origin: [f32; 3],
        dir: [f32; 3],
    ) -> Option<([f32; 2], f32)> {
        let params = osys::VROverlayIntersectionParams_t {
            vSource: osys::HmdVector3_t { v: origin },
            vDirection: osys::HmdVector3_t { v: dir },
            eOrigin: osys::ETrackingUniverseOrigin::TrackingUniverseStanding,
        };
        let out = self
            .ov
            .compute_overlay_intersection(handle, &params)
            .ok()??;
        Some((out.vUVs.v, out.fDistance))
    }

    pub fn set_width(&self, handle: VROverlayHandle_t, meters: f32) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_width_in_meters(handle, meters)
            .map_err(OpenVrError::from_vr("SetOverlayWidthInMeters"))
    }

    pub fn set_transform_absolute(
        &self,
        handle: VROverlayHandle_t,
        m: &HmdMatrix34_t,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_transform_absolute(
                handle,
                osys::ETrackingUniverseOrigin::TrackingUniverseStanding,
                &old(m),
            )
            .map_err(OpenVrError::from_vr("SetOverlayTransformAbsolute"))
    }

    fn set_texture(
        &self,
        handle: VROverlayHandle_t,
        tex: &Texture_t,
        op: &'static str,
    ) -> Result<(), OpenVrError> {
        self.ov
            .set_overlay_texture(handle, tex)
            .map_err(OpenVrError::from_vr(op))
    }

    /// Submit a DirectX 11 shared texture to the overlay.
    ///
    /// # Safety
    /// `d3d11_texture_ptr` must be a valid `ID3D11Texture2D*` whose lifetime
    /// extends past this call. OpenVR will take an internal reference.
    pub unsafe fn set_texture_d3d11(
        &self,
        handle: VROverlayHandle_t,
        d3d11_texture_ptr: *mut std::os::raw::c_void,
    ) -> Result<(), OpenVrError> {
        let tex = Texture_t {
            handle: d3d11_texture_ptr,
            eType: osys::ETextureType::TextureType_DirectX,
            eColorSpace: osys::EColorSpace::ColorSpace_Auto,
        };
        self.set_texture(handle, &tex, "SetOverlayTexture")
    }

    /// Submit a Direct3D 12 texture to the overlay.
    ///
    /// # Safety
    /// `resource_ptr` must be a valid `ID3D12Resource*` whose lifetime
    /// extends past this call. `command_queue_ptr` must be the
    /// `ID3D12CommandQueue*` the resource was most recently rendered on
    /// — OpenVR synchronizes with that queue before sampling.
    pub unsafe fn set_texture_d3d12(
        &self,
        handle: VROverlayHandle_t,
        resource_ptr: *mut std::os::raw::c_void,
        command_queue_ptr: *mut std::os::raw::c_void,
    ) -> Result<(), OpenVrError> {
        // D3D12TextureData_t is what OpenVR actually reads from
        // `Texture_t.handle` when eType == DirectX12.
        let data = osys::D3D12TextureData_t {
            m_pResource: resource_ptr.cast(),
            m_pCommandQueue: command_queue_ptr.cast(),
            m_nNodeMask: 0,
        };
        let tex = Texture_t {
            handle: &data as *const _ as *mut std::os::raw::c_void,
            eType: osys::ETextureType::TextureType_DirectX12,
            eColorSpace: osys::EColorSpace::ColorSpace_Auto,
        };
        self.set_texture(handle, &tex, "SetOverlayTexture (D3D12)")
    }

    /// Submit a Vulkan image to the overlay (Linux).
    ///
    /// # Safety
    /// Every handle in `img` must be live and belong together (image made
    /// on `device`, `queue` from `device`, `instance` the device's
    /// instance); the image must be in `TRANSFER_SRC_OPTIMAL`, created
    /// with `TRANSFER_SRC | SAMPLED` usage, and all rendering to it
    /// already submitted to `queue`. The runtime may use `queue` and read
    /// the image during this call.
    pub unsafe fn set_texture_vulkan(
        &self,
        handle: VROverlayHandle_t,
        img: &VulkanImage,
    ) -> Result<(), OpenVrError> {
        let data = osys::VRVulkanTextureData_t {
            m_nImage: img.image,
            m_pDevice: img.device.cast(),
            m_pPhysicalDevice: img.physical_device.cast(),
            m_pInstance: img.instance.cast(),
            m_pQueue: img.queue.cast(),
            m_nQueueFamilyIndex: img.queue_family_index,
            m_nWidth: img.width,
            m_nHeight: img.height,
            m_nFormat: img.format,
            m_nSampleCount: 1,
        };
        let tex = Texture_t {
            handle: &data as *const _ as *mut std::os::raw::c_void,
            eType: osys::ETextureType::TextureType_Vulkan,
            eColorSpace: osys::EColorSpace::ColorSpace_Auto,
        };
        self.set_texture(handle, &tex, "SetOverlayTexture (Vulkan)")
    }

    pub fn clear_texture(&self, handle: VROverlayHandle_t) -> Result<(), OpenVrError> {
        self.ov
            .clear_overlay_texture(handle)
            .map_err(OpenVrError::from_vr("ClearOverlayTexture"))
    }
}

/// A Vulkan image for [`Overlay::set_texture_vulkan`]: raw handles
/// (`VkImage` as u64, dispatchable handles as pointers), size and
/// `VkFormat` as its number.
#[derive(Copy, Clone, Debug)]
pub struct VulkanImage {
    pub image: u64,
    pub device: *mut std::os::raw::c_void,
    pub physical_device: *mut std::os::raw::c_void,
    pub instance: *mut std::os::raw::c_void,
    pub queue: *mut std::os::raw::c_void,
    pub queue_family_index: u32,
    pub width: u32,
    pub height: u32,
    pub format: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Hand {
    Left,
    Right,
}

/// One hand controller's pointing ray + inputs for this frame.
#[derive(Copy, Clone, Debug)]
pub struct Controller {
    pub index: u32,
    pub hand: Hand,
    /// Standing-space ray origin (metres) and unit direction.
    pub origin: [f32; 3],
    pub dir: [f32; 3],
    /// Trigger pull 0..=1.
    pub trigger: f32,
    /// Thumbstick / trackpad (x, y), each -1..=1.
    pub stick: [f32; 2],
    /// Full device-to-standing pose (for grabbing panels).
    pub pose: HmdMatrix34_t,
    /// Application-menu button (B on Index, menu on wands).
    pub menu: bool,
    pub grip: bool,
}

/// Pointing ray of a tracked pose: origin = translation column,
/// direction = the device's −Z axis (OpenVR's "forward").
pub fn ray_from_pose(m: &HmdMatrix34_t) -> ([f32; 3], [f32; 3]) {
    let m = &m.m;
    let origin = [m[0][3], m[1][3], m[2][3]];
    let d = [-m[0][2], -m[1][2], -m[2][2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
        .sqrt()
        .max(f32::EPSILON);
    (origin, [d[0] / len, d[1] / len, d[2] / len])
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Hmd,
    LeftHand,
    RightHand,
    /// Controller with no hand role assigned (e.g. a gamepad).
    Controller,
    Tracker,
}

/// One battery-reporting tracked device.
#[derive(Clone, Debug)]
pub struct DeviceBattery {
    pub index: u32,
    pub kind: DeviceKind,
    pub model: String,
    /// 0.0..=1.0, as OpenVR reports it.
    pub fraction: f32,
    pub charging: bool,
    /// The driver's own icon for this device ("{driver}/icons/….png").
    pub icon: Option<String>,
    /// The device's driver resource root ("indexcontroller", …).
    pub resource_root: Option<String>,
}

pub struct System<'a> {
    sys: v1::System<'a>,
}

impl System<'_> {
    /// Drain the system event queue. A quit (SteamVR shutting down) is
    /// acknowledged here, so the caller just has to exit promptly.
    pub fn poll_events(&self) -> Events {
        // Event ids are global: the current SDK's list (it has the
        // room-setup events 1.14.15 lacks) reads the old table's events.
        use sys::EVREventType as E;
        let mut out = Events::default();
        while let Ok(Some(ev)) = self.sys.poll_next_event() {
            let ty = ev.eventType;
            match E(ty as i32) {
                E::VREvent_Quit => out.quit = true,
                E::VREvent_StandingZeroPoseReset | E::VREvent_SeatedZeroPoseReset => {
                    out.zero_pose_reset = true
                }
                E::VREvent_ChaperoneUniverseHasChanged | E::VREvent_ChaperoneDataHasChanged => {
                    out.chaperone_changed = true
                }
                E::VREvent_ChaperoneRoomSetupStarting => out.room_setup_started = true,
                E::VREvent_ChaperoneRoomSetupCommitted => out.room_setup_committed = true,
                E::VREvent_DashboardActivated => out.dashboard = Some(true),
                E::VREvent_DashboardDeactivated => out.dashboard = Some(false),
                _ => {}
            }
        }
        if out.quit {
            let _ = self.sys.acknowledge_quit_exiting();
        }
        out
    }

    /// How many rendered pixels one radian covers at the centre of the
    /// left eye's view: SteamVR's render width (with its resolution
    /// setting applied) over the eye's tangent-space width. Panels sized
    /// in texels to match look as sharp as the headset can show.
    pub fn pixels_per_radian(&self) -> Option<f32> {
        let (w, _h) = self.sys.get_recommended_render_target_size().ok()?;
        let (l, r, _top, _bottom) = self.sys.get_projection_raw(osys::EVREye::Eye_Left).ok()?;
        let span = r - l;
        (w > 0 && span.is_finite() && span > 0.1).then_some(w as f32 / span)
    }

    /// The `VkPhysicalDevice` handle the headset is attached to (so a
    /// Vulkan app on a multi-GPU machine renders on the right GPU), if
    /// SteamVR says.
    ///
    /// # Safety
    /// `instance` must be a live `VkInstance` handle.
    pub unsafe fn vulkan_output_device(&self, instance: *mut std::os::raw::c_void) -> Option<u64> {
        // SAFETY: the caller's contract.
        let dev = unsafe {
            self.sys
                .get_output_device(osys::ETextureType::TextureType_Vulkan, instance.cast())
        }
        .ok()?;
        (dev != 0).then_some(dev)
    }

    /// Headset refresh rate (Hz), if the HMD reports it.
    pub fn display_hz(&self) -> Option<f32> {
        self.float_prop(0, P::Prop_DisplayFrequency_Float)
            .filter(|hz| *hz > 1.0)
    }

    /// Every connected device that reports battery status, in OpenVR
    /// index order (HMD is always index 0 when present). Lighthouse base
    /// stations are skipped — they're mains-powered.
    pub fn batteries(&self) -> Vec<DeviceBattery> {
        use osys::ETrackedControllerRole as R;
        use osys::ETrackedDeviceClass as C;
        let mut out = Vec::new();
        for i in 0..osys::k_unMaxTrackedDeviceCount {
            if !matches!(self.sys.is_tracked_device_connected(i), Ok(true)) {
                continue;
            }
            let kind = match self.sys.get_tracked_device_class(i) {
                Ok(C::TrackedDeviceClass_HMD) => DeviceKind::Hmd,
                Ok(C::TrackedDeviceClass_Controller) => {
                    match self.sys.get_controller_role_for_tracked_device_index(i) {
                        Ok(R::TrackedControllerRole_LeftHand) => DeviceKind::LeftHand,
                        Ok(R::TrackedControllerRole_RightHand) => DeviceKind::RightHand,
                        _ => DeviceKind::Controller,
                    }
                }
                Ok(C::TrackedDeviceClass_GenericTracker) => DeviceKind::Tracker,
                _ => continue,
            };
            if self.bool_prop(i, P::Prop_DeviceProvidesBatteryStatus_Bool) != Some(true) {
                continue;
            }
            let Some(fraction) = self.float_prop(i, P::Prop_DeviceBatteryPercentage_Float) else {
                continue;
            };
            out.push(DeviceBattery {
                index: i,
                kind,
                model: self
                    .string_prop(i, P::Prop_ModelNumber_String)
                    .unwrap_or_default(),
                fraction: fraction.clamp(0.0, 1.0),
                charging: self
                    .bool_prop(i, P::Prop_DeviceIsCharging_Bool)
                    .unwrap_or(false),
                icon: self
                    .string_prop(i, P::Prop_NamedIconPathDeviceReady_String)
                    .filter(|s| !s.is_empty()),
                resource_root: self
                    .string_prop(i, P::Prop_ResourceRoot_String)
                    .filter(|s| !s.is_empty()),
            });
        }
        out
    }

    /// Left + right hand controllers with a valid pose this frame.
    pub fn controllers(&self) -> Vec<Controller> {
        self.tracking(0.0).1
    }

    /// The headset's EDeviceActivityLevel: 0 idle, 1 in use, 2 in use
    /// (timing out), 3 standby, 4 idle (timed out); -1 unknown.
    pub fn hmd_activity(&self) -> i32 {
        // Device 0 is the headset.
        self.sys
            .get_tracked_device_activity_level(0)
            .map_or(-1, |l| l.0)
    }

    /// Matrix from a tracking space (0 seated, 1 standing, 2 raw) to
    /// standing; identity for standing.
    pub fn space_to_standing(&self, space: i32) -> HmdMatrix34_t {
        let m = match space {
            0 => self
                .sys
                .get_seated_zero_pose_to_standing_absolute_tracking_pose()
                .ok(),
            2 => self
                .sys
                .get_raw_zero_pose_to_standing_absolute_tracking_pose()
                .ok(),
            _ => None,
        };
        m.map(new).unwrap_or(HmdMatrix34_t {
            m: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ],
        })
    }

    /// (seconds since the last vsync, compositor frame counter).
    pub fn vsync(&self) -> Option<(f32, u64)> {
        self.sys.get_time_since_last_vsync().ok().flatten()
    }

    /// Seconds since SteamVR's last vsync (frame pacing).
    pub fn since_vsync(&self) -> Option<f32> {
        self.vsync().map(|(since, _)| since)
    }

    /// Seconds from now until this frame's photons reach the eyes (what
    /// the compositor predicts device-relative overlays to). Hit-testing
    /// with poses predicted this far means the laser clicks where its
    /// beam is drawn — on streamed headsets the gap is tens of ms.
    pub fn seconds_to_photons(&self) -> f32 {
        let hz = self.display_hz().unwrap_or(90.0);
        let to_photons = self
            .float_prop(0, P::Prop_SecondsFromVsyncToPhotons_Float)
            .unwrap_or(0.0);
        let since = self.since_vsync().unwrap_or(0.0);
        (1.0 / hz - since + to_photons).clamp(0.0, 0.1)
    }

    fn poses(
        &self,
        origin: osys::ETrackingUniverseOrigin,
        predict: f32,
    ) -> Vec<osys::TrackedDevicePose_t> {
        let mut poses =
            vec![osys::TrackedDevicePose_t::default(); osys::k_unMaxTrackedDeviceCount as usize];
        let _ = self
            .sys
            .get_device_to_absolute_tracking_pose(origin, predict, &mut poses);
        poses
    }

    /// HMD pose (device 0) + hand controllers, from one pose fetch.
    /// `predict`: seconds ahead (see [`System::seconds_to_photons`]).
    pub fn tracking(&self, predict: f32) -> (Option<HmdMatrix34_t>, Vec<Controller>) {
        use osys::EVRButtonId as B;
        let poses = self.poses(
            osys::ETrackingUniverseOrigin::TrackingUniverseStanding,
            predict,
        );
        let mut out = Vec::with_capacity(2);
        for (hand, role) in [
            (
                Hand::Left,
                osys::ETrackedControllerRole::TrackedControllerRole_LeftHand,
            ),
            (
                Hand::Right,
                osys::ETrackedControllerRole::TrackedControllerRole_RightHand,
            ),
        ] {
            let Ok(idx) = self.sys.get_tracked_device_index_for_controller_role(role) else {
                continue;
            };
            let Some(pose) = poses.get(idx as usize).filter(|p| p.bPoseIsValid) else {
                continue;
            };
            let Ok(Some(st)) = self.sys.get_controller_state(idx) else {
                continue;
            };
            // Copy out first: VRControllerState_t is packed on Linux.
            let (pressed, axes) = (st.ulButtonPressed, st.rAxis);
            let pose = new(pose.mDeviceToAbsoluteTracking);
            let (origin, dir) = ray_from_pose(&pose);
            let bit = |b: B| pressed & (1u64 << b.0) != 0;
            out.push(Controller {
                pose,
                menu: bit(B::k_EButton_ApplicationMenu),
                grip: bit(B::k_EButton_Grip),
                index: idx,
                hand,
                origin,
                dir,
                // Analog pull where reported; fall back to the digital bit
                // (some wands report 0.0 analog with the button down).
                trigger: axes[1].x.max(if bit(B::k_EButton_SteamVR_Trigger) {
                    1.0
                } else {
                    0.0
                }),
                stick: [axes[0].x, axes[0].y],
            });
        }
        let hmd = poses
            .first()
            .filter(|p| p.bPoseIsValid)
            .map(|p| new(p.mDeviceToAbsoluteTracking));
        (hmd, out)
    }

    /// Raw (uncalibrated) poses of the HMD and both hands, only where
    /// tracking is fully OK this frame. Raw space doesn't move with the
    /// playspace, so it's what playspace motion must be measured in.
    ///
    /// `predict`: seconds ahead, normally [`System::seconds_to_photons`],
    /// so the world follows the hand where the compositor draws it, not
    /// where it was (on camera-tracked headsets like the Steam Frame the
    /// gap is tens of ms: dragging up and down wobbled the world).
    pub fn raw_poses(&self, predict: f32) -> RawPoses {
        let poses = self.poses(
            osys::ETrackingUniverseOrigin::TrackingUniverseRawAndUncalibrated,
            predict,
        );
        let ok = |i: u32| {
            poses
                .get(i as usize)
                .filter(|p| {
                    p.bPoseIsValid
                        && p.bDeviceIsConnected
                        && p.eTrackingResult == osys::ETrackingResult::TrackingResult_Running_OK
                })
                .map(|p| new(p.mDeviceToAbsoluteTracking))
        };
        let hands = [Hand::Left, Hand::Right].map(|h| self.hand_index(h).and_then(ok));
        RawPoses { hmd: ok(0), hands }
    }

    /// `Prop_ControllerType_String` ("knuckles", "vive_controller", …).
    pub fn controller_type(&self, i: u32) -> Option<String> {
        self.string_prop(i, P::Prop_ControllerType_String)
    }

    /// The headset's model, manufacturer and type, lower-cased and
    /// joined (for spotting headsets by name).
    pub fn hmd_identity(&self) -> String {
        [
            P::Prop_ModelNumber_String,
            P::Prop_ManufacturerName_String,
            P::Prop_ControllerType_String,
        ]
        .iter()
        .filter_map(|&p| self.string_prop(0, p))
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
    }

    /// Device index for a hand, if that controller is connected.
    pub fn hand_index(&self, hand: Hand) -> Option<u32> {
        let role = match hand {
            Hand::Left => osys::ETrackedControllerRole::TrackedControllerRole_LeftHand,
            Hand::Right => osys::ETrackedControllerRole::TrackedControllerRole_RightHand,
        };
        let i = self
            .sys
            .get_tracked_device_index_for_controller_role(role)
            .ok()?;
        (i != osys::k_unTrackedDeviceIndexInvalid
            && matches!(self.sys.is_tracked_device_connected(i), Ok(true)))
        .then_some(i)
    }

    /// Short haptic tick. `micros` is capped at 3999 by OpenVR.
    pub fn haptic(&self, index: u32, micros: u16) {
        let _ = self.sys.trigger_haptic_pulse(index, 0, micros.min(3999));
    }

    /// A device's model name ("Knuckles Right", …), for logs.
    pub fn model_name(&self, i: u32) -> Option<String> {
        self.string_prop(i, P::Prop_ModelNumber_String)
    }

    fn bool_prop(&self, i: u32, prop: P) -> Option<bool> {
        self.sys.get_bool_tracked_device_property(i, prop).ok()
    }

    /// The headset's tracking universe (Prop_CurrentUniverseId_Uint64);
    /// `None` if SteamVR doesn't report it.
    pub fn hmd_universe(&self) -> Option<u64> {
        // Device 0 is the headset.
        self.sys
            .get_uint64_tracked_device_property(0, P::Prop_CurrentUniverseId_Uint64)
            .ok()
    }

    fn float_prop(&self, i: u32, prop: P) -> Option<f32> {
        self.sys.get_float_tracked_device_property(i, prop).ok()
    }

    fn string_prop(&self, i: u32, prop: P) -> Option<String> {
        self.sys.get_string_tracked_device_property(i, prop).ok()
    }
}

use osys::ETrackedDeviceProperty as P;

/// Raw-space poses (see [`System::raw_poses`]); `None` = not tracking.
#[derive(Clone, Copy, Debug, Default)]
pub struct RawPoses {
    pub hmd: Option<HmdMatrix34_t>,
    /// [left, right].
    pub hands: [Option<HmdMatrix34_t>; 2],
}

/// What happened since the last [`System::poll_events`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Events {
    /// SteamVR is shutting down.
    pub quit: bool,
    /// The user (or a headset's own recenter) reset the seated or
    /// standing zero pose.
    pub zero_pose_reset: bool,
    /// The chaperone config or universe changed (any app, room setup).
    pub chaperone_changed: bool,
    pub room_setup_started: bool,
    pub room_setup_committed: bool,
    /// The SteamVR dashboard opened (true) or closed (false).
    pub dashboard: Option<bool>,
}

/// SteamVR Input: an action manifest + per-controller default bindings,
/// rebindable by the user in SteamVR's controller-binding UI. Actions are
/// looked up by path; reads take a hand ([`Hand`]) or `None` (any device).
pub struct Input<'a> {
    input: v1::Input<'a>,
    set: osys::VRActionSetHandle_t,
    hands: [osys::VRInputValueHandle_t; 2],
}

/// A resolved action path ("/actions/main/in/Drag").
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Action(osys::VRActionHandle_t);

/// A digital action's state this frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Digital {
    /// Bound and its device is on.
    pub active: bool,
    pub down: bool,
    /// `down` changed since the last [`Input::update`].
    pub changed: bool,
}

impl Digital {
    pub fn pressed(&self) -> bool {
        self.active && self.down && self.changed
    }
    pub fn held(&self) -> bool {
        self.active && self.down
    }
}

/// What registering the app manifest did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppRegistration {
    /// First registration: auto-launch was switched on.
    pub newly_installed: bool,
    /// SteamVR will start the app with itself.
    pub auto_launch: bool,
}

impl OpenVr {
    fn applications(&self) -> Result<v1::Applications<'_>, OpenVrError> {
        self.get("IVRApplications_007")
    }

    /// Register `manifest` (absolute path to a .vrmanifest) with SteamVR
    /// permanently, so the app shows up under SteamVR's startup overlay
    /// apps. Auto-launch is switched on only the first time the app is
    /// installed; after that it's the user's choice in SteamVR
    /// (Settings → Startup / Shutdown), and we never flip it back.
    pub fn register_app(
        &self,
        manifest: &std::path::Path,
        app_key: &str,
    ) -> Result<AppRegistration, OpenVrError> {
        let apps = self.applications()?;
        if app_key.contains('\0') {
            return Err(OpenVrError::InvalidKey);
        }
        let was_installed = apps.is_application_installed(app_key).unwrap_or(false);
        // Re-added every start: picks up a moved exe / changed args.
        apps.add_application_manifest(&manifest.to_string_lossy(), false)
            .map_err(OpenVrError::from_vr("AddApplicationManifest"))?;
        // Started by hand before SteamVR knew the manifest, we'd stay
        // "system.generated.<exe>" (no icon in the dashboard): claim
        // our key. Harmless when SteamVR launched us.
        let _ = apps.identify_application(std::process::id(), app_key);
        if !was_installed {
            apps.set_application_auto_launch(app_key, true)
                .map_err(OpenVrError::from_vr("SetApplicationAutoLaunch"))?;
        }
        Ok(AppRegistration {
            newly_installed: !was_installed,
            auto_launch: apps.get_application_auto_launch(app_key).unwrap_or(false),
        })
    }

    /// Does SteamVR start the app `key` with itself? `None` = not installed.
    pub fn app_autolaunch(&self, key: &str) -> Option<bool> {
        let apps = self.applications().ok()?;
        apps.is_application_installed(key)
            .ok()?
            .then(|| apps.get_application_auto_launch(key).unwrap_or(false))
    }

    pub fn set_app_autolaunch(&self, key: &str, on: bool) -> Result<(), OpenVrError> {
        self.applications()?
            .set_application_auto_launch(key, on)
            .map_err(OpenVrError::from_vr("SetApplicationAutoLaunch"))
    }

    /// Register `manifest` (absolute path to actions.json) and resolve
    /// the action set `set` ("/actions/main").
    pub fn input(&self, manifest: &std::path::Path, set: &str) -> Result<Input<'_>, OpenVrError> {
        let input: v1::Input<'_> = self.get("IVRInput_010")?;
        input
            .set_action_manifest_path(&manifest.to_string_lossy())
            .map_err(OpenVrError::from_vr("SetActionManifestPath"))?;
        let set = input
            .get_action_set_handle(set)
            .map_err(OpenVrError::from_vr("GetActionSetHandle"))?;
        let hands = ["/user/hand/left", "/user/hand/right"]
            .map(|p| input.get_input_source_handle(p).unwrap_or(0));
        Ok(Input { input, set, hands })
    }
}

impl Input<'_> {
    fn device(&self, hand: Option<Hand>) -> u64 {
        match hand {
            Some(Hand::Left) => self.hands[0],
            Some(Hand::Right) => self.hands[1],
            None => 0,
        }
    }

    /// Resolve an action by its full path.
    pub fn action(&self, path: &str) -> Result<Action, OpenVrError> {
        self.input
            .get_action_handle(path)
            .map(Action)
            .map_err(OpenVrError::from_vr("GetActionHandle"))
    }

    /// Pump SteamVR Input; call once per frame before reading actions.
    /// SteamVR's error code if it refused (0 = fine).
    pub fn update(&self) -> i32 {
        let set = osys::VRActiveActionSet_t {
            ulActionSet: self.set,
            ..Default::default()
        };
        match self.input.update_action_state(&[set]) {
            Ok(()) => 0,
            Err(rsvr_openvr::Error::Input(e)) => e.0,
            Err(_) => -1,
        }
    }

    /// Open SteamVR's controller bindings screen for `app_key` (in the
    /// headset, or on the desktop with `on_desktop`).
    pub fn open_binding_ui(&self, app_key: &str, on_desktop: bool) -> bool {
        // 0 = no particular action set / device.
        self.input
            .open_binding_ui(Some(app_key), 0, 0, on_desktop)
            .is_ok()
    }

    pub fn digital(&self, a: Action, hand: Option<Hand>) -> Digital {
        match self.input.get_digital_action_data(a.0, self.device(hand)) {
            Ok(d) => Digital {
                active: d.bActive,
                down: d.bState,
                changed: d.bChanged,
            },
            Err(_) => Digital::default(),
        }
    }

    /// Analog action (x, y); zero when unbound.
    pub fn analog(&self, a: Action, hand: Option<Hand>) -> [f32; 2] {
        match self.input.get_analog_action_data(a.0, self.device(hand)) {
            Ok(d) if d.bActive => [d.x, d.y],
            _ => [0.0; 2],
        }
    }

    /// Short vibration on one hand through a vibration action.
    pub fn haptic(&self, a: Action, hand: Hand, seconds: f32, amplitude: f32) {
        let _ = self.input.trigger_haptic_vibration_action(
            a.0,
            0.0,
            seconds,
            160.0,
            amplitude.clamp(0.0, 1.0),
            self.device(Some(hand)),
        );
    }
}

/// Device-local pose: translate `(x, y, z)` metres, then pitch about
/// the device's X axis by `pitch_deg` (negative tilts the panel's face
/// up toward the wearer). Row-major 3x4.
pub fn pose_offset_pitch(x: f32, y: f32, z: f32, pitch_deg: f32) -> HmdMatrix34_t {
    let (s, c) = pitch_deg.to_radians().sin_cos();
    HmdMatrix34_t {
        m: [[1.0, 0.0, 0.0, x], [0.0, c, -s, y], [0.0, s, c, z]],
    }
}

/// Build a row-major 3x4 pose matrix placing a point at `(x, y, z)` facing -Z.
pub fn pose_translation(x: f32, y: f32, z: f32) -> HmdMatrix34_t {
    HmdMatrix34_t {
        m: [[1.0, 0.0, 0.0, x], [0.0, 1.0, 0.0, y], [0.0, 0.0, 1.0, z]],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_errors_read_as_english() {
        let e = OpenVrError::InitFailed(215).to_string();
        assert!(
            e.contains("215") && e.contains("wireless headset not connected"),
            "{e}"
        );
    }

    #[test]
    fn parses_vrpath_runtime() {
        let json = r#"{ "config" : [ "C:\\x" ], "runtime" : [ "C:\\Program Files (x86)\\Steam\\steamapps\\common\\SteamVR" ], "version" : 1 }"#;
        let p = parse_runtime_paths(json);
        assert_eq!(
            p,
            vec![std::path::PathBuf::from(
                r"C:\Program Files (x86)\Steam\steamapps\common\SteamVR"
            )]
        );
        assert!(parse_runtime_paths("{}").is_empty());
    }

    #[test]
    fn parses_linux_vrpath_and_extension_lists() {
        let json =
            r#"{ "runtime" : [ "/home/u/.local/share/Steam/steamapps/common/SteamVR", "/a\/b" ] }"#;
        let p = parse_runtime_paths(json);
        assert_eq!(p.len(), 2);
        assert_eq!(
            p[0],
            std::path::PathBuf::from("/home/u/.local/share/Steam/steamapps/common/SteamVR")
        );
        assert_eq!(p[1], std::path::PathBuf::from("/a/b"));
        assert_eq!(
            parse_extension_list(b"VK_KHR_external_memory VK_KHR_external_memory_fd junk"),
            vec!["VK_KHR_external_memory", "VK_KHR_external_memory_fd"]
        );
        assert!(parse_extension_list(b" ").is_empty());
        assert!(parse_extension_list(b"").is_empty());
    }

    #[test]
    fn pitch_tilts_normal_up() {
        // Overlay faces +Z; pitching -90° about X turns that to +Y (up).
        let m = pose_offset_pitch(0.0, 0.0, 0.0, -90.0).m;
        let normal = [m[0][2], m[1][2], m[2][2]];
        assert!(normal[0].abs() < 1e-6 && (normal[1] - 1.0).abs() < 1e-6 && normal[2].abs() < 1e-6);
    }

    #[test]
    fn ray_identity_points_down_negative_z() {
        let (o, d) = ray_from_pose(&pose_translation(1.0, 2.0, 3.0));
        assert_eq!(o, [1.0, 2.0, 3.0]);
        assert_eq!(d, [0.0, 0.0, -1.0]);
    }

    #[test]
    fn ray_follows_yaw() {
        // 90° yaw left (rotation about +Y): -Z forward becomes -X.
        let m = HmdMatrix34_t {
            m: [
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [-1.0, 0.0, 0.0, 0.0],
            ],
        };
        let (_, d) = ray_from_pose(&m);
        assert!((d[0] + 1.0).abs() < 1e-6 && d[1].abs() < 1e-6 && d[2].abs() < 1e-6);
    }
}
