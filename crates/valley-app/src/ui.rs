//! Native `eframe` / `egui` / `egui_plot` UI, 3D viewport interaction, minimap,
//! person inspector, 4-tab macro/economic analytics, and `--screenshot` automation.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{
    self, Align2, CentralPanel, Color32, ColorImage, CornerRadius, FontId, Frame as UiFrame, Id,
    Key, Margin, Panel, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle,
    TextureOptions, Ui, Vec2,
};
use eframe::egui_wgpu;
use egui_plot::{Bar, BarChart, FilledArea, Legend, Line, Plot, PlotPoints};
use glam::{Vec2 as GVec2, Vec3};
use valley_core::units::MINUTES_PER_DAY;

use crate::camera::Camera;
use crate::renderer::{
    SizedValleyCallback, ValleyGpuState, build_frame_data, build_terrain_upload,
    interpolated_person_pos,
};
use crate::season::{crop_name, group_rgb_u8, season_name};
use crate::settings::RunSettings;
use crate::sim_thread::{SimCommand, SimHandle, SimMessage};
use crate::snapshot::{
    FollowedDetail, LiveSnapshot, MINIMAP_SIZE, StaticWorld, age_label, death_cause_label,
    reason_label, task_label,
};

// Warm daylight sandstone palette (harmonized with `valley-video`).
const PANEL_BG: Color32 = Color32::from_rgb(242, 236, 226);
const CARD_BG: Color32 = Color32::from_rgb(233, 225, 212);
const CARD_INNER: Color32 = Color32::from_rgb(248, 244, 237);
const BORDER_COL: Color32 = Color32::from_rgb(194, 180, 158);
const INK_MAIN: Color32 = Color32::from_rgb(40, 34, 28);
const INK_MUTED: Color32 = Color32::from_rgb(104, 92, 78);
const ACCENT_TEAL: Color32 = Color32::from_rgb(42, 118, 128);
const ACCENT_TERRA: Color32 = Color32::from_rgb(176, 82, 45);
const ACCENT_OCHRE: Color32 = Color32::from_rgb(172, 128, 38);
const ACCENT_MOSS: Color32 = Color32::from_rgb(68, 124, 68);
const ACCENT_PLUM: Color32 = Color32::from_rgb(138, 72, 112);
const ACCENT_COBALT: Color32 = Color32::from_rgb(62, 92, 152);
const ACCENT_RUST: Color32 = Color32::from_rgb(158, 56, 62);

