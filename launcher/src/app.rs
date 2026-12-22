use std::time::{Duration, Instant};

use android_activity::AndroidApp;
use chrono::Local;
use eframe::egui::{
    self, Align, Align2, CentralPanel, Color32, CornerRadius, FontId, Frame, Key, Layout, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Vec2,
};

use crate::android_api::{AndroidApi, AppEntry};
use crate::navigation::{move_section, Direction, Section};

const BG: Color32 = Color32::from_rgb(11, 15, 21);
const TILE: Color32 = Color32::from_rgb(27, 36, 49);
const TILE_HOVER: Color32 = Color32::from_rgb(39, 54, 75);
const ACCENT: Color32 = Color32::from_rgb(45, 84, 138);
const ACCENT_BORDER: Color32 = Color32::from_rgb(122, 184, 255);
const TEXT: Color32 = Color32::from_rgb(240, 244, 250);
const TEXT_DIM: Color32 = Color32::from_rgb(155, 170, 192);
const DIALOG_BG: Color32 = Color32::from_rgb(22, 30, 42);
const ICON_SIZE: usize = 96;
const TILE_W: f32 = 190.0;
const TILE_H: f32 = 128.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modal {
    None,
    BackMenu { selected: usize },
    RebootConfirm { selected: usize },
}

#[derive(Clone)]
struct Tile {
    package: String,
    activity: String,
    label: String,
    is_settings: bool,
    texture: Option<egui::TextureId>,
}

pub struct Q2App {
    api: AndroidApi,
    apps: Vec<AppEntry>,
    favorites: Vec<String>,
    textures: std::collections::BTreeMap<String, egui::TextureHandle>,
    clock: String,
    section: Section,
    fav_index: usize,
    all_index: usize,
    modal: Modal,
    toast: Option<(String, Instant)>,
    enter_down_at: Option<Instant>,
    enter_long_handled: bool,
    was_focused: bool,
    scale_set: bool,
}

impl Q2App {
    pub fn new(cc: &eframe::CreationContext<'_>, app: AndroidApp) -> Self {
        let api = AndroidApi::new(app);
        let favorites = api.load_favorites();
        let apps = api.list_apps();
        let favorites: Vec<String> = favorites
            .into_iter()
            .filter(|name| apps.iter().any(|app| &app.package == name))
            .collect();
        let mut this = Self {
            api,
            apps,
            favorites,
            textures: std::collections::BTreeMap::new(),
            clock: Local::now().format("%H:%M").to_string(),
            section: Section::All,
            fav_index: 0,
            all_index: 0,
            modal: Modal::None,
            toast: None,
            enter_down_at: None,
            enter_long_handled: false,
            was_focused: true,
            scale_set: false,
        };
        this.ensure_textures(&cc.egui_ctx);
        this
    }

    fn ensure_textures(&mut self, ctx: &egui::Context) {
        for app in &self.apps {
            if self.textures.contains_key(&app.package) {
                continue;
            }
            let Some(bytes) = &app.icon else {
                continue;
            };
            if bytes.len() != ICON_SIZE * ICON_SIZE * 4 {
                continue;
            }
            let image = egui::ColorImage::from_rgba_unmultiplied([ICON_SIZE, ICON_SIZE], bytes);
            let texture = ctx.load_texture(
                format!("icon:{}", app.package),
                image,
                egui::TextureOptions::LINEAR,
            );
            self.textures.insert(app.package.clone(), texture);
        }
    }

    fn refresh_data(&mut self) {
        let apps = self.api.list_apps();
        let favorites = self
            .favorites
            .iter()
            .filter(|name| apps.iter().any(|app| &app.package == *name))
            .cloned()
            .collect();
        self.apps = apps;
        self.favorites = favorites;
    }

