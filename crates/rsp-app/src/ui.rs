//! The dashboard tab. Built from RSOverlay's design: the same tokens,
//! Inter, the labelled sidebar with icons, page titles over a short
//! accent rule, flat graphite cards with an icon and title, accent pill
//! selectors, muted row labels, and the "app · page · version" footer.

use crate::update::{self, Install, Mode, Release};
use egui::{Color32, RichText};
use rsp_core::boundary::{Show, AREA_MAX_M, AREA_MIN_M, AREA_STEP_M};
use rsp_core::engine::{Side, Status};
use rsp_core::settings::{OnRecenter, Pivot, Settings, TurnStyle};
use rsp_core::space::{wrap, Offset};

// ── Tokens (RSOverlay's theme.rs) ─────────────────────────────────────

/// AMOLED-true black.
pub const BG_ROOT: Color32 = Color32::from_rgb(0x00, 0x00, 0x00);
/// Cards, sidebar, panels.
pub const BG_CARD: Color32 = Color32::from_rgb(0x12, 0x12, 0x14);
/// Controls on a card.
pub const BG_RAISED: Color32 = Color32::from_rgb(0x1C, 0x1C, 0x1F);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x27, 0x27, 0x2B);
pub const BG_ACTIVE: Color32 = Color32::from_rgb(0x32, 0x32, 0x37);
/// Hairline border on every surface.
pub const STROKE_CARD: Color32 = Color32::from_rgb(0x25, 0x25, 0x29);
pub const FG_PRIMARY: Color32 = Color32::from_rgb(0xF2, 0xF2, 0xF4);
pub const FG_MUTED: Color32 = Color32::from_rgb(0x9C, 0x9C, 0xA6);
pub const FG_FAINT: Color32 = Color32::from_rgb(0x5A, 0x5A, 0x62);
/// Rose: marks where you are, never decoration.
pub const ACCENT: Color32 = Color32::from_rgb(0xE8, 0x8F, 0xA2);

const RADIUS_CARD: f32 = 14.0;
const RADIUS_CONTROL: f32 = 10.0;
const PAD_CARD_H: f32 = 20.0;
const PAD_CARD_V: f32 = 18.0;
const GUTTER: f32 = 14.0;
const SIZE_CARD_TITLE: f32 = 16.0;
const SIZE_BODY: f32 = 15.0;
const SIZE_CAPTION: f32 = 12.0;
const RAIL_WIDTH: f32 = 200.0;
const NAV_ITEM_H: f32 = 40.0;

fn medium(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("medium".into()))
}

fn body_muted(text: &str) -> RichText {
    RichText::new(text).size(SIZE_BODY).color(FG_MUTED)
}

fn caption(text: &str) -> RichText {
    RichText::new(text).size(SIZE_CAPTION + 1.0).color(FG_MUTED)
}

/// Inter, like RSOverlay: regular for text, medium for titles.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        ("inter", &include_bytes!("../fonts/Inter-Regular.ttf")[..]),
        (
            "inter-medium",
            &include_bytes!("../fonts/Inter-Medium.ttf")[..],
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), egui::FontData::from_static(bytes));
    }
    // egui's own fonts stay on as fallbacks (symbols).
    let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
    if let Some(p) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        p.insert(0, "inter".into());
    }
    let mut chain = vec!["inter-medium".to_string()];
    chain.extend(fallback);
    fonts
        .families
        .insert(egui::FontFamily::Name("medium".into()), chain);
    // Last: the system's fonts for other scripts.
    for f in crate::sysfonts::fallbacks() {
        let mut data = egui::FontData::from_static(f.bytes);
        data.index = f.index;
        fonts.font_data.insert(f.name.clone(), data);
        for family in fonts.families.values_mut() {
            family.push(f.name.clone());
        }
    }
    ctx.set_fonts(fonts);
}

/// RSOverlay's base style.
pub fn install_style(ctx: &egui::Context) {
    install_fonts(ctx);
    egui_extras::install_image_loaders(ctx);
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.override_text_color = Some(FG_PRIMARY);
    style.visuals.panel_fill = BG_ROOT;
    style.visuals.window_fill = BG_RAISED;
    style.visuals.window_stroke = egui::Stroke::new(1.0_f32, STROKE_CARD);
    style.visuals.window_rounding = egui::Rounding::same(RADIUS_CONTROL);
    // Shadows band in the SteamVR compositor; hairlines carry depth.
    style.visuals.popup_shadow = egui::epaint::Shadow::NONE;
    style.visuals.window_shadow = egui::epaint::Shadow::NONE;
    style.visuals.extreme_bg_color = BG_RAISED;
    style.visuals.selection.bg_fill = ACCENT;
    style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, ACCENT);
    style.visuals.widgets.noninteractive.bg_fill = BG_CARD;
    style.visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, STROKE_CARD);
    style.spacing.item_spacing = egui::vec2(GUTTER, 8.0);
    style.spacing.scroll.bar_width = 10.0;
    style.spacing.scroll.bar_inner_margin = 4.0;
    style.spacing.scroll.bar_outer_margin = 2.0;
    style.spacing.scroll.handle_min_length = 32.0;
    for (w, fill) in [
        (&mut style.visuals.widgets.inactive, BG_RAISED),
        (&mut style.visuals.widgets.hovered, BG_HOVER),
        (&mut style.visuals.widgets.active, BG_ACTIVE),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = egui::Stroke::new(1.0_f32, STROKE_CARD);
        w.rounding = egui::Rounding::same(RADIUS_CONTROL);
        w.expansion = 0.0;
    }
    style.visuals.widgets.inactive.fg_stroke.color = FG_PRIMARY;
    // A laser never holds perfectly still.
    style.interaction.show_tooltips_only_when_still = false;
    style.interaction.tooltip_delay = 0.25;
    // VR hit targets: lasers jitter, so every control gets real height.
    style.spacing.interact_size.y = 30.0;
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    ctx.set_style(style);
}

// ── Icons: Tabler Icons 3.24.0 (MIT, icons/LICENSE-tabler-icons.txt),
// white, tinted at runtime, like RSOverlay. brand.svg is our own mark. ──

mod icons {
    use egui::ImageSource;
    macro_rules! svg_icon {
        ($name:ident, $file:expr) => {
            pub const $name: ImageSource<'static> = ImageSource::Bytes {
                uri: ::std::borrow::Cow::Borrowed(concat!("bytes://rsplayspace/", $file)),
                bytes: ::egui::load::Bytes::Static(include_bytes!(concat!("../icons/", $file))),
            };
        };
    }
    svg_icon!(BRAND, "brand.svg");
    svg_icon!(MOVE, "move.svg");
    svg_icon!(TURN, "turn.svg");
    svg_icon!(FLOOR, "floor.svg");
    svg_icon!(AUTOTURN, "autoturn.svg");
    svg_icon!(PROFILES, "profiles.svg");
    svg_icon!(GRAB, "grab.svg");
    svg_icon!(HEADSET, "headset.svg");
    svg_icon!(CONTROLLER, "controller.svg");
    svg_icon!(CABLE, "cable.svg");
    svg_icon!(IMPORT, "import.svg");
    svg_icon!(ABOUT, "about.svg");
    svg_icon!(UPDATE, "update.svg");
    svg_icon!(NOTES, "notes.svg");
    svg_icon!(HELP, "help.svg");
}

/// Raster at the VR pixel density so icons stay crisp (egui rasterises
/// SVGs at point size otherwise).
fn icon(source: egui::ImageSource<'static>, size: f32, tint: Color32) -> egui::Image<'static> {
    // Tabler's 24-unit viewBox.
    let scale = (size * 2.25 * 1.5 / 24.0).max(1.0);
    egui::Image::new(source)
        .fit_to_original_size(scale)
        .max_size(egui::vec2(size, size))
        .tint(tint)
}

// ── Pieces ────────────────────────────────────────────────────────────

/// A card: flat graphite surface, hairline edge, icon + title.
fn card(
    ui: &mut egui::Ui,
    src: egui::ImageSource<'static>,
    title: &str,
    body: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::none()
        .fill(BG_CARD)
        .stroke(egui::Stroke::new(1.0_f32, STROKE_CARD))
        .rounding(RADIUS_CARD)
        .inner_margin(egui::Margin::symmetric(PAD_CARD_H, PAD_CARD_V))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(icon(src, 18.0, FG_MUTED));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(title)
                        .font(medium(SIZE_CARD_TITLE))
                        .color(FG_PRIMARY),
                );
            });
            ui.add_space(6.0);
            // Left-aligned, not justified (columns justify by default).
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), body);
        });
    ui.add_space(GUTTER);
}