const SPEED_PRESETS: [(&str, f64); 8] = [
    ("1 min/s", 1.0),
    ("10 min/s", 10.0),
    ("1 hr/s", 60.0),
    ("6 hr/s", 360.0),
    ("1 day/s", 1_440.0),
    ("1 wk/s", 10_080.0),
    ("1 mo/s", 43_200.0),
    ("Max", f64::INFINITY),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnalyticsTab {
    Macroeconomy,
    FoodSurvival,
    Demographics,
    SkillsRelations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialPanel {
    None,
    Macro,
    Person,
}

pub struct ScreenshotConfig {
    pub path: PathBuf,
    pub sim_days: u32,
    pub hour: Option<u32>,
    pub open_panel: InitialPanel,
}

struct ScreenshotState {
    cfg: ScreenshotConfig,
    ff_sent: bool,
    ff_done: bool,
    settle_frames: u32,
    request_sent: bool,
    captured: Arc<Mutex<Option<Arc<ColorImage>>>>,
}

pub struct ValleyApp {
    sim: SimHandle,
    target_is_srgb: bool,
    world: Option<StaticWorld>,
    terrain_upload: Option<Arc<Vec<f32>>>,
    minimap_tex: Option<TextureHandle>,
    snap: Option<LiveSnapshot>,
    status_text: String,
    error_text: Option<String>,
    camera: Camera,
    paused: bool,
    speed_idx: usize,
    display_minute: f64,
    last_snap_minute: i64,
    last_frame_time: Instant,
    start_time: Instant,
    fps_ewma: f32,
    followed_id: Option<usize>,
    show_person_panel: bool,
    show_analytics_panel: bool,
    analytics_tab: AnalyticsTab,
    show_new_run_modal: bool,
    draft_settings: RunSettings,
    active_settings: RunSettings,
    screenshot: Option<ScreenshotState>,
}

impl ValleyApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_settings: RunSettings,
        screenshot: Option<ScreenshotConfig>,
    ) -> Self {
        let mut target_is_srgb = false;
        if let Some(rs) = &cc.wgpu_render_state {
            target_is_srgb = rs.target_format.is_srgb();
            let gpu_state = ValleyGpuState::new(rs);
            rs.renderer.write().callback_resources.insert(gpu_state);
        }

        apply_theme(&cc.egui_ctx);

        let is_screenshot = screenshot.is_some();
        let initial_speed_idx = 2; // 1 hr/s default live speed
        let start_paused = is_screenshot;
        let sim = SimHandle::spawn(
            initial_settings,
            start_paused,
            SPEED_PRESETS[initial_speed_idx].1,
        );

        let (show_person, show_analytics, tab) = match screenshot.as_ref().map(|s| s.open_panel) {
            Some(InitialPanel::Macro) => (false, true, AnalyticsTab::Macroeconomy),
            Some(InitialPanel::Person) => (true, false, AnalyticsTab::Macroeconomy),
            _ => (false, false, AnalyticsTab::Macroeconomy),
        };

        let ss_state = screenshot.map(|cfg| ScreenshotState {
            cfg,
            ff_sent: false,
            ff_done: false,
            settle_frames: 0,
            request_sent: false,
            captured: Arc::new(Mutex::new(None)),
        });

        Self {
            sim,
            target_is_srgb,
            world: None,
            terrain_upload: None,
            minimap_tex: None,
            snap: None,
            status_text: "Initializing valley simulation...".to_string(),
            error_text: None,
            camera: Camera::for_valley(initial_settings.world_km as f32 * 1000.0, 12.0),
            paused: start_paused,
            speed_idx: initial_speed_idx,
            display_minute: 0.0,
            last_snap_minute: 0,
            last_frame_time: Instant::now(),
            start_time: Instant::now(),
            fps_ewma: 60.0,
            followed_id: None,
            show_person_panel: show_person,
            show_analytics_panel: show_analytics,
            analytics_tab: tab,
            show_new_run_modal: false,
            draft_settings: initial_settings,
            active_settings: initial_settings,
            screenshot: ss_state,
        }
    }

    fn drain_sim_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.sim.rx.try_recv() {
            match msg {
                SimMessage::Status(s) => self.status_text = s,
                SimMessage::Error(e) => self.error_text = Some(e),
                SimMessage::WorldReady { world, snapshot } => {
                    self.error_text = None;
                    self.status_text.clear();
                    self.camera = Camera::for_valley(world.valley_size_m, world.mean_height_m);
                    self.terrain_upload = Some(build_terrain_upload(&world));
                    let img = ColorImage::from_rgba_unmultiplied(
                        [MINIMAP_SIZE, MINIMAP_SIZE],
                        &world.minimap_rgba,
                    );
                    self.minimap_tex = Some(ctx.load_texture(
                        format!("valley-minimap-{}", world.run_id),
                        img,
                        TextureOptions::LINEAR,
                    ));
                    self.display_minute = snapshot.minute as f64;
                    self.last_snap_minute = snapshot.minute;
                    self.followed_id = None;
                    self.world = Some(*world);
                    self.snap = Some(*snapshot);
                }
                SimMessage::Snapshot(snapshot) => {
                    let m = snapshot.minute;
                    if m != self.last_snap_minute
                        || self.paused
                        || (self.display_minute - m as f64).abs() > 4.0
                    {
                        self.display_minute = m as f64;
                        self.last_snap_minute = m;
                    }
                    self.snap = Some(*snapshot);
                }
                SimMessage::FastForwardDone(snapshot) => {
                    self.display_minute = snapshot.minute as f64;
                    self.last_snap_minute = snapshot.minute;
                    // For `--open-panel person`, auto-select and zoom onto a living person near activity.
                    if let Some(ss) = self.screenshot.as_mut() {
                        if ss.cfg.open_panel == InitialPanel::Person {
                            let hut_positions: Vec<Vec3> = snapshot
                                .huts
                                .iter()
                                .filter(|h| !h.abandoned && h.logs > 0)
                                .map(|h| Vec3::from_array(h.world_pos))
                                .collect();
                            let target_person = snapshot
                                .persons
                                .iter()
                                .filter(|p| p.group_id.is_some())
                                .min_by(|a, b| {
                                    let da = hut_positions
                                        .iter()
                                        .map(|hp| {
                                            hp.distance_squared(Vec3::from_array(a.world_pos))
                                        })
                                        .fold(f32::INFINITY, f32::min);
                                    let db = hut_positions
                                        .iter()
                                        .map(|hp| {
                                            hp.distance_squared(Vec3::from_array(b.world_pos))
                                        })
                                        .fold(f32::INFINITY, f32::min);
                                    da.total_cmp(&db)
                                })
                                .or_else(|| snapshot.persons.first());
                            if let Some(p) = target_person {
                                self.followed_id = Some(p.id);
                                self.sim.send(SimCommand::SetFollowed(Some(p.id)));
                                self.camera.focus_closeup(Vec3::from_array(p.world_pos));
                                self.camera.follow_lock = true;
                            }
                        } else if let Some(g) = snapshot.groups.first() {
                            // Wide scenic valley angle framing active camps nicely.
                            let gp = Vec3::from_array(g.flag_pos);
                            self.camera.target = gp.lerp(self.camera.target, 0.55);
                            self.camera.distance =
                                (self.camera.valley_size_m * 0.42).clamp(240.0, 2_200.0);
                            self.camera.pitch = 0.52;
                            self.camera.yaw = 0.42;
                        }
                        ss.ff_done = true;
                        ss.settle_frames = 0;
                    }
                    self.snap = Some(*snapshot);
                }
            }
        }
    }

    fn handle_screenshot_driver(&mut self, ctx: &egui::Context) {
        let Some(ss) = self.screenshot.as_mut() else {
            return;
        };
        if self.world.is_none() || self.snap.is_none() {
            return;
        }
        if !ss.ff_sent {
            ss.ff_sent = true;
            let extra_minutes = i64::from(ss.cfg.hour.unwrap_or(12).min(23)) * 60;
            if ss.cfg.sim_days == 0 && extra_minutes == 0 {
                ss.ff_done = true;
            } else {
                self.sim.send(SimCommand::FastForwardDays {
                    days: ss.cfg.sim_days,
                    extra_minutes,
                });
            }
            return;
        }
        if !ss.ff_done {
            return;
        }
        // Wait for followed-person detail snapshot when person panel requested.
        if ss.cfg.open_panel == InitialPanel::Person
            && let Some(fid) = self.followed_id
            && self
                .snap
                .as_ref()
                .and_then(|s| s.followed.as_ref())
                .map(|f| f.id)
                != Some(fid)
        {
            return;
        }
        // Check if captured screenshot arrived.
        let maybe_img = ss.captured.lock().ok().and_then(|mut g| g.take());
        if let Some(img) = maybe_img {
            let w = img.resolution()[0] as u32;
            let h = img.resolution()[1] as u32;
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            for px in img.pixels() {
                rgba.extend_from_slice(&[px.r(), px.g(), px.b(), px.a()]);
            }
            if let Some(parent) = ss.cfg.path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            image::save_buffer(&ss.cfg.path, &rgba, w, h, image::ColorType::Rgba8)
                .unwrap_or_else(|e| eprintln!("Failed to save screenshot {:?}: {e}", ss.cfg.path));
            self.sim.send(SimCommand::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        ss.settle_frames += 1;
        if ss.settle_frames >= 5 && !ss.request_sent {
            ss.request_sent = true;
            let slot = Arc::clone(&ss.captured);
            let ctx_cb = ctx.clone();
            ctx.request_screenshot(move |img| {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(img);
                }
                ctx_cb.request_repaint();
            });
        }
    }

    fn set_followed(&mut self, id: Option<usize>) {
        self.followed_id = id;
        self.sim.send(SimCommand::SetFollowed(id));
        if id.is_some() {
            self.show_person_panel = true;
        } else {
            self.camera.follow_lock = false;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, dt: f32) {
        if ctx.egui_wants_keyboard_input() || self.show_new_run_modal {
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(Key::Space) {
                self.paused = !self.paused;
                self.sim.send(SimCommand::SetPaused(self.paused));
            }
            if i.key_pressed(Key::Period) {
                self.paused = true;
                self.sim.send(SimCommand::SetPaused(true));
                self.sim.send(SimCommand::StepMinute);
            }
            if i.key_pressed(Key::R)
                && let Some(world) = &self.world
            {
                self.camera.reset(world.mean_height_m);
            }
            if i.key_pressed(Key::F) && self.followed_id.is_some() {
                self.camera.follow_lock = !self.camera.follow_lock;
            }
            let pan_speed = self.camera.distance * 0.85 * dt;
            let mut right = 0.0;
            let mut fwd = 0.0;
            if i.key_down(Key::W) || i.key_down(Key::ArrowUp) {
                fwd += pan_speed;
            }
            if i.key_down(Key::S) || i.key_down(Key::ArrowDown) {
                fwd -= pan_speed;
            }
            if i.key_down(Key::D) || i.key_down(Key::ArrowRight) {
                right += pan_speed;
            }
            if i.key_down(Key::A) || i.key_down(Key::ArrowLeft) {
                right -= pan_speed;
            }
            if right != 0.0 || fwd != 0.0 {
                self.camera.follow_lock = false;
                self.camera.pan_ground(right, fwd);
            }
            let orbit_speed = 1.6 * dt;
            if i.key_down(Key::Q) {
                self.camera.orbit(-orbit_speed, 0.0);
            }
            if i.key_down(Key::E) {
                self.camera.orbit(orbit_speed, 0.0);
            }
        });
    }

    fn draw_top_bar(&mut self, ui: &mut Ui) {
        Panel::top("top-playback-bar")
            .frame(
                UiFrame::new()
                    .fill(CARD_BG)
                    .inner_margin(Margin::symmetric(10, 6))
                    .stroke(Stroke::new(1.0, BORDER_COL)),
            )
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
                // Row 1: Controls & panel toggles.
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("New Run").strong()).clicked() {
                        self.draft_settings = self.active_settings;
                        self.show_new_run_modal = true;
                    }
                    ui.separator();

                    let play_label = if self.paused { "▶ Play" } else { "⏸ Pause" };
                    if ui.button(RichText::new(play_label).strong()).clicked() {
                        self.paused = !self.paused;
                        self.sim.send(SimCommand::SetPaused(self.paused));
                    }
                    if ui
                        .button("Step +1m")
                        .on_hover_text("Step one minute (.)")
                        .clicked()
                    {
                        self.paused = true;
                        self.sim.send(SimCommand::SetPaused(true));
                        self.sim.send(SimCommand::StepMinute);
                    }

                    ui.separator();
                    for (idx, (label, speed)) in SPEED_PRESETS.iter().enumerate() {
                        let selected = self.speed_idx == idx;
                        if ui.selectable_label(selected, *label).clicked() {
                            self.speed_idx = idx;
                            self.sim.send(SimCommand::SetSpeed(*speed));
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Reset (R)").clicked()
                            && let Some(w) = &self.world
                        {
                            self.camera.reset(w.mean_height_m);
                        }
                        if self.followed_id.is_some() {
                            ui.toggle_value(&mut self.camera.follow_lock, "Lock");
                        }
                        ui.toggle_value(&mut self.show_person_panel, "Person");
                        ui.toggle_value(&mut self.show_analytics_panel, "Analytics");
                    });
                });

                // Row 2: Live clock, valley status & telemetry.
                if let Some(snap) = &self.snap {
                    ui.horizontal(|ui| {
                        let hh = snap.minute_of_day / 60;
                        let mm = snap.minute_of_day % 60;
                        let sname = season_name(snap.season);
                        let hcrop = crop_name(snap.hazel_crop);
                        let bcrop = crop_name(snap.berry_crop);
                        ui.label(
                            RichText::new(format!(
                                "Day {} · {:02}:{:02} · Yr {} {} · Hazel: {} · Berries: {}",
                                snap.day + 1,
                                hh,
                                mm,
                                snap.year + 1,
                                sname,
                                hcrop,
                                bcrop
                            ))
                            .strong()
                            .color(INK_MAIN),
                        );
                        ui.separator();
                        ui.label(
                            RichText::new(format!(
                                "Alive {} ({} u15) · B {} · D {} · Grps {} · Huts {}/{}",
                                snap.living,
                                snap.under_15,
                                snap.births_total,
                                snap.deaths_total,
                                snap.active_groups,
                                snap.whole_huts,
                                snap.total_huts
                            ))
                            .color(INK_MAIN),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{:.0} FPS · {:.2} d/s",
                                    self.fps_ewma, snap.actual_days_per_sec
                                ))
                                .monospace()
                                .color(INK_MUTED),
                            );
                        });
                    });
                }
            });
    }

    fn draw_person_panel(&mut self, ui: &mut Ui) {
        if !self.show_person_panel {
            return;
        }
        Panel::right("person-inspector")
            .default_size(310.0)
            .resizable(true)
            .frame(
                UiFrame::new()
                    .fill(PANEL_BG)
                    .inner_margin(Margin::same(10))
                    .stroke(Stroke::new(1.0, BORDER_COL)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(RichText::new("Person Inspector").color(INK_MAIN).size(16.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            self.show_person_panel = false;
                        }
                        if self.followed_id.is_some() && ui.small_button("Clear").clicked() {
                            self.set_followed(None);
                        }
                    });
                });
                ui.separator();

                let detail_opt = self.snap.as_ref().and_then(|s| s.followed.clone());
                let Some(d) = detail_opt else {
                    ui.label(
                        RichText::new("Click a person in the 3D valley, Skill Triangle, or Relationship Graph to inspect.")
                            .color(INK_MUTED),
                    );
                    return;
                };

                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.render_person_detail(ui, &d);
                });
            });
    }

    fn render_person_detail(&mut self, ui: &mut Ui, d: &FollowedDetail) {
        let [gr, gg, gb] = group_rgb_u8(d.group_id);
        let group_col = Color32::from_rgb(gr, gg, gb);
        let yrs = d.age_milli / 1_000;
        let months = ((d.age_milli % 1_000) * 12) / 1_000;

        ui.horizontal(|ui| {
            let (badge_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            ui.painter()
                .circle_filled(badge_rect.center(), 6.0, group_col);
            ui.label(
                RichText::new(format!("Forager {}", d.id + 1))
                    .strong()
                    .size(16.0)
                    .color(INK_MAIN),
            );
            let grp_label = d
                .group_id
                .map_or("Ungrouped".to_string(), |g| format!("Group {}", g + 1));
            ui.label(RichText::new(grp_label).color(group_col).strong());
        });
        ui.label(
            RichText::new(format!(
                "{} · {}y {}m · {}",
                age_label(d.sex, d.age_milli),
                yrs,
                months,
                if d.alive {
                    "Alive".to_string()
                } else {
                    let causes: Vec<&str> = d
                        .death_causes
                        .iter()
                        .copied()
                        .map(death_cause_label)
                        .collect();
                    if causes.is_empty() {
                        "Deceased".to_string()
                    } else {
                        format!("Deceased ({})", causes.join(", "))
                    }
                }
            ))
            .color(if d.alive { INK_MUTED } else { ACCENT_RUST }),
        );

        ui.add_space(6.0);
        card(ui, |ui| {
            kv_row(ui, "Task", task_label(d.task));
            kv_row(ui, "Reason", reason_label(d.reason));
            kv_row(ui, "Route", &d.route_desc);
        });

        ui.add_space(6.0);
        card(ui, |ui| {
            ui.label(RichText::new("Needs & Stores").strong().color(INK_MAIN));
            bar_row(
                ui,
                "Energy",
                (d.energy_kcal as f32 / d.reserve_max_kcal as f32).clamp(0.0, 1.0),
                format!("{} / {} kcal", d.energy_kcal, d.reserve_max_kcal),
                ACCENT_MOSS,
            );
            bar_row(
                ui,
                "Thirst",
                (d.water_deficit_ml as f32 / d.thirst_fatal_ml as f32).clamp(0.0, 1.0),
                format!(
                    "{} / {} ml{}",
                    d.water_deficit_ml,
                    d.thirst_fatal_ml,
                    if d.water_deficit_ml >= d.thirst_urgent_ml {
                        " (!)"
                    } else {
                        ""
                    }
                ),
                ACCENT_COBALT,
            );
            bar_row(
                ui,
                "Load",
                (d.load_kg as f32 / d.load_cap_kg as f32).clamp(0.0, 1.0),
                format!(
                    "{} / {} kg ({} kcal, {} kg wood)",
                    d.load_kg, d.load_cap_kg, d.carried_food_kcal, d.carried_wood_kg
                ),
                ACCENT_OCHRE,
            );
            bar_row(
                ui,
                "Nut store",
                (d.store_days as f32 / 30.0).clamp(0.0, 1.0),
                format!("{} kcal (~{} d)", d.store_kcal, d.store_days),
                ACCENT_TERRA,
            );
        });

        ui.add_space(6.0);
        card(ui, |ui| {
            ui.label(RichText::new("Body & Big Five").strong().color(INK_MAIN));
            ui.label(
                RichText::new(format!(
                    "{} cm · {} kg · {} kg grip",
                    d.height_cm, d.weight_kg, d.grip_kg
                ))
                .color(INK_MUTED),
            );
            for (name, val) in [
                ("Openness", d.traits[0]),
                ("Conscient.", d.traits[1]),
                ("Extraversion", d.traits[2]),
                ("Agreeable.", d.traits[3]),
                ("Neuroticism", d.traits[4]),
            ] {
                signed_bar_row(ui, name, (val as f32 / 3_000.0).clamp(-1.0, 1.0));
            }
        });

        ui.add_space(6.0);
        card(ui, |ui| {
            ui.label(RichText::new("Family").strong().color(INK_MAIN));
            kv_row(
                ui,
                "Partner",
                &d.partner_id
                    .map_or("—".to_string(), |i| format!("Forager {}", i + 1)),
            );
            let parents = format!(
                "{} / {}",
                d.mother_id
                    .map_or("—".to_string(), |i| format!("F{}", i + 1)),
                d.father_id
                    .map_or("—".to_string(), |i| format!("F{}", i + 1))
            );
            kv_row(ui, "Parents (M/F)", &parents);
            kv_row(ui, "Living children", &d.living_children.to_string());
            let mut flags = Vec::new();
            if d.pregnant {
                flags.push("Pregnant");
            }
            if d.nursing {
                flags.push("Carrying/Nursing");
            }
            if let Some(cid) = d.carried_by {
                ui.label(
                    RichText::new(format!("Carried by Forager {}", cid + 1))
                        .color(ACCENT_TEAL)
                        .small(),
                );
            }
            if !flags.is_empty() {
                ui.label(RichText::new(flags.join(" · ")).color(ACCENT_PLUM).small());
            }
        });

        ui.add_space(6.0);
        card(ui, |ui| {
            ui.label(RichText::new("Skills & Tools").strong().color(INK_MAIN));
            kv_row(
                ui,
                "Foraging",
                &format!(
                    "{} (talent {:+.1})",
                    d.forage_skill,
                    d.forage_talent as f32 / 1000.0
                ),
            );
            kv_row(
                ui,
                "Wood",
                &format!(
                    "{} (talent {:+.1})",
                    d.wood_skill,
                    d.wood_talent as f32 / 1000.0
                ),
            );
            kv_row(
                ui,
                "Craft",
                &format!(
                    "{} (talent {:+.1})",
                    d.craft_skill,
                    d.craft_talent as f32 / 1000.0
                ),
            );
            let axe_txt = if d.has_axe {
                format!(
                    "Axe ({} logs left){}",
                    d.axe_logs_left,
                    if d.has_spare_axe { " + spare" } else { "" }
                )
            } else {
                "No axe".to_string()
            };
            kv_row(ui, "Tool", &axe_txt);
            for (bit, name) in [(0, "Flaked"), (1, "Tranchet"), (2, "Ground")] {
                let status = if (d.axe_known_mask & (1 << bit)) != 0 {
                    format!("Known ({})", d.axe_proficiency[bit])
                } else if (d.axe_ideas_mask & (1 << bit)) != 0 {
                    "Idea".to_string()
                } else {
                    "—".to_string()
                };
                kv_row(ui, name, &status);
            }
        });

        ui.add_space(6.0);
        let mut jump_to: Option<usize> = None;
        card(ui, |ui| {
            ui.label(
                RichText::new(format!(
                    "Social Ties ({} known, {} close)",
                    d.total_ties, d.close_ties
                ))
                .strong()
                .color(INK_MAIN),
            );
            for t in &d.top_ties {
                ui.horizontal(|ui| {
                    let lbl = format!(
                        "F{}{}",
                        t.other_id + 1,
                        if t.other_alive { "" } else { " †" }
                    );
                    if ui.small_button(lbl).clicked() {
                        jump_to = Some(t.other_id);
                    }
                    ui.label(
                        RichText::new(format!(
                            "fam {} · cr {} · gr {}",
                            t.familiarity, t.credit, t.grievance
                        ))
                        .small()
                        .color(if t.grievance > 20 {
                            ACCENT_RUST
                        } else {
                            INK_MUTED
                        }),
                    );
                });
            }
        });
        if let Some(target) = jump_to {
            self.set_followed(Some(target));
        }
    }

    fn draw_analytics_panel(&mut self, ui: &mut Ui) {
        if !self.show_analytics_panel {
            return;
        }
        Panel::bottom("analytics-panel")
            .default_size(255.0)
            .resizable(true)
            .frame(
                UiFrame::new()
                    .fill(PANEL_BG)
                    .inner_margin(Margin::symmetric(10, 8))
                    .stroke(Stroke::new(1.0, BORDER_COL)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (tab, label) in [
                        (AnalyticsTab::Macroeconomy, "Macroeconomy"),
                        (AnalyticsTab::FoodSurvival, "Food & Survival"),
                        (AnalyticsTab::Demographics, "People & Demographics"),
                        (AnalyticsTab::SkillsRelations, "Skills & Relationships"),
                    ] {
                        if ui
                            .selectable_label(self.analytics_tab == tab, label)
                            .clicked()
                        {
                            self.analytics_tab = tab;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            self.show_analytics_panel = false;
                        }
                    });
                });
                ui.separator();

                let (clicked_pid, clicked_pos) = {
                    let Some(snap) = &self.snap else {
                        ui.label("Waiting for first snapshot...");
                        return;
                    };

                    match self.analytics_tab {
                        AnalyticsTab::Macroeconomy => {
                            draw_macro_tab(ui, snap);
                            (None, None)
                        }
                        AnalyticsTab::FoodSurvival => {
                            draw_food_tab(ui, snap);
                            (None, None)
                        }
                        AnalyticsTab::Demographics => {
                            draw_demographics_tab(ui, snap);
                            (None, None)
                        }
                        AnalyticsTab::SkillsRelations => {
                            let clicked = draw_skills_relations_tab(ui, snap, self.followed_id);
                            let pos = clicked.and_then(|pid| {
                                snap.persons
                                    .iter()
                                    .find(|p| p.id == pid)
                                    .map(|p| Vec3::from_array(p.world_pos))
                            });
                            (clicked, pos)
                        }
                    }
                };
                if let Some(pid) = clicked_pid {
                    self.set_followed(Some(pid));
                    if let Some(wp) = clicked_pos {
                        self.camera.focus_closeup(wp);
                    }
                }
            });
    }

    fn draw_viewport(&mut self, ui: &mut Ui) {
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 2.0 || rect.height() < 2.0 {
            return;
        }

        let response = ui.allocate_rect(rect, Sense::click_and_drag());

        // Minimap bounds (bottom-left corner inside the 3D viewport).
        let mini_size = 148.0_f32.min(rect.width() * 0.25).min(rect.height() * 0.42);
        let mini_rect = Rect::from_min_size(
            Pos2::new(rect.left() + 12.0, rect.bottom() - mini_size - 12.0),
            Vec2::splat(mini_size),
        );
        let pointer_pos = ui.input(|i| i.pointer.interact_pos());
        let over_minimap = pointer_pos.is_some_and(|p| mini_rect.contains(p));

        // Camera follow lock tracks the selected person smoothly.
        let fast_mode = SPEED_PRESETS[self.speed_idx].1 >= MINUTES_PER_DAY as f64;
        if self.camera.follow_lock
            && let Some(fid) = self.followed_id
            && let Some(snap) = &self.snap
            && let Some(person) = snap.persons.iter().find(|p| p.id == fid)
        {
            let target =
                interpolated_person_pos(person, &snap.persons, self.display_minute, !fast_mode);
            self.camera.target = self.camera.target.lerp(target, 0.22);
        }

        // Camera drag/orbit/zoom/pick (only outside minimap).
        if !over_minimap {
            if response.dragged_by(egui::PointerButton::Primary) {
                let delta = response.drag_delta();
                if delta.length_sq() > 0.0 {
                    self.camera.follow_lock = false;
                    self.camera.pan_pixels(delta.x, delta.y, rect.height());
                }
            }
            if response.dragged_by(egui::PointerButton::Secondary) {
                let delta = response.drag_delta();
                self.camera.orbit(-delta.x * 0.006, delta.y * 0.005);
            }
            if response.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 0.01 {
                    let factor = (1.0 - scroll * 0.0018).clamp(0.75, 1.32);
                    self.camera.zoom(factor);
                }
            }
            if response.clicked_by(egui::PointerButton::Primary)
                && let Some(click) = response.interact_pointer_pos()
                && let Some(snap) = &self.snap
            {
                let local_click = GVec2::new(click.x - rect.left(), click.y - rect.top());
                let vp_size = GVec2::new(rect.width(), rect.height());
                let candidates = snap.persons.iter().map(|p| {
                    let wp =
                        interpolated_person_pos(p, &snap.persons, self.display_minute, !fast_mode);
                    (p.id, wp + Vec3::new(0.0, 1.0, 0.0))
                });
                let pick = self
                    .camera
                    .pick_nearest_screen(local_click, vp_size, 22.0, candidates);
                if let Some(pid) = pick {
                    self.set_followed(Some(pid));
                }
            }
        }

        // Emit custom wgpu 3D callback covering the exact viewport rect.
        if let (Some(world), Some(snap)) = (&self.world, &self.snap) {
            let ppp = ui.ctx().pixels_per_point();
            let width_px = (rect.width() * ppp).round().max(1.0) as u32;
            let height_px = (rect.height() * ppp).round().max(1.0) as u32;
            let aspect = rect.width() / rect.height().max(1.0);
            let time_sec = self.start_time.elapsed().as_secs_f32();
            let terrain_upload = self.terrain_upload.take();
            let frame_data = build_frame_data(
                world,
                terrain_upload,
                snap,
                &self.camera,
                aspect,
                self.display_minute,
                fast_mode,
                self.followed_id,
                time_sec,
                self.target_is_srgb,
            );
            let cb = egui_wgpu::Callback::new_paint_callback(
                rect,
                SizedValleyCallback {
                    width_px,
                    height_px,
                    data: Arc::new(frame_data),
                },
            );
            ui.painter().add(cb);

            // Draw interactive minimap overlay in bottom-left corner.
            draw_minimap(
                ui,
                mini_rect,
                snap,
                self.minimap_tex.as_ref(),
                &mut self.camera,
                self.followed_id,
                self.display_minute,
                fast_mode,
            );

            // Subtle viewport control hint (top-left pill).
            let hint_rect = Rect::from_min_size(
                Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
                Vec2::new(330.0, 22.0),
            );
            ui.painter().rect_filled(
                hint_rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(32, 28, 24, 150),
            );
            ui.painter().text(
                hint_rect.center(),
                Align2::CENTER_CENTER,
                "LMB drag: Pan · RMB/QE: Orbit · Wheel: Zoom · Click: Follow",
                FontId::proportional(11.5),
                Color32::from_rgb(242, 236, 226),
            );
        } else {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(44, 54, 62));
            let msg = self.error_text.as_deref().unwrap_or(&self.status_text);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(16.0),
                Color32::from_rgb(242, 236, 226),
            );
        }
    }

    fn draw_new_run_modal(&mut self, ctx: &egui::Context) {
        if !self.show_new_run_modal {
            return;
        }
        let mut open = true;
        egui::Window::new("New Simulation Run")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("new-run-grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Seed");
                        ui.add(egui::DragValue::new(&mut self.draft_settings.seed).speed(1));
                        ui.end_row();

                        ui.label("Days / Year");
                        ui.add(egui::Slider::new(
                            &mut self.draft_settings.days_per_year,
                            8..=365,
                        ));
                        ui.end_row();

                        ui.label("World size (km)");
                        ui.add(egui::Slider::new(&mut self.draft_settings.world_km, 1..=10));
                        ui.end_row();

                        ui.label("Founders");
                        ui.add(egui::Slider::new(
                            &mut self.draft_settings.founders,
                            1..=100,
                        ));
                        ui.end_row();

                        ui.label("Scattered starts");
                        ui.checkbox(&mut self.draft_settings.scattered, "");
                        ui.end_row();
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        self.show_new_run_modal = false;
                    }
                    if ui.button(RichText::new("Start Run").strong()).clicked() {
                        let s = self.draft_settings.clamped();
                        self.active_settings = s;
                        self.show_new_run_modal = false;
                        self.sim.send(SimCommand::Start(s));
                    }
                });
            });
        if !open {
            self.show_new_run_modal = false;
        }
    }
}

