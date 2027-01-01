//! The desktop window: the same [`Page`] as the SteamVR dashboard tab in a
//! normal window (winit + egui-winit + wgpu), for changing settings without
//! the headset on, or without SteamVR running at all.
//!
//! It opens when you start RSPlayspace yourself and, unless that's turned
//! off, with SteamVR (behind the scenes: it doesn't take the keyboard).
//! Closing it leaves RSPlayspace running while SteamVR runs. Nothing is
//! drawn unless something changed, and its GPU device only exists while
//! it's open.

use crate::control::{Control, Wake};
use crate::gpu::{Gpu, Painter};
use crate::shared::Shared;
use crate::ui::Page;
use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::{Event, StartCause, WindowEvent};
use winit::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopWindowTarget};
use winit::window::{Icon, Window, WindowBuilder};

const ICON: &[u8] = include_bytes!("../assets/icon.png");

/// The window's first size (logical px), cut down to fit small screens:
/// the dashboard's own layout (1067 × 600) and a little more.
const WANT: (f64, f64) = (1100.0, 680.0);
const MIN: (f64, f64) = (900.0, 480.0);
/// Window frame around the content, and the gap kept to the screen edges.
const CHROME: (f64, f64) = (16.0, 40.0);
const EDGE_GAP: f64 = 16.0;
/// How often the window looks for news from the SteamVR loop.
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// Inner size (at most `want`) and outer position that put the window,
/// title bar included, inside the work area `(x, y, w, h)`, centred.
pub fn fit_in(want: (f64, f64), work: (f64, f64, f64, f64)) -> ((f64, f64), (f64, f64)) {
    let (x, y, w, h) = work;
    let iw = want.0.min(w - CHROME.0 - 2.0 * EDGE_GAP).max(400.0);
    let ih = want.1.min(h - CHROME.1 - 2.0 * EDGE_GAP).max(300.0);
    let px = x + ((w - iw - CHROME.0) / 2.0).max(0.0);
    let py = y + ((h - ih - CHROME.1) / 2.0).max(0.0);
    ((iw, ih), (px, py))
}

/// The primary monitor's work area (screen minus taskbar), logical px.
fn work_area<T>(target: &EventLoopWindowTarget<T>) -> Option<(f64, f64, f64, f64)> {
    let m = target
        .primary_monitor()
        .or_else(|| target.available_monitors().next())?;
    let scale = m.scale_factor();
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        };
        let mut r = RECT::default();
        // SAFETY: SPI_GETWORKAREA writes one RECT into the pointer, which
        // points at a live RECT on our stack.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut r as *mut RECT as *mut std::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        if ok.is_ok() && r.right > r.left && r.bottom > r.top {
            // Physical px (winit makes the process per-monitor DPI aware).
            return Some((
                r.left as f64 / scale,
                r.top as f64 / scale,
                (r.right - r.left) as f64 / scale,
                (r.bottom - r.top) as f64 / scale,
            ));
        }
    }
    let p = m.position().to_logical::<f64>(scale);
    let s = m.size().to_logical::<f64>(scale);
    // No work-area API: assume a ~6 % taskbar along the bottom.
    Some((p.x, p.y, s.width, s.height * 0.94))
}

fn window_icon() -> Option<Icon> {
    let mut r = png::Decoder::new(ICON).read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    Icon::from_rgba(buf, info.width, info.height).ok()
}

/// A swap-chain format egui can draw into: not sRGB (egui blends in gamma
/// space), the way the dashboard texture is.
fn pick_format(formats: &[wgpu::TextureFormat]) -> wgpu::TextureFormat {
    formats
        .iter()
        .copied()
        .find(|f| *f == wgpu::TextureFormat::Bgra8Unorm)
        .or_else(|| formats.iter().copied().find(|f| !f.is_srgb()))
        .unwrap_or(formats[0])
}

/// An open window and everything it draws with. Dropped on close.
struct Win {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    gpu: Gpu,
    config: wgpu::SurfaceConfiguration,
    painter: Painter,
    ctx: egui::Context,
    state: egui_winit::State,
    page: Page,
    occluded: bool,
    /// The [`Shared`] version on screen, and when egui wants a redraw.
    drawn: u64,
    egui_due: Option<Instant>,
}