/// Page title: display type over a short accent rule.
fn page_title(ui: &mut egui::Ui, title: &str) {
    ui.add_space(4.0);
    let r = ui
        .label(RichText::new(title).font(medium(26.0)).color(FG_PRIMARY))
        .rect;
    let rule = egui::Rect::from_min_size(
        r.left_bottom() + egui::vec2(1.0, 6.0),
        egui::vec2(28.0, 3.0),
    );
    ui.painter().rect_filled(rule, 1.5, ACCENT);
    ui.add_space(GUTTER + 6.0);
}

/// Top of the grab speed slider; the engine allows the same.
const MAX_GRAB_SPEED: f32 = rsp_core::engine::MAX_GRAB_SPEED;

/// One of several choices: the selected one filled with the accent.
fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) {
    for (v, label) in options {
        let sel = *value == *v;
        let text =
            RichText::new(*label)
                .size(SIZE_BODY)
                .color(if sel { BG_ROOT } else { FG_MUTED });
        if ui.selectable_label(sel, text).clicked() {
            *value = *v;
        }
    }
}

/// `label · slider · value`, the slider sized to what's left.
fn slider_row(ui: &mut egui::Ui, label: &str, slider: egui::Slider) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(body_muted(label));
        let room = ui.available_width() - 80.0 - ui.spacing().item_spacing.x;
        ui.spacing_mut().slider_width = room.clamp(40.0, 220.0);
        ui.add(slider)
    })
    .inner
}

fn note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(SIZE_CAPTION + 1.0).color(FG_MUTED));
}

/// Note where a control is (keyed by name), so scripted-input tests can
/// click it the way a laser would.
fn track(ui: &egui::Ui, name: impl Into<String>, r: egui::Response) -> egui::Response {
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("hit", name.into())), r.rect));
    r
}

/// Where control `name` was drawn last frame.
#[cfg(test)]
pub fn hit_rect(ctx: &egui::Context, name: &str) -> Option<egui::Rect> {
    ctx.data(|d| d.get_temp(egui::Id::new(("hit", name.to_string()))))
}

// ── The page ──────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Move,
    Turn,
    Floor,
    AutoTurn,
    Profiles,
    About,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::Move,
        Tab::Turn,
        Tab::Floor,
        Tab::AutoTurn,
        Tab::Profiles,
        Tab::About,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Move => "Move",
            Tab::Turn => "Turn",
            Tab::Floor => "Floor",
            Tab::AutoTurn => "Auto-turn",
            Tab::Profiles => "Profiles",
            Tab::About => "About",
        }
    }
    fn icon(self) -> egui::ImageSource<'static> {
        match self {
            Tab::Move => icons::MOVE,
            Tab::Turn => icons::TURN,
            Tab::Floor => icons::FLOOR,
            Tab::AutoTurn => icons::AUTOTURN,
            Tab::Profiles => icons::PROFILES,
            Tab::About => icons::ABOUT,
        }
    }
}

/// Something the page asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    ResetOffset,
    SetOffset(Offset),
    /// Tilt the world to the head / make it level again.
    LieDown,
    SitUp,
    FixFloor,
    UndoFloor,
    Recenter,
    ResetTurns,
    SaveProfile(String),
    LoadProfile(usize),
    DeleteProfile(usize),
    ImportOvras,
    StopOvrasAutolaunch,
    /// SteamVR's controller bindings screen for RSPlayspace.
    OpenBindings,
    /// Ask GitHub for a newer version now.
    CheckUpdates,
    /// Download, verify and swap in the offered version.
    InstallUpdate,
    /// Start the installed version and quit this one.
    RestartForUpdate,
    /// A release page (or the list of them) in the browser.
    OpenReleasePage(String),
    /// A new GitHub issue with the version filled in.
    ReportProblem,
    /// The folder with rsplayspace.log.
    OpenLogs,
}

#[derive(Default)]
pub struct Page {
    pub tab: Tab,
    profile_name: String,
    /// About was opened this run (the footer's "Updated to" then goes).
    seen_about: bool,
}

/// What the page shows besides settings.
pub struct View<'a> {
    pub status: &'a Status,
    pub offset: Offset,
    pub measuring_floor: bool,
    pub headset: &'a str,
    pub self_recentering: bool,
    /// No cable: hide the twist counter and untwisting.
    pub wireless: bool,
    /// A Steam Frame (shows its own boundary / camera option).
    pub steam_frame: bool,
    /// Moves are previews only (Steam Frame): the offset pauses while
    /// the dashboard is open.
    pub preview_only: bool,
    /// Updates: this build's kind, what the last check found, the install.
    pub update: &'a update::State,
    /// "Synced with your PC just now" / "Not connected" (settings sync).
    pub sync: &'a str,
    /// OpenVR Advanced Settings: its settings file exists / SteamVR
    /// starts it (None = not installed in SteamVR).
    pub ovras_settings: bool,
    pub ovras_autolaunch: Option<bool>,
    /// Connected to SteamVR. Without it (desktop window only) settings
    /// work, moving the playspace doesn't.
    pub steamvr: bool,
    /// The SteamVR dashboard is open. The desktop window shows this page
    /// with it closed too.
    pub dashboard_open: bool,
}

impl Page {
    pub fn on(tab: Tab) -> Page {
        Page {
            tab,
            ..Default::default()
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, s: &mut Settings, v: &View) -> Vec<Action> {
        let mut out = Vec::new();
        let root = egui::Frame::none().fill(BG_ROOT);
        egui::TopBottomPanel::bottom("panel-bar")
            .frame(root.inner_margin(egui::Margin {
                left: 20.0,
                right: 20.0,
                top: 6.0,
                bottom: 12.0,
            }))
            .show_separator_line(false)
            .show(ctx, |ui| {
                let top = ui.max_rect().top() - 4.0;
                ui.painter().line_segment(
                    [
                        egui::pos2(ui.max_rect().left(), top),
                        egui::pos2(ui.max_rect().right(), top),
                    ],
                    egui::Stroke::new(1.0_f32, STROKE_CARD),
                );
                ui.horizontal(|ui| {
                    ui.set_height(32.0);
                    ui.label(
                        RichText::new(format!("RSPlayspace · {}", self.tab.label()))
                            .color(FG_MUTED)
                            .size(SIZE_BODY),
                    );
                    // Version in view, so screenshots in bug reports carry it.
                    ui.label(
                        RichText::new(update::CURRENT)
                            .color(FG_FAINT)
                            .size(SIZE_CAPTION),
                    );
                    // A newer version (or one just installed, or this run
                    // being the first of a new one): say so on every tab;
                    // a click goes to About.
                    let text = update_notice(v.update, &s.updates).or_else(|| {
                        let v = v.update.updated.as_ref().filter(|_| !self.seen_about)?;
                        Some(format!("Updated to v{v}: see what's new"))
                    });
                    if let Some(text) = text {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let b = egui::Button::new(
                                RichText::new(text).color(ACCENT).size(SIZE_BODY),
                            )
                            .frame(false);
                            let r = ui.add(b).on_hover_cursor(egui::CursorIcon::PointingHand);
                            if track(ui, "Update notice", r).clicked() {
                                self.tab = Tab::About;
                            }
                        });
                    }
                });
            });
        egui::SidePanel::left("nav")
            .exact_width(RAIL_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(root.inner_margin(egui::Margin {
                left: 14.0,
                right: 0.0,
                top: 14.0,
                bottom: 16.0,
            }))
            .show(ctx, |ui| {
                let dot = v.update.offered(&s.updates).is_some() || v.update.installed().is_some();
                self.nav_rail(ui, dot)
            });
        egui::TopBottomPanel::top("header")
            .frame(root.inner_margin(egui::Margin {
                left: 20.0,
                right: 20.0,
                top: 14.0,
                bottom: 4.0,
            }))
            .show_separator_line(false)
            .show(ctx, |ui| header(ui, v));
        egui::CentralPanel::default()
            .frame(root.inner_margin(egui::Margin {
                left: 20.0,
                right: 20.0,
                top: 4.0,
                bottom: 12.0,
            }))
            .show(ctx, |ui| {
                self.seen_about |= self.tab == Tab::About;
                // Keep the page inside its panel (it scrolls under the
                // header and footer, never over them).
                ui.set_clip_rect(ui.max_rect());
                egui::ScrollArea::vertical()
                    .id_source(("page", self.tab.label()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        page_title(ui, self.tab.label());
                        match self.tab {
                            Tab::Move => move_page(ui, s, v, &mut out),
                            Tab::Turn => turn_page(ui, s, v, &mut out),
                            Tab::Floor => floor_page(ui, s, v, &mut out),
                            Tab::AutoTurn => autoturn_page(ui, s, v),
                            Tab::Profiles => self.profiles_page(ui, s, v, &mut out),
                            Tab::About => about_page(ui, s, v, &mut out),
                        }
                    });
            });
        out
    }