impl eframe::App for ValleyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame_time)
            .as_secs_f32()
            .clamp(0.001, 0.1);
        self.last_frame_time = now;
        let inst_fps = 1.0 / dt;
        self.fps_ewma = 0.9 * self.fps_ewma + 0.1 * inst_fps;

        self.drain_sim_messages(&ctx);
        self.handle_screenshot_driver(&ctx);
        self.handle_shortcuts(&ctx, dt);

        // Smooth sub-day minute interpolation between background snapshots.
        let speed = SPEED_PRESETS[self.speed_idx].1;
        if !self.paused && speed < MINUTES_PER_DAY as f64 && self.snap.is_some() {
            self.display_minute += speed * dt as f64;
        }

        self.draw_top_bar(ui);
        self.draw_person_panel(ui);
        self.draw_analytics_panel(ui);

        CentralPanel::default()
            .frame(UiFrame::new().fill(PANEL_BG).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                self.draw_viewport(ui);
            });

        self.draw_new_run_modal(&ctx);

        // Keep frame loop silky smooth for animations, lighting flicker, and camera motion.
        ctx.request_repaint();
    }
}

fn draw_macro_tab(ui: &mut Ui, snap: &LiveSnapshot) {
    ui.horizontal(|ui| {
        kpi_chip(
            ui,
            "Store Gini",
            &format!("{:.3}", snap.latest_gini),
            ACCENT_TERRA,
        );
        kpi_chip(
            ui,
            "Buffer Days",
            &format!("{:.1} d", snap.latest_buffer_days),
            ACCENT_TEAL,
        );
        kpi_chip(
            ui,
            "Swapped",
            &format!("{} kcal", snap.total_swaps),
            ACCENT_OCHRE,
        );
        kpi_chip(
            ui,
            "Axe Sales",
            &format!("{}", snap.total_axe_sales),
            ACCENT_PLUM,
        );
        kpi_chip(
            ui,
            "Top Camp",
            &format!("{:.0}%", snap.latest_top_share * 100.0),
            ACCENT_MOSS,
        );
        kpi_chip(ui, "HHI", &format!("{:.2}", snap.latest_hhi), ACCENT_COBALT);
        kpi_chip(
            ui,
            "Stored",
            &format!("{}k kcal", snap.total_stored_kcal / 1_000),
            INK_MAIN,
        );
    });
    ui.add_space(4.0);
    let h = &snap.history;
    let w = (ui.available_width() / 4.0 - 10.0).max(160.0);
    let ch = (ui.available_height() - 6.0).max(120.0);
    ui.horizontal(|ui| {
        Plot::new("plot-gini")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                let pts: PlotPoints<'_> = h.iter().map(|m| [m.day, m.store_gini]).collect();
                p.line(
                    Line::new("Store Gini (0-1)", pts)
                        .color(ACCENT_TERRA)
                        .width(2.0),
                );
            });
        Plot::new("plot-barter")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                let wood_bars: Vec<Bar> = h
                    .iter()
                    .map(|m| {
                        Bar::new(m.day, m.swapped_wood)
                            .width(0.6)
                            .fill(ACCENT_OCHRE)
                    })
                    .collect();
                p.bar_chart(BarChart::new("Wood swaps (kg)", wood_bars).color(ACCENT_OCHRE));
                let axe_pts: PlotPoints<'_> = h.iter().map(|m| [m.day, m.axe_sales]).collect();
                p.line(
                    Line::new("Axe sales", axe_pts)
                        .color(ACCENT_PLUM)
                        .width(2.0),
                );
            });
        Plot::new("plot-buffer")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                let pts: PlotPoints<'_> = h.iter().map(|m| [m.day, m.buffer_days]).collect();
                p.line(Line::new("Buffer days", pts).color(ACCENT_TEAL).width(2.0));
            });
        Plot::new("plot-conc")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                let top_pts: PlotPoints<'_> =
                    h.iter().map(|m| [m.day, m.top_group_share]).collect();
                let hhi_pts: PlotPoints<'_> = h.iter().map(|m| [m.day, m.group_hhi]).collect();
                p.line(
                    Line::new("Top camp share", top_pts)
                        .color(ACCENT_MOSS)
                        .width(2.0),
                );
                p.line(
                    Line::new("Camp HHI", hhi_pts)
                        .color(ACCENT_COBALT)
                        .width(1.8),
                );
            });
    });
}