    fn show_toast(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now()));
    }

    fn open_settings(&mut self) {
        if !self.api.open_settings() {
            self.show_toast("Настройки Android недоступны");
        }
    }

    fn tile_from_app(&self, app: &AppEntry) -> Tile {
        Tile {
            package: app.package.clone(),
            activity: app.activity.clone(),
            label: app.label.clone(),
            is_settings: false,
            texture: self.textures.get(&app.package).map(|texture| texture.id()),
        }
    }

    fn build_tiles(&self) -> (Vec<Tile>, Vec<Tile>) {
        let favorites: Vec<Tile> = self
            .apps
            .iter()
            .filter(|app| self.favorites.iter().any(|name| name == &app.package))
            .map(|app| self.tile_from_app(app))
            .collect();
        let mut all = vec![Tile {
            package: String::new(),
            activity: String::new(),
            label: "Настройки Android".to_string(),
            is_settings: true,
            texture: None,
        }];
        all.extend(
            self.apps
                .iter()
                .filter(|app| !self.favorites.iter().any(|name| name == &app.package))
                .map(|app| self.tile_from_app(app)),
        );
        (favorites, all)
    }

    fn selected_tile(&self, favorites: &[Tile], all: &[Tile]) -> Option<Tile> {
        match self.section {
            Section::Favorites => favorites.get(self.fav_index).cloned(),
            Section::All => all.get(self.all_index).cloned(),
        }
    }

    fn normalize_selection(&mut self, favorites: &[Tile], all: &[Tile]) {
        if self.fav_index >= favorites.len() {
            self.fav_index = favorites.len().saturating_sub(1);
        }
        if self.all_index >= all.len() {
            self.all_index = all.len().saturating_sub(1);
        }
        if self.section == Section::Favorites && favorites.is_empty() {
            self.section = Section::All;
        }
        if self.section == Section::All && all.is_empty() && !favorites.is_empty() {
            self.section = Section::Favorites;
        }
    }

    fn activate_tile(&mut self, tile: &Tile) {
        if tile.is_settings {
            self.open_settings();
            return;
        }
        if !self.api.launch_app(&tile.package, &tile.activity) {
            self.show_toast(format!("Не удалось открыть {}", tile.label));
            self.refresh_data();
        }
    }

    fn toggle_favorite_selected(&mut self, favorites: &[Tile], all: &[Tile]) {
        let Some(tile) = self.selected_tile(favorites, all) else {
            return;
        };
        if tile.is_settings {
            return;
        }
        if let Some(position) = self.favorites.iter().position(|name| name == &tile.package) {
            self.favorites.remove(position);
            self.show_toast("Удалено из избранного");
        } else {
            self.favorites.push(tile.package.clone());
            self.show_toast("Добавлено в избранное");
        }
        self.api.save_favorites(&self.favorites);
    }

    fn modal_action(&mut self, index: usize) {
        match self.modal {
            Modal::None => {}
            Modal::BackMenu { .. } => match index {
                0 => {
                    self.modal = Modal::None;
                    if self.api.request_home_role() {
                        self.show_toast("Выбран Q2 Home в системном меню");
                    } else {
                        self.show_toast("Не удалось открыть выбор Home");
                    }
                }
                1 => {
                    self.modal = Modal::None;
                    self.open_settings();
                }
                2 => {
                    self.favorites.clear();
                    self.api.save_favorites(&self.favorites);
                    self.modal = Modal::None;
                }
                3 => {
                    self.modal = Modal::RebootConfirm { selected: 0 };
                }
                _ => {}
            },
            Modal::RebootConfirm { .. } => {
                self.modal = Modal::None;
                if index == 1 {
                    self.open_settings();
                }
            }
        }
    }

    fn handle_modal_keys(&mut self, keys: &Keys) -> bool {
        match self.modal {
            Modal::None => false,
            Modal::BackMenu { selected } => {
                let count = 4;
                if keys.left || keys.up {
                    self.modal = Modal::BackMenu {
                        selected: (selected + count - 1) % count,
                    };
                } else if keys.right || keys.down {
                    self.modal = Modal::BackMenu {
                        selected: (selected + 1) % count,
                    };
                } else if keys.enter {
                    self.modal_action(selected);
                } else if keys.escape {
                    self.modal = Modal::None;
                }
                true
            }
            Modal::RebootConfirm { selected } => {
                let count = 2;
                if keys.left || keys.up {
                    self.modal = Modal::RebootConfirm {
                        selected: (selected + count - 1) % count,
                    };
                } else if keys.right || keys.down {
                    self.modal = Modal::RebootConfirm {
                        selected: (selected + 1) % count,
                    };
                } else if keys.enter {
                    self.modal_action(selected);
                } else if keys.escape {
                    self.modal = Modal::None;
                }
                true
            }
        }
    }
}