    /// Wordmark, then the labelled destinations with a rose-tinted
    /// highlight under the current one. `update_dot`: a dot on About.
    fn nav_rail(&mut self, ui: &mut egui::Ui, update_dot: bool) {
        let edge = ui.max_rect().right() + 6.0;
        ui.painter().line_segment(
            [
                egui::pos2(edge, ui.max_rect().top() - 4.0),
                egui::pos2(edge, ui.max_rect().bottom()),
            ],
            egui::Stroke::new(1.0_f32, STROKE_CARD),
        );
        ui.horizontal(|ui| {
            ui.set_height(36.0);
            ui.add_space(8.0);
            ui.add(icon(icons::BRAND, 28.0, ACCENT));
            ui.add_space(2.0);
            ui.label(
                RichText::new("RSPlayspace")
                    .font(medium(19.0))
                    .color(FG_PRIMARY),
            );
        });
        ui.add_space(6.0);
        for t in Tab::ALL {
            let sel = self.tab == t;
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), NAV_ITEM_H),
                egui::Sense::click(),
            );
            if sel {
                ui.painter()
                    .rect_filled(rect, RADIUS_CONTROL, ACCENT.gamma_multiply(0.14));
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, RADIUS_CONTROL, BG_CARD);
            }
            let tint = if sel || resp.hovered() {
                FG_PRIMARY
            } else {
                FG_MUTED
            };
            let icon_rect = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 22.0, rect.center().y),
                egui::vec2(18.0, 18.0),
            );
            icon(t.icon(), 18.0, if sel { ACCENT } else { tint }).paint_at(ui, icon_rect);
            let font = if sel {
                medium(SIZE_BODY)
            } else {
                egui::FontId::proportional(SIZE_BODY)
            };
            ui.painter().text(
                egui::pos2(rect.left() + 42.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                t.label(),
                font,
                tint,
            );
            if t == Tab::About && update_dot {
                let at = egui::pos2(rect.right() - 18.0, rect.center().y);
                ui.painter().circle_filled(at, 4.0, ACCENT);
            }
            if track(
                ui,
                t.label(),
                resp.on_hover_cursor(egui::CursorIcon::PointingHand),
            )
            .clicked()
            {
                self.tab = t;
            }
        }
    }

    fn profiles_page(
        &mut self,
        ui: &mut egui::Ui,
        s: &mut Settings,
        v: &View,
        out: &mut Vec<Action>,
    ) {
        ui.columns(2, |c| {
            card(&mut c[0], icons::PROFILES, "Save this offset", |ui| {
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut self.profile_name).hint_text("Name").desired_width(200.0));
                    track(ui, "Name", r);
                    let ok = !self.profile_name.trim().is_empty();
                    let r = ui.add_enabled(ok && v.steamvr, egui::Button::new("Save"));
                    if track(ui, "Save", r).clicked() {
                        out.push(Action::SaveProfile(self.profile_name.trim().to_string()));
                        self.profile_name.clear();
                    }
                });
                if v.steamvr && !v.offset.is_tilted() {
                    note(ui, &format!("Now: {}", describe(&v.offset)));
                }
                ui.add_space(4.0);
                ui.checkbox(&mut s.offsets.restore, "Put the last offset back when RSPlayspace starts");
            });
            card(&mut c[1], icons::PROFILES, "Saved", |ui| {
                if s.offsets.profiles.is_empty() {
                    ui.label(body_muted("Nothing saved yet."));
                }
                for (i, p) in s.offsets.profiles.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&p.name).font(medium(SIZE_BODY)).color(FG_PRIMARY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let r = ui.button("Delete");
                            if track(ui, format!("Delete {i}"), r).clicked() {
                                out.push(Action::DeleteProfile(i));
                            }
                            let r = ui.add_enabled(v.steamvr, egui::Button::new("Load"));
                            if track(ui, format!("Load {i}"), r).clicked() {
                                out.push(Action::LoadProfile(i));
                            }
                        });
                    });
                    ui.label(caption(&describe(&p.offset)));
                    ui.add_space(4.0);
                }
            });
            if v.ovras_settings || v.ovras_autolaunch.is_some() {
                card(&mut c[0], icons::IMPORT, "From OpenVR Advanced Settings", |ui| {
                    if v.ovras_autolaunch == Some(true) {
                        ui.label(RichText::new("It still starts with SteamVR. Both moving the playspace will fight.").size(SIZE_BODY).color(ACCENT));
                        let r = ui.button("Don't start it with SteamVR");
                        if track(ui, "Stop OVRAS", r).clicked() {
                            out.push(Action::StopOvrasAutolaunch);
                        }
                    }
                    if v.ovras_settings {
                        note(ui, "Its grab, turn and auto-turn settings and saved offsets came over the first time RSPlayspace started.");
                        let r = ui.button("Import them again").on_hover_text("Saved offsets with the same name are kept");
                        if track(ui, "Import OVRAS", r).clicked() {
                            out.push(Action::ImportOvras);
                        }
                    }
                });
            }
        });
    }
}

/// Header: where the playspace is right now.
fn header(ui: &mut egui::Ui, v: &View) {
    ui.horizontal(|ui| {
        ui.set_height(36.0);
        let (dot, text) = status_line(v);
        let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
        ui.painter().circle_filled(r.center(), 4.0, dot);
        ui.label(
            RichText::new(text)
                .font(medium(SIZE_BODY + 1.0))
                .color(FG_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let t = v.status.turns;
            if !v.wireless && t.abs() >= 0.05 {
                ui.label(body_muted(&format!(
                    "{:.1} turns {}",
                    t.abs(),
                    if t >= 0.0 { "left" } else { "right" }
                )));
                ui.add(icon(icons::CABLE, 16.0, FG_MUTED));
            }
        });
    });
}

fn status_line(v: &View) -> (Color32, String) {
    let st = v.status;
    if !v.steamvr {
        return (FG_MUTED, "SteamVR isn't running: changes are saved for when it starts".into());
    }
    if st.room_setup {
        return (FG_MUTED, "Room setup is running: paused".into());
    }
    if st.streaming {
        return (
            FG_MUTED,
            "Paused while you stream from a PC (RSPlayspace on the PC is in charge)".into(),
        );
    }
    if !st.ready {
        return (FG_MUTED, "Waiting for SteamVR's room setup…".into());
    }
    if v.offset.is_tilted() {
        let text = if v.dashboard_open {
            "Lying down: level while the dashboard is open"
        } else {
            "Lying down"
        };
        return (ACCENT, text.into());
    }
    if v.preview_only && v.dashboard_open && !v.offset.is_zero() {
        return (ACCENT, "Offset paused while the dashboard is open".into());
    }
    match st.grabbing {
        Some(Side::Left) => (ACCENT, "Moving with your left hand".into()),
        Some(Side::Right) => (ACCENT, "Moving with your right hand".into()),
        None if v.offset.is_zero() => (FG_MUTED, "At your room setup's centre".into()),
        None => (ACCENT, describe(&v.offset)),
    }
}

/// "0.30 m right, 1.20 m forward, turned 15° right".
pub fn describe(o: &Offset) -> String {
    if o.is_zero() {
        return "none".into();
    }
    let mut parts = Vec::new();
    let [x, y, z] = o.pos;
    let axis = |v: f32, pos: &str, neg: &str| {
        (v.abs() >= 0.005).then(|| format!("{:.2} m {}", v.abs(), if v > 0.0 { pos } else { neg }))
    };
    // The world moved by +x = you moved by -x.
    parts.extend(axis(-x, "right", "left"));
    parts.extend(axis(-y, "up", "down"));
    parts.extend(axis(-z, "back", "forward"));
    let deg = wrap(o.yaw).to_degrees();
    if deg.abs() >= 0.5 {
        // The world turned left (+) = you face right in the game.
        parts.push(format!(
            "turned {:.0}° {}",
            deg.abs(),
            if deg > 0.0 { "right" } else { "left" }
        ));
    }
    parts.join(", ")
}