fn draw_food_tab(ui: &mut Ui, snap: &LiveSnapshot) {
    let h = &snap.history;
    let w = (ui.available_width() / 3.0 - 10.0).max(200.0);
    let ch = (ui.available_height() - 6.0).max(130.0);
    let xs: Vec<f64> = h.iter().map(|m| m.day).collect();
    let e_min: Vec<f64> = h.iter().map(|m| m.energy_min / 1_000.0).collect();
    let e_max: Vec<f64> = h.iter().map(|m| m.energy_max / 1_000.0).collect();

    ui.horizontal(|ui| {
        Plot::new("plot-eaten")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                p.line(
                    Line::new(
                        "Berries",
                        h.iter()
                            .map(|m| [m.day, m.eaten_berries])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_RUST)
                    .width(1.8),
                );
                p.line(
                    Line::new(
                        "Fresh nuts",
                        h.iter()
                            .map(|m| [m.day, m.eaten_nuts])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_OCHRE)
                    .width(1.8),
                );
                p.line(
                    Line::new(
                        "Stored nuts",
                        h.iter()
                            .map(|m| [m.day, m.eaten_store])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_TERRA)
                    .width(1.8),
                );
                p.line(
                    Line::new(
                        "Fish",
                        h.iter()
                            .map(|m| [m.day, m.eaten_fish])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_TEAL)
                    .width(1.8),
                );
            });
        Plot::new("plot-stocks")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                p.line(
                    Line::new(
                        "Land (M kcal)",
                        h.iter()
                            .map(|m| [m.day, m.food_on_land / 1e6])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_MOSS)
                    .width(1.8),
                );
                p.line(
                    Line::new(
                        "Stores (M kcal)",
                        h.iter()
                            .map(|m| [m.day, m.food_in_stores / 1e6])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_TERRA)
                    .width(1.8),
                );
                p.line(
                    Line::new(
                        "Bodies (M kcal)",
                        h.iter()
                            .map(|m| [m.day, m.food_in_bodies / 1e6])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_COBALT)
                    .width(1.8),
                );
            });
        Plot::new("plot-energy-band")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                if !xs.is_empty() {
                    p.add(
                        FilledArea::new("Min-Max (k kcal)", &xs, &e_min, &e_max)
                            .fill_color(Color32::from_rgba_unmultiplied(42, 118, 128, 48))
                            .stroke(Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(42, 118, 128, 110),
                            )),
                    );
                }
                p.line(
                    Line::new(
                        "Median reserve (k kcal)",
                        h.iter()
                            .map(|m| [m.day, m.energy_median / 1_000.0])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_TEAL)
                    .width(2.2),
                );
            });
    });
}