impl Win {
    fn open<T>(elwt: &EventLoopWindowTarget<T>, visible: bool, focus: bool) -> Result<Win> {
        let mut builder = WindowBuilder::new()
            .with_title("RSPlayspace")
            .with_visible(visible)
            .with_active(focus)
            .with_window_icon(window_icon())
            .with_min_inner_size(LogicalSize::new(MIN.0, MIN.1));
        // Windows: the taskbar wants the big icon as well.
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowBuilderExtWindows;
            builder = builder.with_taskbar_icon(window_icon());
        }
        let size = match work_area(elwt) {
            Some(work) => {
                let (size, (x, y)) = fit_in(WANT, work);
                builder = builder.with_position(LogicalPosition::new(x, y));
                size
            }
            None => WANT,
        };
        builder = builder.with_inner_size(LogicalSize::new(size.0, size.1));
        // Linux: the app id / window class desktops group windows by.
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            use winit::platform::wayland::WindowBuilderExtWayland;
            use winit::platform::x11::WindowBuilderExtX11;
            builder = WindowBuilderExtWayland::with_name(builder, "rsplayspace", "");
            builder = WindowBuilderExtX11::with_name(builder, "rsplayspace", "RSPlayspace");
        }
        let window = Arc::new(builder.build(elwt).context("creating the window")?);
        let (gpu, adapter, surface) = Gpu::for_window(window.clone())?;
        let caps = surface.get_capabilities(&adapter);
        let format = pick_format(&caps.formats);
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&gpu.device, &config);
        let ctx = egui::Context::default();
        crate::ui::install_style(&ctx);
        let state = egui_winit::State::new(
            ctx.clone(),
            egui::ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        Ok(Win {
            painter: Painter::new(&gpu, format),
            window,
            surface,
            gpu,
            config,
            ctx,
            state,
            page: Page::default(),
            occluded: false,
            drawn: 0,
            egui_due: None,
        })
    }

    fn visible(&self) -> bool {
        let s = self.window.inner_size();
        self.window.is_minimized() != Some(true) && !self.occluded && s.width > 0 && s.height > 0
    }

    fn resize(&mut self) {
        let s = self.window.inner_size();
        if s.width > 0
            && s.height > 0
            && (s.width, s.height) != (self.config.width, self.config.height)
        {
            self.config.width = s.width;
            self.config.height = s.height;
            self.surface.configure(&self.gpu.device, &self.config);
        }
    }

    fn draw(&mut self, shared: &Shared) {
        self.resize();
        let s = self.window.inner_size();
        // Nothing to show until the SteamVR thread has said where it is
        // (a moment after the start).
        let Some((version, snap)) = shared.snapshot() else {
            return;
        };
        if s.width == 0 || s.height == 0 {
            return;
        }
        // The frame first: egui's texture uploads must not be lost.
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.gpu.device, &self.config);
                return;
            }
            Err(e) => return warn!("window frame: {e}"),
        };
        let raw = self.state.take_egui_input(&self.window);
        let mut edited = snap.settings.clone();
        let mut acts = Vec::new();
        let page = &mut self.page;
        let mut out = self
            .ctx
            .run(raw, |ctx| acts = page.show(ctx, &mut edited, &snap.view()));
        self.drawn = version;
        shared.edit(&snap.settings, &edited);
        shared.act(acts);
        self.state
            .handle_platform_output(&self.window, std::mem::take(&mut out.platform_output));
        let view = frame.texture.create_view(&Default::default());
        let wants = self.painter.paint(
            &self.gpu,
            &self.ctx,
            out,
            &view,
            [self.config.width, self.config.height],
            |_| {},
        );
        self.window.pre_present_notify();
        frame.present();
        self.egui_due = wants.map(|d| Instant::now() + d);
        if wants == Some(Duration::ZERO) {
            self.window.request_redraw(); // egui is still settling
        }
    }

    /// Something new to show?
    fn due(&self, shared: &Shared) -> bool {
        shared.version() != self.drawn || self.egui_due.is_some_and(|t| Instant::now() >= t)
    }
}