fn move_page(ui: &mut egui::Ui, s: &mut Settings, v: &View, out: &mut Vec<Action>) {
    ui.columns(2, |c| {
        card(&mut c[0], icons::GRAB, "Grab the world", |ui| {
            ui.label(body_muted("Hold the grab button and pull the world around you."));
            ui.horizontal(|ui| {
                let r = ui.checkbox(&mut s.grab.left, "Left hand");
                track(ui, "Left hand", r);
                ui.checkbox(&mut s.grab.right, "Right hand");
            });
            ui.checkbox(&mut s.grab.turn_with_hand, "Turn with your wrist");
            slider_row(ui, "Speed", egui::Slider::new(&mut s.grab.speed, 0.25..=MAX_GRAB_SPEED).logarithmic(true).fixed_decimals(2).suffix("×"));
            // Quick picks (owner: wanted presets and faster options).
            // Wraps rather than widening the card (six chips overflowed the
            // half-width card under the Offset card).
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding.x = 9.0;
                ui.label(body_muted("Presets"));
                ui.add_space(6.0);
                choice(ui, &mut s.grab.speed, &[(0.5, "0.5×"), (1.0, "1×"), (2.0, "2×"), (5.0, "5×"), (10.0, "10×"), (20.0, "20×")]);
            });
            ui.horizontal(|ui| {
                ui.label(body_muted("Lock"));
                ui.checkbox(&mut s.grab.lock_x, "Sideways");
                ui.checkbox(&mut s.grab.lock_y, "Height");
                ui.checkbox(&mut s.grab.lock_z, "Forward");
            });
            ui.checkbox(&mut s.grab.show_bounds, "Show the chaperone while moving");
            note(ui, "B on Index · Y / B on Touch · menu on Vive · Y / d-pad up on Steam Frame");
            if ui.add_enabled(v.steamvr, egui::Button::new("Controller bindings")).on_hover_text("SteamVR's bindings screen for RSPlayspace: change which buttons grab, turn and reset").clicked() {
                out.push(Action::OpenBindings);
            }
        });
        // Where you are is in the header; this card changes it.
        card(&mut c[1], icons::MOVE, "Offset", |ui| {
            ui.set_enabled(v.steamvr);
            let mut o = v.offset;
            let mut changed = false;
            // Shown as where *you* went: right, up and forward are positive.
            for (i, name, sign) in [(0usize, "Sideways", -1.0f32), (1, "Height", -1.0), (2, "Forward", 1.0)] {
                ui.horizontal(|ui| {
                    ui.set_enabled(!v.offset.is_tilted());
                    ui.add_sized([74.0, 30.0], egui::Label::new(body_muted(name)));
                    let mut val = sign * o.pos[i];
                    if ui.button("−10 cm").clicked() {
                        val -= 0.1;
                        changed = true;
                    }
                    changed |= ui.add(egui::DragValue::new(&mut val).speed(0.01).fixed_decimals(2).suffix(" m")).changed();
                    if ui.button("+10 cm").clicked() {
                        val += 0.1;
                        changed = true;
                    }
                    o.pos[i] = sign * val;
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!v.offset.is_zero(), egui::Button::new("Reset offset")).clicked() {
                    out.push(Action::ResetOffset);
                }
                if ui.button("Recenter").on_hover_text("SteamVR's own recenter").clicked() {
                    out.push(Action::Recenter);
                }
            });
            if changed {
                out.push(Action::SetOffset(o));
            }
            if v.preview_only {
                note(ui, "Paused while the SteamVR dashboard is open, back when you close it. The Steam Frame keeps its own room setup and puts it back if an app changes it, so your offset is shown on top of it instead. SteamVR places the dashboard from that room setup, so with the offset showing it would open out of reach.");
            }
        });
        card(&mut c[0], icons::FLOOR, "Height buttons", |ui| {
            let mut cm = s.height.toggle_m * 100.0;
            slider_row(ui, "Toggle", egui::Slider::new(&mut cm, -100.0..=100.0).step_by(5.0).fixed_decimals(0).suffix(" cm"));
            if cm != s.height.toggle_m * 100.0 {
                s.height.toggle_m = cm / 100.0;
            }
            slider_row(ui, "Up / down", egui::Slider::new(&mut s.height.speed, 0.1..=3.0).step_by(0.1).fixed_decimals(1).suffix(" m/s"));
            note(ui, "The toggle lifts you by this much and puts you back: stand tall while you sit. No default buttons: bind Height toggle, Move up and Move down in Controller bindings.");
        });
        card(&mut c[1], icons::MOVE, "Fling and gravity", |ui| {
            ui.label(body_muted("Throw yourself around. Grab again to stop."));
            let r = ui.checkbox(&mut s.grab.fling, "Fling: let go mid-swing and keep gliding");
            track(ui, "Fling", r);
            ui.add_enabled_ui(s.grab.fling, |ui| {
                ui.add_enabled_ui(s.grab.turn_with_hand, |ui| {
                    ui.checkbox(&mut s.grab.spin, "Keep spinning")
                        .on_disabled_hover_text("Turn on Turn with your wrist first");
                });
                slider_row(ui, "Glide", egui::Slider::new(&mut s.grab.glide_s, 0.3..=5.0).logarithmic(true).fixed_decimals(1).suffix(" s"));
            });
            let r = ui.checkbox(&mut s.grab.gravity, "Gravity: fall back to the floor");
            track(ui, "Gravity", r);
            ui.add_enabled_ui(s.grab.gravity, |ui| {
                slider_row(ui, "Pull", egui::Slider::new(&mut s.grab.gravity_g, 1.0..=20.0).fixed_decimals(1).suffix(" m/s²"));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(body_muted("Presets"));
                    ui.add_space(6.0);
                    choice(ui, &mut s.grab.gravity_g, &[(1.6, "Moon"), (3.7, "Mars"), (9.8, "Earth"), (20.0, "Heavy")]);
                });
            });
            note(ui, "Pull down hard and let go to jump. You land on your real floor, or where the height toggle put you; Move up and down hover. Off while lying down.");
        });
        card(&mut c[1], icons::TURN, "Lying down", |ui| {
            ui.horizontal(|ui| {
                ui.set_enabled(v.steamvr);
                let on = v.offset.is_tilted();
                let r = ui.button(if on { "Tilt again" } else { "Tilt to my head" });
                if track(ui, "Lie down", r).clicked() {
                    out.push(Action::LieDown);
                }
                let r = ui.add_enabled(on, egui::Button::new("Level again"));
                if track(ui, "Sit up", r).clicked() {
                    out.push(Action::SitUp);
                }
            });
            if v.status.note == rsp_core::engine::NOTE_NOT_LYING {
                ui.label(RichText::new(&v.status.note).size(SIZE_BODY).color(ACCENT));
            }
            slider_row(ui, "Eye height", egui::Slider::new(&mut s.lying.eye_m, 0.5..=2.2).step_by(0.05).fixed_decimals(2).suffix(" m"));
            note(ui, "Turns the world so you stand upright in it while you lie in bed. Easiest with a button: bind Lying down in Controller bindings, then press it while looking straight ahead.");
        });
        card(&mut c[1], icons::HEADSET, "When SteamVR recenters", |ui| {
            ui.horizontal(|ui| {
                choice(ui, &mut s.recenter.offsets, &[(OnRecenter::Auto, "Automatic"), (OnRecenter::Keep, "Keep offset"), (OnRecenter::Reset, "Reset offset")]);
            });
            let auto = if v.self_recentering { "keeps" } else { "resets" };
            let hs = if v.headset.is_empty() { "other headsets" } else { v.headset };
            note(ui, &format!("Automatic {auto} it on {hs}. Headsets that recenter by themselves, like the Steam Frame, keep it."));
        });
    });
}