fn draw_demographics_tab(ui: &mut Ui, snap: &LiveSnapshot) {
    let h = &snap.history;
    let w = (ui.available_width() / 3.0 - 10.0).max(200.0);
    let ch = (ui.available_height() - 6.0).max(130.0);
    ui.horizontal(|ui| {
        Plot::new("plot-pop")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                p.line(
                    Line::new(
                        "Living",
                        h.iter()
                            .map(|m| [m.day, m.alive])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(INK_MAIN)
                    .width(2.2),
                );
                p.line(
                    Line::new(
                        "Adults",
                        h.iter()
                            .map(|m| [m.day, m.adults])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_TEAL)
                    .width(1.6),
                );
                p.line(
                    Line::new(
                        "Under 15",
                        h.iter()
                            .map(|m| [m.day, m.under_15])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_OCHRE)
                    .width(1.6),
                );
            });
        Plot::new("plot-bd")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                p.line(
                    Line::new(
                        "Cum. births",
                        h.iter()
                            .map(|m| [m.day, m.cum_births])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_MOSS)
                    .width(2.0),
                );
                p.line(
                    Line::new(
                        "Cum. deaths",
                        h.iter()
                            .map(|m| [m.day, m.cum_deaths])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_RUST)
                    .width(2.0),
                );
            });
        Plot::new("plot-settlements")
            .width(w)
            .height(ch)
            .legend(Legend::default())
            .show(ui, |p| {
                p.line(
                    Line::new(
                        "Groups",
                        h.iter()
                            .map(|m| [m.day, m.groups])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_COBALT)
                    .width(2.0),
                );
                p.line(
                    Line::new(
                        "Whole huts",
                        h.iter()
                            .map(|m| [m.day, m.huts_whole])
                            .collect::<PlotPoints<'_>>(),
                    )
                    .color(ACCENT_TERRA)
                    .width(2.0),
                );
            });
    });
}