impl eframe::App for Q2App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        if !self.scale_set {
            let logical_height = ctx.content_rect().height();
            if logical_height > 0.0 {
                let target = (ctx.pixels_per_point() * logical_height / 640.0).clamp(1.0, 2.25);
                if (ctx.pixels_per_point() - target).abs() > 0.02 {
                    ctx.set_pixels_per_point(target);
                }
                self.scale_set = true;
                ctx.request_repaint();
            }
        }

        let now = Local::now();
        let clock = now.format("%H:%M").to_string();
        if clock != self.clock {
            self.clock = clock;
        }

        let focused = ctx.input(|input| input.viewport().focused.unwrap_or(true));
        if focused && !self.was_focused {
            self.refresh_data();
        }
        self.was_focused = focused;
        self.ensure_textures(ctx);

        let keys = ctx.input(|input| Keys {
            left: input.key_pressed(Key::ArrowLeft),
            right: input.key_pressed(Key::ArrowRight),
            up: input.key_pressed(Key::ArrowUp),
            down: input.key_pressed(Key::ArrowDown),
            enter: input.key_pressed(Key::Enter),
            escape: input.key_pressed(Key::Escape) || input.key_pressed(Key::BrowserBack),
            menu: input.key_pressed(Key::Menu),
            enter_down: input.key_down(Key::Enter),
        });

        let modal_was_open = self.modal != Modal::None;
        if modal_was_open {
            self.handle_modal_keys(&keys);
            self.enter_down_at = None;
            self.enter_long_handled = false;
        }

        let (favorites, all) = self.build_tiles();
        self.normalize_selection(&favorites, &all);

        let pointer_dragging = ctx.input(|input| input.pointer.primary_down());
        if !modal_was_open && keys.escape {
            self.modal = Modal::BackMenu { selected: 0 };
        } else if !modal_was_open && keys.menu {
            self.toggle_favorite_selected(&favorites, &all);
        } else if !modal_was_open && !keys.enter && !pointer_dragging {
            let direction = if keys.down {
                Some(Direction::Down)
            } else if keys.up {
                Some(Direction::Up)
            } else {
                None
            };
            let next_section = direction.map(|direction| {
                move_section(
                    self.section,
                    direction,
                    !favorites.is_empty(),
                    !all.is_empty(),
                )
            });
            if let Some(next) = next_section.filter(|next| *next != self.section) {
                self.section = next;
                match next {
                    Section::Favorites => self.fav_index = 0,
                    Section::All => self.all_index = 0,
                }
            } else if keys.left {
                match self.section {
                    Section::Favorites if self.fav_index > 0 => self.fav_index -= 1,
                    Section::All if self.all_index > 0 => self.all_index -= 1,
                    _ => {}
                }
            } else if keys.right {
                match self.section {
                    Section::Favorites if self.fav_index + 1 < favorites.len() => {
                        self.fav_index += 1
                    }
                    Section::All if self.all_index + 1 < all.len() => self.all_index += 1,
                    _ => {}
                }
            }
        }
        let inner = CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::symmetric(44, 30)),
            )
            .show(ui, |ui| {
                let mut clicked: Option<(Section, usize, Tile)> = None;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Q2 Home")
                            .font(FontId::proportional(36.0))
                            .color(TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(&self.clock)
                                .font(FontId::proportional(30.0))
                                .color(TEXT_DIM),
                        );
                    });
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new("OK — открыть · удерживать OK — в избранное · Back — меню")
                        .font(FontId::proportional(16.0))
                        .color(TEXT_DIM),
                );
                ui.add_space(18.0);
                match self.section {
                    Section::Favorites => {
                        ui.label(
                            RichText::new("Избранное")
                                .font(FontId::proportional(18.0))
                                .color(TEXT_DIM),
                        );
                        ui.add_space(6.0);
                        clicked = draw_row(
                            ui,
                            "favorites-row",
                            &favorites,
                            Some(self.fav_index),
                            Section::Favorites,
                        );
                    }
                    Section::All => {
                        ui.label(
                            RichText::new("Все приложения")
                                .font(FontId::proportional(18.0))
                                .color(TEXT_DIM),
                        );
                        ui.add_space(6.0);
                        if all.is_empty() {
                            ui.label(
                                RichText::new("Приложения не найдены")
                                    .font(FontId::proportional(18.0))
                                    .color(TEXT_DIM),
                            );
                        } else {
                            clicked =
                                draw_row(ui, "all-row", &all, Some(self.all_index), Section::All);
                        }
                    }
                }
                clicked
            });
        let clicked = inner.inner;

        if !modal_was_open {
            if let Some((section, index, tile)) = clicked {
                self.section = section;
                match section {
                    Section::Favorites => self.fav_index = index,
                    Section::All => self.all_index = index,
                }
                self.activate_tile(&tile);
            } else if self.modal == Modal::None {
                if keys.enter_down {
                    if self.enter_down_at.is_none() {
                        self.enter_down_at = Some(Instant::now());
                        self.enter_long_handled = false;
                    }
                    let elapsed = self
                        .enter_down_at
                        .map(|at| at.elapsed())
                        .unwrap_or_default();
                    if elapsed >= Duration::from_millis(650) && !self.enter_long_handled {
                        self.enter_long_handled = true;
                        self.toggle_favorite_selected(&favorites, &all);
                    }
                    ctx.request_repaint_after(Duration::from_millis(50));
                } else if self.enter_down_at.is_some() {
                    let long = self.enter_long_handled;
                    self.enter_down_at = None;
                    if !long {
                        if let Some(tile) = self.selected_tile(&favorites, &all) {
                            self.activate_tile(&tile);
                        }
                    }
                }
            }
        }

        self.draw_modal(ctx);

        if let Some((message, started)) = self.toast.clone() {
            if started.elapsed() < Duration::from_secs(3) {
                egui::Area::new(egui::Id::unique("toast"))
                    .order(egui::Order::Foreground)
                    .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -34.0))
                    .show(ctx, |ui| {
                        Frame::new()
                            .fill(Color32::from_rgb(40, 52, 70))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(egui::Margin::symmetric(24, 12))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(&message)
                                        .font(FontId::proportional(20.0))
                                        .color(TEXT),
                                );
                            });
                    });
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                self.toast = None;
            }
        }

        ctx.request_repaint_after(Duration::from_secs(10));
    }
}
#[derive(Clone, Copy)]
struct Keys {
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    enter: bool,
    escape: bool,
    menu: bool,
    enter_down: bool,
}