fn turn_page(ui: &mut egui::Ui, s: &mut Settings, v: &View, out: &mut Vec<Action>) {
    ui.columns(2, |c| {
        card(&mut c[0], icons::TURN, "Turning", |ui| {
            slider_row(ui, "Snap turn", egui::Slider::new(&mut s.turn.snap_deg, 5.0..=180.0).step_by(5.0).suffix("°"));
            slider_row(ui, "Smooth turn", egui::Slider::new(&mut s.turn.smooth_dps, 10.0..=360.0).step_by(5.0).suffix("°/s"));
            ui.horizontal(|ui| {
                ui.label(body_muted("Turn around"));
                choice(ui, &mut s.turn.pivot, &[(Pivot::Head, "You"), (Pivot::Center, "Playspace centre")]);
            });
            note(ui, "Snap and smooth turn have no default buttons: bind them in SteamVR › Controller bindings › RSPlayspace.");
        });
        card(&mut c[1], icons::TURN, "Turn by hand", |ui| {
            ui.set_enabled(v.steamvr);
            let mut o = v.offset;
            let mut deg = wrap(o.yaw).to_degrees();
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.set_enabled(!v.offset.is_tilted());
                if ui.button("−45°").clicked() {
                    deg -= 45.0;
                    changed = true;
                }
                let room = ui.available_width() - 140.0;
                ui.spacing_mut().slider_width = room.clamp(40.0, 220.0);
                changed |= ui.add(egui::Slider::new(&mut deg, -180.0..=180.0).step_by(1.0).fixed_decimals(0).suffix("°")).changed();
                if ui.button("+45°").clicked() {
                    deg += 45.0;
                    changed = true;
                }
            });
            if changed {
                o.yaw = wrap(deg.to_radians());
                out.push(Action::SetOffset(o));
            }
        });
        if v.wireless || !v.steamvr {
            return;
        }
        card(&mut c[1], icons::CABLE, "Cable", |ui| {
            let t = v.status.turns;
            let dir = if t >= 0.0 { "left" } else { "right" };
            ui.label(RichText::new(format!("{:.1} turns {dir}", t.abs())).font(medium(22.0)).color(ACCENT));
            ui.label(body_muted("How far you've physically turned since RSPlayspace started."));
            if ui.button("Start counting from here").clicked() {
                out.push(Action::ResetTurns);
            }
        });
    });
}

fn floor_page(ui: &mut egui::Ui, s: &mut Settings, v: &View, out: &mut Vec<Action>) {
    ui.columns(2, |c| {
        card(&mut c[0], icons::FLOOR, "Fix floor", |ui| {
            ui.set_enabled(v.steamvr);
            ui.label(body_muted("Put one controller on the floor and hold the other up, then press Fix floor. Keep them still for a moment."));
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let b = egui::Button::new(if v.measuring_floor { "Measuring…" } else { "Fix floor" });
                if ui.add_enabled(!v.measuring_floor && v.status.ready, b).clicked() {
                    out.push(Action::FixFloor);
                }
                if let Some(dy) = s.floor.last_fix {
                    if ui.button(format!("Undo ({:+.1} cm)", -dy * 100.0)).on_hover_text("Puts back the room setup from before the first fix").clicked() {
                        out.push(Action::UndoFloor);
                    }
                }
            });
            if !v.status.note.is_empty() {
                ui.label(RichText::new(&v.status.note).size(SIZE_BODY).color(ACCENT));
            }
        });
        card(&mut c[1], icons::CONTROLLER, "Good to know", |ui| {
            if v.preview_only {
                ui.label(body_muted("This headset keeps its own room setup, so the fix goes into your offset's height: it lasts while RSPlayspace runs and comes back with your offset."));
            } else {
                ui.label(body_muted("This changes your room setup's floor for every app, not just while RSPlayspace runs."));
            }
            ui.label(body_muted("Index and Vive controllers' shapes are known, face up or face down. Other controllers are measured from their centre."));
        });
    });
    boundary_card(ui, s, v);
}

/// Boundary warning: show the boundary and buzz near a wall. Read only.
fn warning_card(ui: &mut egui::Ui, s: &mut Settings, v: &View) {
    use rsp_core::warning::WarningCfg;
    let off = s.boundary.turned_off;
    let w = &mut s.warning;
    card(ui, icons::HEADSET, "Boundary warning", |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(&mut w.enabled, "Warn me near the boundary").on_hover_text(
                "When your head or a hand gets close to a wall of your room setup, RSPlayspace shows SteamVR's boundary and buzzes that controller (both, for your head). Measured in your real room, so it stays right while the playspace is moved. It only reads the room setup.",
            );
            if w.enabled && !off {
                let line = match v.status.wall_distance {
                    _ if !v.status.walls_found => "no boundary found".to_owned(),
                    Some(d) => format!("nearest wall {d:.2} m"),
                    None => "not tracked".to_owned(),
                };
                ui.label(body_muted(&format!("· {line}")));
            }
        });
        if w.enabled {
            w.distance = w.distance();
            slider_row(
                ui,
                "Distance",
                egui::Slider::new(&mut w.distance, WarningCfg::MIN_DISTANCE..=WarningCfg::MAX_DISTANCE)
                    .step_by(0.05)
                    .fixed_decimals(2)
                    .suffix(" m"),
            );
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut w.show, "Show the boundary");
                ui.checkbox(&mut w.buzz, "Buzz the controller");
            });
        }
        ui.checkbox(&mut w.always_show, "Always show the boundary");
        if off && (w.enabled || w.always_show) {
            note(ui, "The boundary is turned off (Floor page), so only the buzz warns you.");
        } else if w.enabled && !v.status.walls_found {
            note(ui, "Set up a boundary in SteamVR's Room Setup first.");
        }
    });
}

/// SteamVR's boundary: turned off altogether, or how visible it is.
fn boundary_card(ui: &mut egui::Ui, s: &mut Settings, v: &View) {
    let b = &mut s.boundary;
    card(ui, icons::HEADSET, "Boundary", |ui| {
        // "No automatic cameras" is only true where leaving the playspace
        // turns the cameras on (the Steam Frame).
        let label = if v.steam_frame {
            "Turn off the boundary (no boundary lines, no automatic cameras)"
        } else {
            "Turn off the boundary"
        };
        ui.checkbox(&mut b.turned_off, label);
        if b.turned_off {
            // The same switch as SteamVR's Settings > Developer >
            // Chaperone System. The cameras note only applies to headsets
            // that force them on outside the playspace (the Steam Frame).
            let cams = if v.steam_frame {
                " The cameras only come on when you turn them on in the dashboard."
            } else {
                ""
            };
            note(ui, &format!("Nothing warns you before you reach a wall now. Only use it in a space you know is clear.{cams}"));
        } else if !v.steam_frame {
            // Not on a Frame: it ignores SteamVR's boundary opacity.
            ui.horizontal(|ui| {
                ui.label(body_muted("Show the boundary"));
                choice(
                    ui,
                    &mut b.show,
                    &[
                        (Show::Normal, "Normal"),
                        (Show::Dim, "Dim"),
                        (Show::Off, "Hidden"),
                    ],
                );
            });
        }
        note(
            ui,
            "This changes SteamVR's settings; switching back puts back what you had.",
        );
        // Only where moves are previews: elsewhere the preview would be
        // saved into the room setup.
        if v.steam_frame && v.preview_only {
            ui.add_space(6.0);
            ui.checkbox(&mut b.custom_area, "Use a bigger play area (preview only)");
            if b.custom_area {
                let (lo, hi, step) = (AREA_MIN_M, AREA_MAX_M, AREA_STEP_M as f64);
                slider_row(
                    ui,
                    "Width",
                    egui::Slider::new(&mut b.size_x_m, lo..=hi)
                        .step_by(step)
                        .fixed_decimals(1)
                        .suffix(" m"),
                );
                slider_row(
                    ui,
                    "Depth",
                    egui::Slider::new(&mut b.size_z_m, lo..=hi)
                        .step_by(step)
                        .fixed_decimals(1)
                        .suffix(" m"),
                );
            }
            note(
                ui,
                "Pushes the Steam Frame's boundary lines and automatic cameras out to this size. Your real room setup isn't changed. Nothing warns you about walls inside it.",
            );
        }
    });
}

fn autoturn_page(ui: &mut egui::Ui, s: &mut Settings, v: &View) {
    ui.columns(2, |c| {
        let a = &mut s.autoturn;
        card(&mut c[0], icons::AUTOTURN, "Auto-turn", |ui| {
            ui.checkbox(&mut a.enabled, "Turn the world when I walk up to a wall");
            slider_row(ui, "Turn at", egui::Slider::new(&mut a.distance, 0.1..=1.0).step_by(0.05).fixed_decimals(2).suffix(" m"));
            ui.horizontal(|ui| {
                ui.label(body_muted("Style"));
                choice(ui, &mut a.style, &[(TurnStyle::Smooth, "Smooth"), (TurnStyle::Snap, "Snap")]);
            });
            if a.style == TurnStyle::Smooth {
                slider_row(ui, "Speed", egui::Slider::new(&mut a.speed_dps, 45.0..=900.0).step_by(15.0).suffix("°/s"));
            }
            note(ui, "Keep walking \"forward\" in the game and you walk along the wall in your room.");
        });
        if !v.wireless {
            card(&mut c[1], icons::CABLE, "Untwist the cable", |ui| {
                slider_row(ui, "After", egui::Slider::new(&mut a.untangle_turns, 0.5..=5.0).step_by(0.5).suffix(" turns"));
                note(ui, "Facing a wall with the cable twisted this much, auto-turn turns you the way that unwinds it.");
            });
        }
        warning_card(&mut c[1], s, v);
    });
}