fn draw_skills_relations_tab(
    ui: &mut Ui,
    snap: &LiveSnapshot,
    followed_id: Option<usize>,
) -> Option<usize> {
    let mut picked: Option<usize> = None;
    let total_w = ui.available_width();
    let ch = (ui.available_height() - 6.0).max(160.0);
    let half_w = (total_w * 0.5 - 10.0).max(200.0);

    ui.horizontal(|ui| {
        // 1. Interactive Skill Triangle (ternary barycentric: Foraging / Wood / Craft)
        let (tri_rect, tri_resp) = ui.allocate_exact_size(Vec2::new(half_w, ch), Sense::click());
        let tp = ui.painter_at(tri_rect);
        tp.rect_filled(tri_rect, CornerRadius::same(4), CARD_INNER);
        tp.rect_stroke(
            tri_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, BORDER_COL),
            StrokeKind::Inside,
        );
        let pad = 26.0;
        let top = Pos2::new(tri_rect.center().x, tri_rect.top() + pad);
        let side = (tri_rect.height() - pad * 2.0) * 1.15;
        let bl = Pos2::new(
            tri_rect.center().x - side * 0.5,
            tri_rect.bottom() - pad + 4.0,
        );
        let br = Pos2::new(
            tri_rect.center().x + side * 0.5,
            tri_rect.bottom() - pad + 4.0,
        );
        tp.line_segment([top, bl], Stroke::new(1.2, BORDER_COL));
        tp.line_segment([bl, br], Stroke::new(1.2, BORDER_COL));
        tp.line_segment([br, top], Stroke::new(1.2, BORDER_COL));
        tp.text(
            top + Vec2::new(0.0, -10.0),
            Align2::CENTER_CENTER,
            "Craft",
            FontId::proportional(11.0),
            INK_MAIN,
        );
        tp.text(
            bl + Vec2::new(-8.0, 10.0),
            Align2::LEFT_CENTER,
            "Foraging",
            FontId::proportional(11.0),
            INK_MAIN,
        );
        tp.text(
            br + Vec2::new(8.0, 10.0),
            Align2::RIGHT_CENTER,
            "Wood",
            FontId::proportional(11.0),
            INK_MAIN,
        );
        tp.text(
            tri_rect.left_top() + Vec2::new(8.0, 8.0),
            Align2::LEFT_TOP,
            "Skill Triangle (click dot)",
            FontId::proportional(11.0),
            INK_MUTED,
        );

        let click_pos = if tri_resp.clicked() {
            tri_resp.interact_pointer_pos()
        } else {
            None
        };
        let mut best_tri: Option<(usize, f32)> = None;
        for sp in &snap.skill_points {
            let sum = (sp.forage + sp.wood + sp.craft).max(1.0);
            let wf = sp.forage / sum;
            let ww = sp.wood / sum;
            let wc = sp.craft / sum;
            let x = bl.x * wf + br.x * ww + top.x * wc;
            let y = bl.y * wf + br.y * ww + top.y * wc;
            let pos = Pos2::new(x, y);
            let [r, g, b] = group_rgb_u8(sp.group_id);
            let is_sel = followed_id == Some(sp.id);
            tp.circle_filled(
                pos,
                if is_sel { 5.5 } else { 3.8 },
                Color32::from_rgb(r, g, b),
            );
            if is_sel {
                tp.circle_stroke(pos, 7.0, Stroke::new(1.6, Color32::from_rgb(245, 195, 45)));
            }
            if let Some(cp) = click_pos {
                let d2 = cp.distance_sq(pos);
                if d2 <= 144.0 && best_tri.is_none_or(|(_, bd)| d2 < bd) {
                    best_tri = Some((sp.id, d2));
                }
            }
        }
        if let Some((id, _)) = best_tri {
            picked = Some(id);
        }

        // 2. Interactive Relationship Circle Graph grouped by camp
        let (rel_rect, rel_resp) = ui.allocate_exact_size(Vec2::new(half_w, ch), Sense::click());
        let rp = ui.painter_at(rel_rect);
        rp.rect_filled(rel_rect, CornerRadius::same(4), CARD_INNER);
        rp.rect_stroke(
            rel_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, BORDER_COL),
            StrokeKind::Inside,
        );
        rp.text(
            rel_rect.left_top() + Vec2::new(8.0, 8.0),
            Align2::LEFT_TOP,
            "Relationship Graph (grouped by camp)",
            FontId::proportional(11.0),
            INK_MUTED,
        );

        let mut ordered = snap.persons.clone();
        ordered.sort_by_key(|p| (p.group_id.unwrap_or(usize::MAX), p.id));
        let n = ordered.len().max(1);
        let radius = (rel_rect.width().min(rel_rect.height()) * 0.40).max(20.0);
        let center = rel_rect.center() + Vec2::new(0.0, 6.0);
        let mut node_pos = std::collections::BTreeMap::new();
        for (i, p) in ordered.iter().enumerate() {
            let angle = (i as f32 / n as f32) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let pos = center + Vec2::new(angle.cos() * radius, angle.sin() * radius);
            node_pos.insert(p.id, pos);
        }
        for edge in &snap.tie_edges {
            if let (Some(&a), Some(&b)) = (node_pos.get(&edge.a), node_pos.get(&edge.b)) {
                let thick = (0.6 + (edge.familiarity as f32 / 180.0)).clamp(0.6, 3.2);
                let g_t = (edge.grievance as f32 / 100.0).clamp(0.0, 1.0);
                let col = Color32::from_rgba_unmultiplied(
                    (70.0 + 165.0 * g_t) as u8,
                    (125.0 - 75.0 * g_t) as u8,
                    (130.0 - 85.0 * g_t) as u8,
                    if g_t > 0.2 { 190 } else { 110 },
                );
                rp.line_segment([a, b], Stroke::new(thick, col));
            }
        }
        let rel_click = if rel_resp.clicked() {
            rel_resp.interact_pointer_pos()
        } else {
            None
        };
        let mut best_rel: Option<(usize, f32)> = None;
        for p in &ordered {
            let pos = node_pos[&p.id];
            let [r, g, b] = group_rgb_u8(p.group_id);
            let is_sel = followed_id == Some(p.id);
            rp.circle_filled(
                pos,
                if is_sel { 5.8 } else { 4.0 },
                Color32::from_rgb(r, g, b),
            );
            if is_sel {
                rp.circle_stroke(pos, 7.5, Stroke::new(1.6, Color32::from_rgb(245, 195, 45)));
            }
            if let Some(cp) = rel_click {
                let d2 = cp.distance_sq(pos);
                if d2 <= 144.0 && best_rel.is_none_or(|(_, bd)| d2 < bd) {
                    best_rel = Some((p.id, d2));
                }
            }
        }
        if let Some((id, _)) = best_rel {
            picked = Some(id);
        }
    });

    picked
}