/// Run the window's event loop until the SteamVR thread says the app is
/// done. `open_now`: show the window at start.
pub fn run(shared: Arc<Shared>, ctl: Arc<Control>, open_now: bool) -> Result<()> {
    // SteamOS's gamescope session (a Steam Frame running SteamVR itself, a
    // Steam Deck in game mode) turns every window into a dashboard tab of
    // its own, next to the real one.
    if cfg!(not(windows)) && in_gamescope(|k| std::env::var(k).ok()) {
        info!("gamescope session: no desktop window, the SteamVR dashboard tab is the UI");
        shared.set_window_open(false);
        wait_for_quit(&ctl);
        return Ok(());
    }
    let event_loop = match EventLoopBuilder::<Wake>::with_user_event().build() {
        Ok(l) => l,
        // Linux without X11 or Wayland (a service, ssh): the playspace and
        // the dashboard tab don't need a window.
        Err(e) => {
            warn!("no window system ({e}); running without a window");
            shared.set_window_open(false);
            wait_for_quit(&ctl);
            return Ok(());
        }
    };
    run_loop(event_loop, shared, ctl, open_now, true)
}

fn run_loop(
    event_loop: EventLoop<Wake>,
    shared: Arc<Shared>,
    ctl: Arc<Control>,
    open_now: bool,
    visible: bool,
) -> Result<()> {
    let proxy = Mutex::new(event_loop.create_proxy());
    ctl.set_waker(move |w| {
        if let Ok(p) = proxy.lock() {
            let _ = p.send_event(w);
        }
    });
    let mut win: Option<Win> = None;
    event_loop
        .run(move |event, elwt| match event {
            Event::NewEvents(StartCause::Init) if open_now => {
                // With SteamVR: don't take the keyboard from what you're doing.
                let focus = !shared.with_steamvr();
                open(&mut win, elwt, &shared, visible, focus)
            }
            Event::UserEvent(Wake::Show) => match &win {
                Some(w) => {
                    w.window.set_minimized(false);
                    w.window.focus_window();
                    // Wayland won't let a window raise itself: flag it too.
                    #[cfg(not(windows))]
                    w.window.request_user_attention(Some(
                        winit::window::UserAttentionType::Informational,
                    ));
                    w.window.request_redraw();
                }
                None => open(&mut win, elwt, &shared, visible, true),
            },
            Event::UserEvent(Wake::Quit) => elwt.exit(),
            Event::WindowEvent { event, window_id } => {
                let Some(w) = win.as_mut().filter(|w| w.window.id() == window_id) else {
                    return;
                };
                let r = w.state.on_window_event(&w.window, &event);
                // egui-winit asks for a repaint on RedrawRequested itself:
                // honouring that would redraw nonstop.
                if r.repaint && !matches!(event, WindowEvent::RedrawRequested) {
                    w.window.request_redraw();
                }
                match event {
                    WindowEvent::CloseRequested => {
                        info!("window closed");
                        win = None;
                        // The SteamVR thread carries on, or ends the app
                        // when SteamVR isn't running.
                        shared.set_window_open(false);
                    }
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                        w.resize();
                        w.window.request_redraw();
                    }
                    WindowEvent::Occluded(o) => {
                        w.occluded = o;
                        if !o {
                            w.window.request_redraw();
                        }
                    }
                    WindowEvent::RedrawRequested => w.draw(&shared),
                    _ => {}
                }
            }
            Event::AboutToWait => match &win {
                Some(w) if w.visible() => {
                    if w.due(&shared) {
                        w.window.request_redraw();
                    }
                    elwt.set_control_flow(ControlFlow::WaitUntil(Instant::now() + LOOK_EVERY));
                }
                // No window, or minimized or covered: nothing to do.
                _ => elwt.set_control_flow(ControlFlow::Wait),
            },
            _ => {}
        })
        .context("running the event loop")
}

fn open<T>(
    win: &mut Option<Win>,
    elwt: &EventLoopWindowTarget<T>,
    shared: &Shared,
    visible: bool,
    focus: bool,
) {
    match Win::open(elwt, visible, focus) {
        Ok(w) => {
            info!("window open");
            w.window.request_redraw();
            *win = Some(w);
            shared.set_window_open(true);
        }
        Err(e) => {
            warn!("no window: {e:#}");
            shared.set_window_open(false);
        }
    }
}

/// No window: wait until told to quit.
fn wait_for_quit(ctl: &Control) {
    let (tx, rx) = std::sync::mpsc::channel();
    ctl.set_waker(move |w| {
        let _ = tx.send(w);
    });
    while rx.recv().is_ok_and(|w| w != Wake::Quit) {}
}