// ── About: version, updates, release notes, help ──────────────────────

/// The footer's line when a newer version is waiting.
fn update_notice(u: &update::State, prefs: &rsp_core::settings::UpdatesCfg) -> Option<String> {
    if let Some(tag) = u.installed() {
        return Some(installed_text(tag));
    }
    let r = u.offered(prefs)?;
    Some(match &u.install {
        Install::Downloading { .. } | Install::Installing => format!("Installing {}…", r.tag),
        _ if r.prerelease => format!("Test build {} available", r.tag),
        _ => format!("RSPlayspace {} available", r.tag),
    })
}

fn installed_text(tag: &str) -> String {
    format!("{tag} is installed: it starts next time SteamVR starts RSPlayspace")
}

fn about_page(ui: &mut egui::Ui, s: &mut Settings, v: &View, out: &mut Vec<Action>) {
    ui.columns(2, |c| {
        card(&mut c[0], icons::UPDATE, "Updates", |ui| {
            // The version first: what a bug report needs.
            ui.horizontal(|ui| {
                ui.label(body_muted("Version"));
                ui.label(RichText::new(update::CURRENT).font(medium(SIZE_BODY)).color(FG_PRIMARY));
                if let Some(commit) = update::COMMIT {
                    ui.label(caption(&format!("commit {commit}")));
                }
            });
            updates_card(ui, s, v.update, out);
        });
        card(&mut c[0], icons::UPDATE, "Steam Frame and PC", |ui| {
            let r = ui
                .checkbox(&mut s.sync.enabled, "Sync settings between your Steam Frame and PC")
                .on_hover_text("While the Frame streams your PC, both copies of RSPlayspace find each other on your home network and keep your grab, turn and auto-turn settings and saved offsets the same. Nothing leaves your network. Where you stand (offsets in use, room, boundary) stays per device.");
            track(ui, "Sync settings", r);
            ui.label(body_muted(if v.sync.is_empty() { "Not connected" } else { v.sync }));
        });
        card(&mut c[1], icons::HELP, "Something wrong?", |ui| {
            ui.label(body_muted("Report it with your version filled in, and attach rsplayspace.log from the logs folder. It starts fresh each run, so grab it before restarting SteamVR."));
            ui.horizontal_wrapped(|ui| {
                let r = ui.button("Report a problem").on_hover_text("Opens a new GitHub issue in your browser");
                if track(ui, "Report a problem", r).clicked() {
                    out.push(Action::ReportProblem);
                }
                let r = ui.button("Open logs folder");
                if track(ui, "Open logs", r).clicked() {
                    out.push(Action::OpenLogs);
                }
            });
        });
        card(&mut c[1], icons::MOVE, "Desktop window", |ui| {
            let r = ui
                .checkbox(&mut s.window.with_steamvr, "Open it when SteamVR starts")
                .on_hover_text("RSPlayspace's window on your desktop, with these same pages. You can close it: RSPlayspace keeps running with SteamVR. Start RSPlayspace again to bring it back.");
            track(ui, "Desktop window", r);
        });
        card(&mut c[1], icons::NOTES, "What's new", |ui| {
            match update::NOTES.filter(|n| !n.trim().is_empty()) {
                Some(notes) => notes_ui(ui, notes),
                None => {
                    ui.label(body_muted("Release builds show their release notes here."));
                    let r = ui.button("All releases");
                    if track(ui, "All releases", r).clicked() {
                        out.push(Action::OpenReleasePage(update::RELEASES_URL.into()));
                    }
                }
            }
        });
    });
}

fn updates_card(ui: &mut egui::Ui, s: &mut Settings, u: &update::State, out: &mut Vec<Action>) {
    match u.mode {
        Mode::Dev => {
            ui.label(body_muted(
                "Local build: no update checks. Release builds ask GitHub for new versions.",
            ));
            return;
        }
        Mode::Steam => {
            ui.label(body_muted("Steam keeps RSPlayspace up to date."));
            return;
        }
        Mode::Github => {}
    }
    if let Some(v) = &u.updated {
        let r = ui.label(
            RichText::new(format!("Updated to v{v}"))
                .font(medium(SIZE_BODY + 1.0))
                .color(ACCENT),
        );
        track(ui, "Updated note", r);
    }
    match (u.offered(&s.updates).cloned(), &u.status) {
        _ if u.installed().is_some() => installed_ui(ui, u.installed().unwrap_or_default(), out),
        (Some(r), _) => available_ui(ui, s, u, &r, out),
        (None, update::Status::Checking) => {
            ui.label(body_muted("Checking…"));
        }
        (None, update::Status::Failed(_)) => {
            ui.label(body_muted(
                "Couldn't reach GitHub. RSPlayspace tries again later.",
            ));
        }
        (None, update::Status::UpToDate | update::Status::Available(_)) => {
            ui.label(body_muted("You're up to date."));
        }
        (None, update::Status::Idle) => {
            ui.label(body_muted("Not checked yet."));
        }
    }
    ui.add_space(2.0);
    let checking = u.status == update::Status::Checking;
    let r = ui.add_enabled(!checking, egui::Button::new("Check now"));
    if track(ui, "Check now", r).clicked() {
        out.push(Action::CheckUpdates);
    }
    let r = ui.checkbox(&mut s.updates.check, "Check at start and every 6 hours");
    track(ui, "Check automatically", r);
    let r = ui
        .checkbox(&mut s.updates.auto_install, "Install updates automatically")
        .on_hover_text("Downloads a newer version in the background, checks its SHA-256 and installs it. It starts the next time SteamVR starts RSPlayspace; it never restarts by itself.");
    track(ui, "Install automatically", r);
    let r = ui
        .checkbox(&mut s.updates.prereleases, "Include test builds")
        .on_hover_text(
            "Pre-release builds for testers. On by default when the build you run is one.",
        );
    track(ui, "Include test builds", r);
    note(
        ui,
        if s.updates.auto_install {
            "Asks GitHub which version is newest, then downloads it from GitHub, checks it and installs it for the next start."
        } else {
            "Only asks GitHub which version is newest. Nothing installs until you press Install."
        },
    );
}

/// Installed this run: it starts with the next start, or now on request.
fn installed_ui(ui: &mut egui::Ui, tag: &str, out: &mut Vec<Action>) {
    let r = ui.label(
        RichText::new(installed_text(tag))
            .font(medium(SIZE_BODY + 1.0))
            .color(ACCENT),
    );
    track(ui, "Installed note", r);
    let r = ui.button("Restart now").on_hover_text(
        "Downloaded from GitHub and checked (SHA-256). Closes RSPlayspace and starts the new version; your settings and offset are kept, the offset drops for a moment.",
    );
    if track(ui, "Restart", r).clicked() {
        out.push(Action::RestartForUpdate);
    }
}

/// A newer version: its notes, then Install (with progress) or its page.
fn available_ui(
    ui: &mut egui::Ui,
    s: &mut Settings,
    u: &update::State,
    r: &Release,
    out: &mut Vec<Action>,
) {
    let kind = if r.prerelease {
        "Test build"
    } else {
        "Version"
    };
    ui.label(
        RichText::new(format!("{kind} {} is available", r.tag))
            .font(medium(SIZE_BODY + 1.0))
            .color(ACCENT),
    );
    if !r.notes.trim().is_empty() {
        egui::CollapsingHeader::new(body_muted(&format!("What's new in {}", r.tag)))
            .id_source(("whats-new", r.tag.as_str()))
            .show(ui, |ui| notes_ui(ui, &r.notes));
    }
    let mb = |b: u64| b as f32 / (1024.0 * 1024.0);
    match &u.install {
        Install::Downloading { done, total } => {
            let (frac, text) = match total.filter(|t| *t > 0) {
                Some(t) => (
                    (*done as f32 / t as f32).clamp(0.0, 1.0),
                    format!("Downloading {:.1} / {:.1} MB", mb(*done), mb(t)),
                ),
                None => (0.0, format!("Downloading {:.1} MB", mb(*done))),
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .text(text)
                    .animate(total.is_none()),
            );
        }
        Install::Installing => {
            ui.add(egui::ProgressBar::new(1.0).text("Checking and installing…"));
        }
        // Shown by installed_ui instead.
        Install::Ready(_) => {}
        // Quietly: automatic installs try again at the next check.
        Install::Failed(e) if s.updates.auto_install => {
            ui.label(body_muted(&format!(
                "Couldn't install it yet ({e}). Nothing was changed; RSPlayspace tries again at the next check."
            )));
            update_buttons(ui, s, r, true, out);
        }
        Install::Failed(e) => {
            ui.label(
                RichText::new(format!("The update didn't finish: {e}"))
                    .size(SIZE_BODY)
                    .color(FG_PRIMARY),
            );
            note(ui, "Nothing was changed.");
            update_buttons(ui, s, r, true, out);
        }
        Install::Idle => update_buttons(ui, s, r, false, out),
    }
}