fn draw_row(
    ui: &mut egui::Ui,
    id: &str,
    tiles: &[Tile],
    selected: Option<usize>,
    section: Section,
) -> Option<(Section, usize, Tile)> {
    let mut clicked = None;
    ScrollArea::horizontal()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(16.0, 0.0);
                for (index, tile) in tiles.iter().enumerate() {
                    let response = draw_tile(ui, tile, selected == Some(index));
                    if selected == Some(index) {
                        response.scroll_to_me(Some(Align::Center));
                    }
                    if response.clicked() {
                        clicked = Some((section, index, tile.clone()));
                    }
                }
            });
        });
    clicked
}

fn draw_tile(ui: &mut egui::Ui, tile: &Tile, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(TILE_W, TILE_H), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let highlighted = selected || response.hovered();
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        CornerRadius::same(18),
        if highlighted { ACCENT } else { TILE },
    );
    if response.hovered() && !selected {
        painter.rect_stroke(
            rect,
            CornerRadius::same(18),
            Stroke::new(1.5, TILE_HOVER),
            StrokeKind::Inside,
        );
    }

    let icon_center = Pos2::new(rect.center().x, rect.top() + 63.0);
    let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(68.0));
    if let Some(texture) = tile.texture {
        painter.image(
            texture,
            icon_rect,
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        painter.circle_filled(icon_center, 30.0, Color32::from_rgb(52, 72, 100));
        if tile.is_settings {
            for (offset, knob) in [(-11.0, -5.0), (0.0, 8.0), (11.0, -8.0)] {
                let y = icon_center.y + offset;
                painter.line_segment(
                    [
                        Pos2::new(icon_center.x - 17.0, y),
                        Pos2::new(icon_center.x + 17.0, y),
                    ],
                    Stroke::new(2.0, TEXT),
                );
                painter.circle_filled(
                    Pos2::new(icon_center.x + knob, y),
                    4.2,
                    Color32::from_rgb(52, 72, 100),
                );
                painter.circle_stroke(
                    Pos2::new(icon_center.x + knob, y),
                    4.2,
                    Stroke::new(2.0, TEXT),
                );
            }
        } else {
            let fallback = tile.label.chars().next().unwrap_or('?').to_string();
            painter.text(
                icon_center,
                Align2::CENTER_CENTER,
                fallback,
                FontId::proportional(30.0),
                TEXT,
            );
        }
    }

    let label = truncate_label(&tile.label, 22);
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 20.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(17.0),
        TEXT,
    );
    if selected {
        painter.rect_stroke(
            rect,
            CornerRadius::same(18),
            Stroke::new(2.5, ACCENT_BORDER),
            StrokeKind::Inside,
        );
    }
    response
}