#[allow(clippy::too_many_arguments)]
fn draw_minimap(
    ui: &mut Ui,
    mini_rect: Rect,
    snap: &LiveSnapshot,
    minimap_tex: Option<&TextureHandle>,
    camera: &mut Camera,
    followed_id: Option<usize>,
    display_minute: f64,
    fast_mode: bool,
) {
    let painter = ui.painter();
    painter.rect_filled(
        mini_rect.expand(2.0),
        CornerRadius::same(4),
        Color32::from_rgba_unmultiplied(34, 28, 22, 220),
    );
    if let Some(tex) = minimap_tex {
        painter.image(
            tex.id(),
            mini_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    for p in &snap.persons {
        let wp = interpolated_person_pos(p, &snap.persons, display_minute, !fast_mode);
        let uv = camera.world_to_uv(wp);
        let pos = Pos2::new(
            mini_rect.left() + uv.x * mini_rect.width(),
            mini_rect.top() + uv.y * mini_rect.height(),
        );
        let [r, g, b] = group_rgb_u8(p.group_id);
        let is_followed = followed_id == Some(p.id);
        painter.circle_filled(
            pos,
            if is_followed { 3.5 } else { 2.0 },
            if is_followed {
                Color32::from_rgb(255, 220, 72)
            } else {
                Color32::from_rgb(r, g, b)
            },
        );
    }
    let cam_uv = camera.world_to_uv(camera.target);
    let cp = Pos2::new(
        mini_rect.left() + cam_uv.x * mini_rect.width(),
        mini_rect.top() + cam_uv.y * mini_rect.height(),
    );
    painter.circle_stroke(cp, 5.5, Stroke::new(1.5, Color32::WHITE));
    painter.rect_stroke(
        mini_rect,
        CornerRadius::same(2),
        Stroke::new(1.0, BORDER_COL),
        StrokeKind::Outside,
    );

    let mini_resp = ui.interact(
        mini_rect,
        Id::unique("minimap-interact"),
        Sense::click_and_drag(),
    );
    if (mini_resp.clicked() || mini_resp.dragged())
        && let Some(pos) = mini_resp.interact_pointer_pos()
    {
        let u = ((pos.x - mini_rect.left()) / mini_rect.width()).clamp(0.0, 1.0);
        let v = ((pos.y - mini_rect.top()) / mini_rect.height()).clamp(0.0, 1.0);
        camera.follow_lock = false;
        camera.target = camera.uv_to_world_xz(u, v);
    }
}

fn card(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    UiFrame::new()
        .fill(CARD_INNER)
        .corner_radius(CornerRadius::same(4))
        .stroke(Stroke::new(1.0, BORDER_COL))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn kv_row(ui: &mut Ui, key: &str, val: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).color(INK_MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(val).strong().color(INK_MAIN));
        });
    });
}