fn update_buttons(
    ui: &mut egui::Ui,
    s: &mut Settings,
    r: &Release,
    failed: bool,
    out: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        if r.exe_url.is_some() {
            let label = if failed { "Try again" } else { "Install update" };
            let b = ui.button(label).on_hover_text("Downloads the new version, checks its SHA-256 and swaps it in. You restart when it suits you.");
            if track(ui, "Install update", b).clicked() {
                out.push(Action::InstallUpdate);
            }
        }
        let b = ui.button("Release page");
        if track(ui, "Release page", b).clicked() {
            out.push(Action::OpenReleasePage(r.url.clone()));
        }
        let b = ui.button("Skip this version");
        if track(ui, "Skip this version", b).clicked() {
            s.updates.skipped = r.tag.clone();
        }
    });
    if r.exe_url.is_none() {
        note(ui, "This release can only be downloaded from its page.");
    }
}

/// Release notes (GitHub Markdown) as plain, readable text: headings
/// bold, bullets kept, emphasis markers dropped, links as their text.
/// Screenshot lines are for the release page and are skipped.
fn notes_ui(ui: &mut egui::Ui, md: &str) {
    for line in md.lines() {
        let t = line.trim_end();
        if t.trim_start().starts_with("![") {
            continue;
        }
        if t.is_empty() {
            ui.add_space(2.0);
            continue;
        }
        if let Some(h) = t.strip_prefix("## ").or_else(|| t.strip_prefix("### ")) {
            ui.add_space(4.0);
            ui.label(
                RichText::new(plain(h))
                    .font(medium(SIZE_BODY))
                    .color(FG_PRIMARY),
            );
        } else if let Some(b) = t
            .trim_start()
            .strip_prefix("- ")
            .or_else(|| t.trim_start().strip_prefix("* "))
        {
            ui.label(body_muted(&format!("•  {}", plain(b))));
        } else if t.starts_with("**") && t.ends_with("**") {
            ui.label(RichText::new(plain(t)).size(SIZE_BODY).color(FG_PRIMARY));
        } else {
            ui.label(body_muted(&plain(t)));
        }
    }
}