fn truncate_label(label: &str, max_chars: usize) -> String {
    let mut chars = label.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

impl Q2App {
    fn draw_modal(&mut self, ctx: &egui::Context) {
        match self.modal {
            Modal::None => {}
            Modal::BackMenu { selected } => {
                let labels = [
                    "Использовать как Home",
                    "Открыть настройки Android",
                    "Сбросить избранное",
                    "Перезагрузить приставку",
                ];
                let clicked = self.draw_dialog(ctx, "Q2 Home", &labels, selected, None);
                if let Some(index) = clicked {
                    self.modal_action(index);
                }
            }
            Modal::RebootConfirm { selected } => {
                let labels = ["Отмена", "Настройки Android"];
                let message = "Обычное приложение не может перезагрузить приставку на этой прошивке. Откройте настройки Android и выберите «Перезагрузка».";
                let clicked = self.draw_dialog(
                    ctx,
                    "Перезагрузка приставки",
                    &labels,
                    selected,
                    Some(message),
                );
                if let Some(index) = clicked {
                    self.modal_action(index);
                }
            }
        }
    }

    fn draw_dialog(
        &mut self,
        ctx: &egui::Context,
        title: &str,
        labels: &[&str],
        selected: usize,
        message: Option<&str>,
    ) -> Option<usize> {
        let mut clicked = None;
        egui::Area::new(egui::Id::unique("q2-dialog-backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(0.0, 0.0))
            .show(ctx, |ui| {
                let screen = ctx.content_rect();
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(150),
                );
            });
        egui::Area::new(egui::Id::unique("q2-dialog"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(DIALOG_BG)
                    .corner_radius(CornerRadius::same(22))
                    .inner_margin(egui::Margin::symmetric(34, 28))
                    .show(ui, |ui| {
                        ui.set_width(520.0);
                        ui.label(
                            RichText::new(title)
                                .font(FontId::proportional(28.0))
                                .color(TEXT),
                        );
                        if let Some(text) = message {
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(text)
                                    .font(FontId::proportional(18.0))
                                    .color(TEXT_DIM),
                            );
                        }
                        ui.add_space(18.0);
                        for (index, label) in labels.iter().enumerate() {
                            let button = egui::Button::new(
                                RichText::new(*label)
                                    .font(FontId::proportional(23.0))
                                    .color(TEXT),
                            )
                            .fill(if selected == index { ACCENT } else { TILE })
                            .min_size(Vec2::new(520.0, 58.0));
                            if ui.add(button).clicked() {
                                clicked = Some(index);
                            }
                            ui.add_space(8.0);
                        }
                    });
            });
        clicked
    }
}