fn bar_row(ui: &mut Ui, label: &str, frac: f32, text: String, fill: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(INK_MUTED).small());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(text).color(INK_MAIN).small());
        });
    });
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(3), CARD_BG);
    let fill_w = r.width() * frac.clamp(0.0, 1.0);
    let fr = Rect::from_min_size(r.min, Vec2::new(fill_w, r.height()));
    ui.painter().rect_filled(fr, CornerRadius::same(3), fill);
    ui.add_space(3.0);
}

fn signed_bar_row(ui: &mut Ui, label: &str, val: f32) {
    ui.horizontal(|ui| {
        ui.allocate_ui(Vec2::new(82.0, 12.0), |ui| {
            ui.label(RichText::new(label).color(INK_MUTED).small());
        });
        let (r, _) = ui.allocate_exact_size(
            Vec2::new((ui.available_width() - 36.0).max(40.0), 6.0),
            Sense::hover(),
        );
        ui.painter().rect_filled(r, CornerRadius::same(3), CARD_BG);
        let mid = r.center().x;
        let span = r.width() * 0.5 * val.clamp(-1.0, 1.0);
        let fr = if span >= 0.0 {
            Rect::from_min_max(Pos2::new(mid, r.top()), Pos2::new(mid + span, r.bottom()))
        } else {
            Rect::from_min_max(Pos2::new(mid + span, r.top()), Pos2::new(mid, r.bottom()))
        };
        ui.painter().rect_filled(
            fr,
            CornerRadius::same(2),
            if val >= 0.0 {
                ACCENT_TEAL
            } else {
                ACCENT_TERRA
            },
        );
        ui.painter().line_segment(
            [
                Pos2::new(mid, r.top() - 1.0),
                Pos2::new(mid, r.bottom() + 1.0),
            ],
            Stroke::new(1.0, BORDER_COL),
        );
        ui.label(
            RichText::new(format!("{:+.1}", val * 3.0))
                .small()
                .color(INK_MUTED),
        );
    });
}

fn kpi_chip(ui: &mut Ui, label: &str, value: &str, accent: Color32) {
    UiFrame::new()
        .fill(CARD_INNER)
        .corner_radius(CornerRadius::same(4))
        .stroke(Stroke::new(1.0, BORDER_COL))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).small().color(INK_MUTED));
                ui.label(RichText::new(value).small().strong().color(accent));
            });
        });
}

fn apply_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style_of(egui::Theme::Light)).clone();
    style.visuals = egui::Visuals::light();
    style.visuals.panel_fill = PANEL_BG;
    style.visuals.window_fill = PANEL_BG;
    style.visuals.widgets.noninteractive.bg_fill = CARD_BG;
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK_MAIN);
    style.visuals.widgets.inactive.bg_fill = CARD_INNER;
    style.visuals.widgets.inactive.weak_bg_fill = CARD_INNER;
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, INK_MAIN);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(220, 210, 194);
    style.visuals.widgets.active.bg_fill = ACCENT_TEAL;
    style.visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(42, 118, 128, 72);
    style.visuals.selection.stroke = Stroke::new(1.0, ACCENT_TEAL);
    ctx.set_style_of(egui::Theme::Light, style);
    ctx.set_theme(egui::Theme::Light);
}