/// Markdown line → text: `**` and backticks dropped, `[text](url)` → text.
fn plain(md: &str) -> String {
    let mut out = String::new();
    let mut rest = md;
    while let Some(i) = rest.find('[') {
        let after = &rest[i + 1..];
        match after
            .find("](")
            .and_then(|j| after[j..].find(')').map(|k| (j, j + k)))
        {
            Some((j, end)) => {
                out.push_str(&rest[..i]);
                out.push_str(&after[..j]);
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[..=i]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.replace("**", "").replace('`', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_read_from_where_you_are() {
        assert_eq!(describe(&Offset::ZERO), "none");
        let o = Offset {
            pos: [-0.3, 0.0, 1.2],
            yaw: 0.0,
            ..Offset::ZERO
        };
        assert_eq!(describe(&o), "0.30 m right, 1.20 m forward");
    }

    #[test]
    fn every_tab_renders() {
        let ctx = egui::Context::default();
        install_style(&ctx);
        let mut page = Page::default();
        let mut s = Settings::default();
        s.offsets.profiles.push(rsp_core::settings::Profile {
            name: "desk".into(),
            offset: Offset {
                pos: [0.1, 0.0, 0.0],
                yaw: 0.0,
                ..Offset::ZERO
            },
        });
        let status = Status::default();
        let up = update::State::default();
        for t in Tab::ALL {
            page.tab = t;
            let v = View {
                status: &status,
                offset: Offset::ZERO,
                measuring_floor: false,
                headset: "index",
                self_recentering: false,
                wireless: false,
                steam_frame: false,
                preview_only: false,
                update: &up,
                sync: "Not connected",
                ovras_settings: true,
                ovras_autolaunch: Some(true),
                steamvr: true,
                dashboard_open: true,
            };
            let _ = ctx.run(Default::default(), |c| {
                page.show(c, &mut s, &v);
            });
        }
    }

    /// The dashboard tab driven like SteamVR's laser mouse: real egui
    /// frames, pointer moves and clicks at the controls' drawn spots.
    mod laser {
        use super::*;

        /// The dashboard's size in points (1500 × 900 px at 1.5).
        const SCREEN: egui::Vec2 = egui::vec2(1000.0, 600.0);

        struct Rig {
            ctx: egui::Context,
            page: Page,
            s: Settings,
            status: Status,
            update: update::State,
            ovras_autolaunch: Option<bool>,
            steamvr: bool,
            t: f64,
        }

        impl Rig {
            fn new() -> Rig {
                let ctx = egui::Context::default();
                install_style(&ctx);
                // Settings as a beta build's first start leaves them.
                let mut s = Settings::default();
                s.updates.migrate(true);
                let mut r = Rig {
                    ctx,
                    page: Page::default(),
                    s,
                    status: Status::default(),
                    update: update::State::default(),
                    ovras_autolaunch: Some(true),
                    steamvr: true,
                    t: 0.0,
                };
                r.frame(vec![]);
                r
            }

            fn frame(&mut self, events: Vec<egui::Event>) -> Vec<Action> {
                self.t += 1.0 / 60.0;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                    time: Some(self.t),
                    events,
                    ..Default::default()
                };
                let v = View {
                    status: &self.status,
                    offset: Offset::ZERO,
                    measuring_floor: false,
                    headset: "index",
                    self_recentering: false,
                    wireless: false,
                    steam_frame: false,
                    preview_only: false,
                    update: &self.update,
                    sync: "Not connected",
                    ovras_settings: true,
                    ovras_autolaunch: self.ovras_autolaunch,
                    steamvr: self.steamvr,
                    dashboard_open: self.steamvr,
                };
                let (page, s) = (&mut self.page, &mut self.s);
                let mut out = Vec::new();
                let _ = self.ctx.run(raw, |c| out = page.show(c, s, &v));
                out
            }

            /// Point at control `name` and pull the trigger (down, up).
            fn click(&mut self, name: &str) -> Vec<Action> {
                let r =
                    hit_rect(&self.ctx, name).unwrap_or_else(|| panic!("{name} isn't on screen"));
                let pos = r.center();
                let btn = |pressed| egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                let mut out = self.frame(vec![egui::Event::PointerMoved(pos)]);
                out.extend(self.frame(vec![btn(true)]));
                out.extend(self.frame(vec![btn(false)]));
                out.extend(self.frame(vec![]));
                out
            }
        }

        /// The desktop window before SteamVR runs: settings work, moving
        /// the playspace (which needs SteamVR) doesn't.
        #[test]
        fn without_steamvr_settings_work_and_moves_dont() {
            let mut r = Rig::new();
            r.steamvr = false;
            r.click("Left hand");
            assert!(!r.s.grab.left);
            assert_eq!(r.click("Lie down"), []);
            r.s.offsets.profiles.push(rsp_core::settings::Profile {
                name: "desk".into(),
                offset: Offset::ZERO,
            });
            r.click("Profiles");
            assert_eq!(r.click("Load 0"), []);
            assert_eq!(r.click("Delete 0"), [Action::DeleteProfile(0)]);
        }

        #[test]
        fn tabs_switch_pages() {
            let mut r = Rig::new();
            assert_eq!(r.page.tab, Tab::Move);
            r.click("Profiles");
            assert_eq!(r.page.tab, Tab::Profiles);
            r.click("Floor");
            assert_eq!(r.page.tab, Tab::Floor);
        }

        #[test]
        fn a_checkbox_changes_the_setting() {
            let mut r = Rig::new();
            assert!(r.s.grab.left);
            r.click("Left hand");
            assert!(!r.s.grab.left);
            r.click("Left hand");
            assert!(r.s.grab.left);
        }

        #[test]
        fn saving_a_profile_takes_the_typed_name() {
            let mut r = Rig::new();
            r.click("Profiles");
            // Save is disabled until there's a name.
            assert!(r.click("Save").is_empty());
            r.click("Name");
            r.frame(vec![egui::Event::Text("Desk ".into())]);
            let acts = r.click("Save");
            assert_eq!(acts, vec![Action::SaveProfile("Desk".into())]);
        }

        #[test]
        fn saved_profiles_load_and_delete_by_row() {
            let mut r = Rig::new();
            for n in ["A", "B"] {
                r.s.offsets.profiles.push(rsp_core::settings::Profile {
                    name: n.into(),
                    offset: Offset::ZERO,
                });
            }
            r.click("Profiles");
            assert_eq!(r.click("Load 1"), vec![Action::LoadProfile(1)]);
            assert_eq!(r.click("Delete 0"), vec![Action::DeleteProfile(0)]);
        }

        #[test]
        fn ovras_buttons_ask_the_app() {
            let mut r = Rig::new();
            r.click("Profiles");
            assert_eq!(r.click("Stop OVRAS"), vec![Action::StopOvrasAutolaunch]);
            assert_eq!(r.click("Import OVRAS"), vec![Action::ImportOvras]);
            // Once it no longer auto-starts, the warning and its button go.
            r.ovras_autolaunch = Some(false);
            r.frame(vec![]);
            r.ctx.data_mut(|d| {
                d.remove::<egui::Rect>(egui::Id::new(("hit", "Stop OVRAS".to_string())))
            });
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Stop OVRAS").is_none());
        }

        /// A GitHub build that found `v9.9.9` with an in-app download.
        fn found(r: &mut Rig) -> Release {
            let rel = Release {
                tag: "v9.9.9".into(),
                url: format!("{}/tag/v9.9.9", update::RELEASES_URL),
                prerelease: true,
                notes: "## New\n- a thing\n![shot](https://example/x.png)".into(),
                exe_url: Some("https://github.com/rsvr-apps/RSPlayspace/releases/download/v9.9.9/x.exe".into()),
                sha_url: Some("https://github.com/rsvr-apps/RSPlayspace/releases/download/v9.9.9/x.exe.sha256".into()),
            };
            r.update = update::State {
                mode: Mode::Github,
                status: update::Status::Available(rel.clone()),
                install: Install::Idle,
                updated: None,
            };
            r.frame(vec![]);
            rel
        }

        fn forget(r: &mut Rig, name: &str) {
            r.ctx
                .data_mut(|d| d.remove::<egui::Rect>(egui::Id::new(("hit", name.to_string()))));
        }

        #[test]
        fn about_tab_renders_and_its_buttons_ask_the_app() {
            let mut r = Rig::new();
            r.click("About");
            assert_eq!(r.page.tab, Tab::About);
            // Help works in every build.
            assert_eq!(r.click("Report a problem"), vec![Action::ReportProblem]);
            assert_eq!(r.click("Open logs"), vec![Action::OpenLogs]);
            assert!(r.s.window.with_steamvr, "opens with SteamVR by default");
            r.click("Desktop window");
            assert!(!r.s.window.with_steamvr);
            if update::NOTES.is_none() {
                // Below the fold: scroll down to it.
                let over = hit_rect(&r.ctx, "Desktop window").unwrap().center();
                r.frame(vec![
                    egui::Event::PointerMoved(over),
                    egui::Event::Scroll(egui::vec2(0.0, -400.0)),
                ]);
                for _ in 0..30 {
                    r.frame(vec![]);
                }
                assert_eq!(
                    r.click("All releases"),
                    vec![Action::OpenReleasePage(update::RELEASES_URL.into())]
                );
            }
            // A local build has no update buttons.
            assert!(hit_rect(&r.ctx, "Check now").is_none());

            let rel = found(&mut r);
            assert_eq!(r.click("Check now"), vec![Action::CheckUpdates]);
            assert_eq!(r.click("Install update"), vec![Action::InstallUpdate]);
            assert_eq!(
                r.click("Release page"),
                vec![Action::OpenReleasePage(rel.url.clone())]
            );
            assert!(
                r.s.updates.prereleases,
                "a beta build follows the test-build channel"
            );
            r.click("Include test builds");
            assert!(!r.s.updates.prereleases);
            assert!(r.s.updates.auto_install, "plug & play by default");
            r.click("Install automatically");
            assert!(!r.s.updates.auto_install);
            r.click("Check automatically");
            assert!(!r.s.updates.check);
        }

        #[test]
        fn install_progress_then_restart() {
            let mut r = Rig::new();
            r.click("About");
            found(&mut r);
            r.update.install = Install::Downloading {
                done: 3 << 20,
                total: Some(6 << 20),
            };
            forget(&mut r, "Install update");
            r.frame(vec![]);
            r.frame(vec![]);
            assert!(
                hit_rect(&r.ctx, "Install update").is_none(),
                "no second install while downloading"
            );
            r.update.install = Install::Ready("v9.9.9".into());
            r.frame(vec![]);
            assert_eq!(r.click("Restart"), vec![Action::RestartForUpdate]);
        }

        #[test]
        fn installed_by_itself_says_when_it_starts_and_restart_now_works() {
            let mut r = Rig::new();
            found(&mut r);
            // The background install finished: no click was needed.
            r.update.install = Install::Ready("v9.9.9".into());
            r.frame(vec![]);
            assert_eq!(
                update_notice(&r.update, &r.s.updates).as_deref(),
                Some("v9.9.9 is installed: it starts next time SteamVR starts RSPlayspace")
            );
            // From any tab the footer leads to About, which says the same
            // and offers Restart now (the app never restarts by itself).
            r.click("Floor");
            r.click("Update notice");
            assert_eq!(r.page.tab, Tab::About);
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Installed note").is_some());
            assert!(hit_rect(&r.ctx, "Install update").is_none());
            assert_eq!(r.click("Restart"), vec![Action::RestartForUpdate]);
            // A later check (status back to Checking) still shows it.
            r.update.status = update::Status::Checking;
            forget(&mut r, "Restart");
            r.frame(vec![]);
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Restart").is_some());
            assert!(update_notice(&r.update, &r.s.updates).is_some());
        }

        #[test]
        fn a_failed_automatic_install_is_shown_quietly_with_try_again() {
            let mut r = Rig::new();
            r.click("About");
            found(&mut r);
            r.update.install = Install::Failed("download is damaged (checksum mismatch)".into());
            forget(&mut r, "Install update");
            r.frame(vec![]);
            r.frame(vec![]);
            // The footer just says it's available (no alarm), and the
            // card keeps a manual Try again.
            assert_eq!(
                update_notice(&r.update, &r.s.updates).as_deref(),
                Some("Test build v9.9.9 available")
            );
            assert_eq!(r.click("Install update"), vec![Action::InstallUpdate]);
        }

        #[test]
        fn updated_to_is_said_once_then_goes() {
            let mut r = Rig::new();
            r.update = update::State {
                mode: Mode::Github,
                status: update::Status::UpToDate,
                install: Install::Idle,
                updated: Some("0.1.0-beta.4".into()),
            };
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Update notice").is_some());
            r.click("Update notice");
            assert_eq!(r.page.tab, Tab::About);
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Updated note").is_some());
            // Seen: the footer stops saying it (About still does this run).
            r.click("Move");
            forget(&mut r, "Update notice");
            r.frame(vec![]);
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Update notice").is_none());
        }

        #[test]
        fn the_footer_says_an_update_is_waiting_and_skip_hides_it() {
            let mut r = Rig::new();
            assert!(hit_rect(&r.ctx, "Update notice").is_none());
            found(&mut r);
            // From any tab, the notice leads to About.
            r.click("Floor");
            r.click("Update notice");
            assert_eq!(r.page.tab, Tab::About);
            assert!(r.click("Skip this version").is_empty());
            assert_eq!(r.s.updates.skipped, "v9.9.9");
            forget(&mut r, "Update notice");
            forget(&mut r, "Install update");
            r.frame(vec![]);
            r.frame(vec![]);
            assert!(hit_rect(&r.ctx, "Update notice").is_none());
            assert!(hit_rect(&r.ctx, "Install update").is_none());
        }

        #[test]
        fn steam_builds_leave_updates_to_steam() {
            let mut r = Rig::new();
            r.update.mode = Mode::Steam;
            r.click("About");
            assert!(hit_rect(&r.ctx, "Check now").is_none());
            assert!(hit_rect(&r.ctx, "Report a problem").is_some());
        }
    }

    #[test]
    fn release_notes_read_as_text() {
        assert_eq!(
            plain("**Grab** `x` [openvr#1939](https://github.com/x) ok"),
            "Grab x openvr#1939 ok"
        );
        assert_eq!(plain("a [b c"), "a [b c");
        assert_eq!(plain("[a](b)[c](d)"), "ac");
    }
}