/// Running inside SteamOS's gamescope session (XDG_CURRENT_DESKTOP or
/// GAMESCOPE_WAYLAND_DISPLAY say so).
fn in_gamescope(env: impl Fn(&str) -> Option<String>) -> bool {
    env("XDG_CURRENT_DESKTOP").is_some_and(|d| d.eq_ignore_ascii_case("gamescope"))
        || env("GAMESCOPE_WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty())
}

#[cfg(test)]
mod gamescope_tests {
    #[test]
    fn spots_the_gamescope_session() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        // What a Steam Frame's SteamVR gave our apps (2026-12-01).
        assert!(super::in_gamescope(env(&[
            ("XDG_CURRENT_DESKTOP", "gamescope"),
            ("GAMESCOPE_WAYLAND_DISPLAY", "gamescope-0")
        ])));
        assert!(super::in_gamescope(env(&[(
            "GAMESCOPE_WAYLAND_DISPLAY",
            "gamescope-0"
        )])));
        assert!(!super::in_gamescope(env(&[("XDG_CURRENT_DESKTOP", "KDE")])));
        assert!(!super::in_gamescope(env(&[])));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_window_the_app_waits_for_quit() {
        let ctl = Control::default();
        ctl.wake(Wake::Show); // nothing to show: ignored
        ctl.wake(Wake::Quit);
        wait_for_quit(&ctl);
    }

    /// The real window path (swap chain, event loop, drawing), hidden.
    /// Needs a GPU and a desktop: `cargo test -- --ignored hidden_window`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn a_hidden_window_opens_draws_and_quits() {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let shared = Arc::new(Shared::default());
        shared.publish(crate::shared::Snap::default());
        let ctl = Arc::new(Control::default());
        let el = EventLoopBuilder::<Wake>::with_user_event()
            .with_any_thread(true)
            .build()
            .unwrap();
        let (c, s) = (ctl.clone(), shared.clone());
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            let opened = s.window_open();
            c.wake(Wake::Quit);
            opened
        });
        // Hidden windows get no redraws from Windows: draw by hand.
        let mut el = el;
        let mut drew = false;
        use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
        el.run_on_demand(|event, elwt| {
            if let Event::NewEvents(StartCause::Init) = event {
                let mut w = Win::open(elwt, false, false).expect("window");
                for _ in 0..3 {
                    w.draw(&shared);
                }
                drew = w.drawn == shared.version();
                elwt.exit();
            }
        })
        .unwrap();
        assert!(drew, "a frame went through the swap chain");
        run_loop(el, shared, ctl, true, false).unwrap();
        assert!(t.join().unwrap(), "the loop opened its window");
    }

    #[test]
    fn the_window_fits_the_work_area_and_is_centred() {
        // A roomy screen: the wanted size, centred (frame counted in).
        let ((w, h), (x, y)) = fit_in(WANT, (0.0, 0.0, 2560.0, 1400.0));
        assert_eq!((w, h), WANT);
        assert_eq!(
            (x, y),
            ((2560.0 - w - CHROME.0) / 2.0, (1400.0 - h - CHROME.1) / 2.0)
        );
        // A small one: cut down, title bar and gaps inside the area.
        let ((w, h), (x, y)) = fit_in(WANT, (0.0, 0.0, 1366.0, 728.0));
        assert!(w + CHROME.0 + 2.0 * EDGE_GAP <= 1366.0);
        assert!(h + CHROME.1 + 2.0 * EDGE_GAP <= 728.0);
        assert!(x >= 0.0 && y >= 0.0);
        // A second monitor's offset work area (taskbar on top).
        let (_, (x, y)) = fit_in(WANT, (-1920.0, 40.0, 1920.0, 1040.0));
        assert!(x >= -1920.0 && y >= 40.0);
    }

    #[test]
    fn the_app_icon_decodes_for_the_window() {
        assert!(window_icon().is_some());
    }

    #[test]
    fn swap_chain_format_prefers_plain_bgra() {
        use wgpu::TextureFormat as F;
        assert_eq!(
            pick_format(&[F::Bgra8UnormSrgb, F::Bgra8Unorm]),
            F::Bgra8Unorm
        );
        assert_eq!(
            pick_format(&[F::Bgra8UnormSrgb, F::Rgba8Unorm]),
            F::Rgba8Unorm
        );
        assert_eq!(pick_format(&[F::Bgra8UnormSrgb]), F::Bgra8UnormSrgb);
    }
}
