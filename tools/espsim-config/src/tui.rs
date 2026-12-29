//! Interactive terminal configurator built with `ratatui` and `crossterm`.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use espsim_core::build_consts::{self, BuildConstSpec, ConstKind, ConstOwner};
use espsim_core::capabilities::Chip;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::board::{self, BoardProbe, DetectedPort};
use crate::budget::{self, BudgetStatus};
use crate::codegen;
use crate::config::SimConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    Constants(ConstOwner),
    ConfigureCaresensAir,
}

impl Screen {
    fn title(self) -> String {
        match self {
            Self::Main => "Configuration".into(),
            Self::Constants(owner) => format!("Configuration > {}", owner.title()),
            Self::ConfigureCaresensAir => "Configuration > CareSens Air Replay".into(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Main => "Configuration",
            Self::Constants(owner) => owner.submenu_label(),
            Self::ConfigureCaresensAir => "CareSens Air replay",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Chip,
    Dash,
    Omnipod5,
    Ypsopump,
    Medtrum,
    Tandem,
    Dana,
    Dexcom,
    VirtualPerson,
    CaresensAir,
    Display,
    UsbControl,
    AirReplayPath,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Chip => "Chip",
            Self::Dash => "Omnipod DASH",
            Self::Omnipod5 => "Omnipod 5",
            Self::Ypsopump => "YpsoPump",
            Self::Medtrum => "Medtrum Nano",
            Self::Tandem => "Tandem Mobi",
            Self::Dana => "Sooil Dana-i",
            Self::Dexcom => "Dexcom G6/G7",
            Self::VirtualPerson => "Virtual person glucose",
            Self::CaresensAir => "CareSens Air",
            Self::Display => "SSD1306 72x40 OLED",
            Self::UsbControl => "USB JSON-Lines bridge",
            Self::AirReplayPath => "Air replay path",
        }
    }

    fn is_checkbox(self) -> bool {
        matches!(
            self,
            Self::Dash
                | Self::Omnipod5
                | Self::Ypsopump
                | Self::Medtrum
                | Self::Tandem
                | Self::Dana
                | Self::Dexcom
                | Self::VirtualPerson
                | Self::CaresensAir
                | Self::Display
                | Self::UsbControl
        )
    }

    fn is_editable(self) -> bool {
        matches!(self, Self::AirReplayPath)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Field(Field),
    Const(&'static BuildConstSpec),
    Submenu(Screen),
    Back,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Row {
    Header(String),
    Item(ItemKind),
}

fn hdr(s: &str) -> Row {
    Row::Header(s.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmAction {
    Build,
    Flash,
    FactoryReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ConfirmModal {
    action: ConfirmAction,
    yes_selected: bool,
}

struct App {
    cfg: SimConfig,
    path: PathBuf,
    screen: Screen,
    nav_stack: Vec<(Screen, usize)>,
    selected: usize,
    preset_idx: usize,
    editing: Option<String>,
    confirm: Option<ConfirmModal>,
    board_ports: Vec<DetectedPort>,
    board_probe: Option<BoardProbe>,
    board_hint: Option<String>,
    status: String,
    dirty: bool,
}

impl App {
    #[cfg(test)]
    fn new(cfg: SimConfig, path: &Path) -> Self {
        Self::with_ports(cfg, path, Vec::new())
    }

    fn with_ports(cfg: SimConfig, path: &Path, board_ports: Vec<DetectedPort>) -> Self {
        let status = if let Some(p) = board_ports.first() {
            format!("Loaded {} | board: {}", path.display(), p.port)
        } else {
            format!("Loaded {}", path.display())
        };
        Self {
            cfg,
            path: path.to_path_buf(),
            screen: Screen::Main,
            nav_stack: Vec::new(),
            selected: 0,
            preset_idx: 0,
            editing: None,
            confirm: None,
            board_ports,
            board_probe: None,
            board_hint: None,
            status,
            dirty: false,
        }
    }

    fn open_confirm(&mut self, action: ConfirmAction) -> bool {
        if action == ConfirmAction::FactoryReset {
            self.confirm = Some(ConfirmModal {
                action,
                yes_selected: false,
            });
            return true;
        }
        let (errors, _) = self.cfg.validate();
        let report = budget::estimate(&self.cfg);
        let overflow = report.flash_status == BudgetStatus::Overflow
            || report.ram_status == BudgetStatus::Overflow;
        match action {
            ConfirmAction::Build => {
                if !errors.is_empty() || overflow {
                    self.status = "Fix validation/budget errors before building".into();
                    return false;
                }
            }
            ConfirmAction::Flash => {
                let needs_build = board::build_state(&self.cfg) != board::BuildState::Current;
                if !errors.is_empty() || (needs_build && overflow) {
                    self.status = "Fix validation/budget errors before flashing".into();
                    return false;
                }
            }
            ConfirmAction::FactoryReset => unreachable!(),
        }
        self.confirm = Some(ConfirmModal {
            action,
            yes_selected: true,
        });
        true
    }

    fn handle_confirm_key(&mut self, code: KeyCode) -> Option<ConfirmAction> {
        let mut modal = self.confirm?;
        match code {
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Tab
            | KeyCode::Char('h')
            | KeyCode::Char('l') => {
                modal.yes_selected = !modal.yes_selected;
                self.confirm = Some(modal);
                None
            }
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                self.confirm = None;
                Some(modal.action)
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.confirm = None;
                self.status = "Cancelled".into();
                None
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                self.confirm = None;
                if modal.yes_selected {
                    Some(modal.action)
                } else {
                    self.status = "Cancelled".into();
                    None
                }
            }
            _ => None,
        }
    }

    fn apply_probe(&mut self, probe: BoardProbe) {
        if probe.ready {
            self.board_hint = None;
            if let Some(chip) = probe.chip {
                if self.cfg.chip != chip {
                    self.cfg.set_chip(chip);
                    self.dirty = true;
                }
            }
            self.status = format!("Probed {}: {}", probe.port, probe.detail);
        } else {
            self.board_hint = probe
                .hint
                .clone()
                .or_else(|| Some(board::BOOTLOADER_HINT.to_string()));
            self.status = format!("{}: {}", probe.port, probe.detail);
        }
        self.board_probe = Some(probe);
    }

    fn detect_and_probe(&mut self) {
        self.board_ports = board::detect_ports();
        if let Some(first) = self.board_ports.first().cloned() {
            let probe = board::probe_board(&first.port);
            self.apply_probe(probe);
        } else {
            self.board_probe = None;
            self.board_hint = Some(format!(
                "No ESP32 serial port detected. {}",
                board::BOOTLOADER_HINT
            ));
            self.status = "No ESP32 board detected".into();
        }
    }

    fn rows_for_screen(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        match self.screen {
            Screen::Main => {
                rows.push(hdr("Target Board"));
                rows.push(Row::Item(ItemKind::Field(Field::Chip)));

                rows.push(hdr("Pumps"));
                rows.push(Row::Item(ItemKind::Field(Field::Dash)));
                rows.push(Row::Item(ItemKind::Field(Field::Omnipod5)));
                rows.push(Row::Item(ItemKind::Field(Field::Ypsopump)));
                rows.push(Row::Item(ItemKind::Field(Field::Medtrum)));
                rows.push(Row::Item(ItemKind::Field(Field::Tandem)));
                rows.push(Row::Item(ItemKind::Field(Field::Dana)));

                rows.push(hdr("CGMs"));
                rows.push(Row::Item(ItemKind::Field(Field::Dexcom)));
                rows.push(Row::Item(ItemKind::Field(Field::CaresensAir)));

                rows.push(hdr("Glucose Simulators"));
                rows.push(Row::Item(ItemKind::Field(Field::VirtualPerson)));

                rows.push(hdr("Features"));
                rows.push(Row::Item(ItemKind::Field(Field::Display)));
                rows.push(Row::Item(ItemKind::Field(Field::UsbControl)));

                let device_submenus: Vec<Screen> = ConstOwner::DEVICE_OWNERS
                    .iter()
                    .copied()
                    .filter(|&o| {
                        self.cfg.is_owner_enabled(o) && build_consts::owner_has_constants(o)
                    })
                    .map(Screen::Constants)
                    .chain(
                        self.cfg
                            .cgms
                            .caresens_air
                            .then_some(Screen::ConfigureCaresensAir),
                    )
                    .collect();
                if !device_submenus.is_empty() {
                    rows.push(hdr("Build Constants"));
                    for sub in device_submenus {
                        rows.push(Row::Item(ItemKind::Submenu(sub)));
                    }
                }

                rows.push(hdr("Board Constants"));
                for &owner in ConstOwner::BOARD_OWNERS {
                    rows.push(Row::Item(ItemKind::Submenu(Screen::Constants(owner))));
                }
            }
            Screen::Constants(owner) => {
                rows.push(Row::Header(format!(
                    "{} — Compile-Time Constants",
                    owner.title()
                )));
                for spec in build_consts::for_owner(owner) {
                    rows.push(Row::Item(ItemKind::Const(spec)));
                }
                rows.push(Row::Item(ItemKind::Back));
            }
            Screen::ConfigureCaresensAir => {
                rows.push(hdr("CareSens Air"));
                rows.push(Row::Item(ItemKind::Field(Field::AirReplayPath)));
                rows.push(Row::Item(ItemKind::Back));
            }
        }
        rows
    }

    fn selectable_items(&self) -> Vec<ItemKind> {
        self.rows_for_screen()
            .into_iter()
            .filter_map(|row| match row {
                Row::Item(item) => Some(item),
                Row::Header(_) => None,
            })
            .collect()
    }

    fn clamp_selected(&mut self) {
        let count = self.selectable_items().len();
        if count == 0 {
            self.selected = 0;
        } else if self.selected >= count {
            self.selected = count - 1;
        }
    }

    fn current_item(&self) -> Option<ItemKind> {
        self.selectable_items().get(self.selected).copied()
    }

    fn enter_screen(&mut self, next: Screen) {
        self.nav_stack.push((self.screen, self.selected));
        self.screen = next;
        self.selected = 0;
    }

    fn go_back(&mut self) -> bool {
        if let Some((prev_screen, prev_selected)) = self.nav_stack.pop() {
            self.screen = prev_screen;
            self.selected = prev_selected;
            self.clamp_selected();
            true
        } else {
            false
        }
    }

    fn move_up(&mut self) {
        let count = self.selectable_items().len();
        if count == 0 {
            return;
        }
        if self.selected > 0 {
            self.selected -= 1;
        } else {
            self.selected = count - 1;
        }
    }

    fn move_down(&mut self) {
        let count = self.selectable_items().len();
        if count == 0 {
            return;
        }
        self.selected = (self.selected + 1) % count;
    }

    fn value_string(&self, f: Field) -> String {
        match f {
            Field::Chip => self.cfg.chip.as_str().into(),
            Field::Dash => check(self.cfg.pumps.dash),
            Field::Omnipod5 => check(self.cfg.pumps.omnipod5),
            Field::Ypsopump => check(self.cfg.pumps.ypsopump),
            Field::Medtrum => check(self.cfg.pumps.medtrum),
            Field::Tandem => check(self.cfg.pumps.tandem),
            Field::Dana => check(self.cfg.pumps.dana),
            Field::Dexcom => check(self.cfg.cgms.dexcom),
            Field::VirtualPerson => check(self.cfg.cgms.virtual_person),
            Field::CaresensAir => check(self.cfg.cgms.caresens_air),
            Field::Display => check(self.cfg.features.display),
            Field::UsbControl => check(self.cfg.features.usb_control),
            Field::AirReplayPath => self
                .cfg
                .cgms
                .air_replay_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(synthetic)".into()),
        }
    }

    fn edit_seed(&self, f: Field) -> String {
        match f {
            Field::AirReplayPath => self
                .cfg
                .cgms
                .air_replay_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            other => self.value_string(other),
        }
    }

    fn submenu_summary(&self, screen: Screen) -> String {
        match screen {
            Screen::Constants(owner) => build_consts::for_owner(owner)
                .map(|spec| self.cfg.display_const(spec))
                .collect::<Vec<_>>()
                .join(", "),
            Screen::ConfigureCaresensAir => self
                .cfg
                .cgms
                .air_replay_path
                .as_ref()
                .map(|p| {
                    p.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.display().to_string())
                })
                .unwrap_or_else(|| "synthetic".into()),
            Screen::Main => String::new(),
        }
    }

    fn configurable_submenu(&self, f: Field) -> Option<(Screen, bool)> {
        match f {
            Field::Dash if build_consts::owner_has_constants(ConstOwner::PumpDash) => {
                Some((Screen::Constants(ConstOwner::PumpDash), self.cfg.pumps.dash))
            }
            Field::Omnipod5 if build_consts::owner_has_constants(ConstOwner::PumpO5) => Some((
                Screen::Constants(ConstOwner::PumpO5),
                self.cfg.pumps.omnipod5,
            )),
            Field::Ypsopump if build_consts::owner_has_constants(ConstOwner::PumpYpso) => Some((
                Screen::Constants(ConstOwner::PumpYpso),
                self.cfg.pumps.ypsopump,
            )),
            Field::Medtrum if build_consts::owner_has_constants(ConstOwner::PumpMedtrum) => Some((
                Screen::Constants(ConstOwner::PumpMedtrum),
                self.cfg.pumps.medtrum,
            )),
            Field::Tandem if build_consts::owner_has_constants(ConstOwner::PumpTandem) => Some((
                Screen::Constants(ConstOwner::PumpTandem),
                self.cfg.pumps.tandem,
            )),
            Field::Dana if build_consts::owner_has_constants(ConstOwner::PumpDana) => {
                Some((Screen::Constants(ConstOwner::PumpDana), self.cfg.pumps.dana))
            }
            Field::Dexcom if build_consts::owner_has_constants(ConstOwner::CgmDexcom) => Some((
                Screen::Constants(ConstOwner::CgmDexcom),
                self.cfg.cgms.dexcom,
            )),
            Field::CaresensAir => Some((Screen::ConfigureCaresensAir, self.cfg.cgms.caresens_air)),
            Field::Display if build_consts::owner_has_constants(ConstOwner::Display) => Some((
                Screen::Constants(ConstOwner::Display),
                self.cfg.features.display,
            )),
            _ => None,
        }
    }

    fn activate(&mut self) {
        let Some(item) = self.current_item() else {
            return;
        };
        match item {
            ItemKind::Submenu(screen) => self.enter_screen(screen),
            ItemKind::Back => {
                self.go_back();
            }
            ItemKind::Const(spec) => {
                if matches!(spec.kind, ConstKind::Enum { .. }) {
                    if let Some(next) = self.cfg.cycle_enum_const(spec) {
                        self.dirty = true;
                        self.status = format!("{} = {next}", spec.env_var);
                    }
                } else {
                    self.editing = Some(self.cfg.get_const(spec));
                }
            }
            ItemKind::Field(field) => match field {
                Field::Chip => {
                    let next = match self.cfg.chip {
                        Chip::Esp32S3 => Chip::Esp32C3,
                        Chip::Esp32C3 => Chip::Esp32S3,
                    };
                    self.cfg.set_chip(next);
                    self.dirty = true;
                }
                Field::Dash => {
                    self.cfg.pumps.dash = !self.cfg.pumps.dash;
                    if !self.cfg.pumps.dash {
                        self.cfg.pumps.omnipod5 = false;
                    }
                    self.dirty = true;
                }
                Field::Omnipod5 => {
                    self.cfg.pumps.omnipod5 = !self.cfg.pumps.omnipod5;
                    if self.cfg.pumps.omnipod5 {
                        self.cfg.pumps.dash = true;
                    }
                    self.dirty = true;
                }
                Field::Ypsopump => {
                    self.cfg.pumps.ypsopump = !self.cfg.pumps.ypsopump;
                    self.dirty = true;
                }
                Field::Medtrum => {
                    self.cfg.pumps.medtrum = !self.cfg.pumps.medtrum;
                    self.dirty = true;
                }
                Field::Tandem => {
                    self.cfg.pumps.tandem = !self.cfg.pumps.tandem;
                    self.dirty = true;
                }
                Field::Dana => {
                    self.cfg.pumps.dana = !self.cfg.pumps.dana;
                    self.dirty = true;
                }
                Field::Dexcom => {
                    self.cfg.cgms.dexcom = !self.cfg.cgms.dexcom;
                    self.dirty = true;
                }
                Field::VirtualPerson => {
                    self.cfg.cgms.virtual_person = !self.cfg.cgms.virtual_person;
                    self.dirty = true;
                }
                Field::CaresensAir => {
                    self.cfg.cgms.caresens_air = !self.cfg.cgms.caresens_air;
                    if !self.cfg.cgms.caresens_air {
                        self.cfg.cgms.air_replay_path = None;
                    }
                    self.dirty = true;
                }
                Field::Display => {
                    self.cfg.features.display = !self.cfg.features.display;
                    self.dirty = true;
                }
                Field::UsbControl => {
                    self.cfg.features.usb_control = !self.cfg.features.usb_control;
                    self.dirty = true;
                }
                editable => {
                    self.editing = Some(self.edit_seed(editable));
                }
            },
        }
        self.clamp_selected();
    }

    fn edit_or_configure(&mut self, allow_inline_edit: bool) {
        let Some(item) = self.current_item() else {
            return;
        };
        match item {
            ItemKind::Submenu(screen) => self.enter_screen(screen),
            ItemKind::Const(spec) => {
                if allow_inline_edit {
                    if matches!(spec.kind, ConstKind::Enum { .. }) {
                        if let Some(next) = self.cfg.cycle_enum_const(spec) {
                            self.dirty = true;
                            self.status = format!("{} = {next}", spec.env_var);
                        }
                    } else {
                        self.editing = Some(self.cfg.get_const(spec));
                    }
                }
            }
            ItemKind::Field(field) => {
                if let Some((screen, enabled)) = self.configurable_submenu(field) {
                    if enabled {
                        self.enter_screen(screen);
                    } else {
                        self.status =
                            format!("Enable {} first (Space) to configure it", field.label());
                    }
                } else if allow_inline_edit && field.is_editable() {
                    self.editing = Some(self.edit_seed(field));
                }
            }
            ItemKind::Back => {}
        }
    }

    fn commit_edit(&mut self) {
        let Some(val) = self.editing.take() else {
            return;
        };
        match self.current_item() {
            Some(ItemKind::Const(spec)) => match self.cfg.set_const(spec, &val) {
                Ok(stored) => {
                    self.dirty = true;
                    if stored.is_empty() {
                        self.status = format!("{} cleared (random)", spec.env_var);
                    } else if spec.key == "wifi.ap_password" {
                        self.status = format!("{} updated", spec.env_var);
                    } else {
                        self.status = format!("{} = {stored}", spec.env_var);
                    }
                }
                Err(msg) => {
                    self.status = msg;
                }
            },
            Some(ItemKind::Field(Field::AirReplayPath)) => {
                let trimmed = val.trim();
                if trimmed.is_empty() {
                    self.cfg.cgms.air_replay_path = None;
                    self.status = "Air replay path cleared (synthetic)".into();
                } else {
                    self.cfg.cgms.air_replay_path = Some(PathBuf::from(trimmed));
                    self.status = format!("Air replay path = {trimmed}");
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn cycle_preset(&mut self) {
        let presets = SimConfig::presets();
        self.preset_idx = (self.preset_idx + 1) % presets.len();
        let (name, cfg) = &presets[self.preset_idx];
        self.cfg = cfg.clone();
        self.screen = Screen::Main;
        self.nav_stack.clear();
        self.clamp_selected();
        self.dirty = true;
        self.status = format!("Preset: {name}");
    }

    fn save(&mut self) {
        match self.cfg.save(&self.path) {
            Ok(()) => {
                self.dirty = false;
                self.status = format!("Saved {}", self.path.display());
            }
            Err(e) => {
                self.status = format!("Save error: {e}");
            }
        }
    }
}

fn check(b: bool) -> String {
    if b { "[x]" } else { "[ ]" }.into()
}

fn status_color(s: BudgetStatus) -> Color {
    match s {
        BudgetStatus::Ok => Color::Green,
        BudgetStatus::Tight => Color::Yellow,
        BudgetStatus::Overflow => Color::Red,
    }
}

fn centered_rect(max_width: u16, height: u16, area: Rect) -> Rect {
    let w = max_width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + area.width.saturating_sub(w) / 2;
    let y = area.y + area.height.saturating_sub(h) / 2;
    Rect::new(x, y, w, h)
}

fn draw_confirm_modal(
    frame: &mut Frame,
    app: &App,
    modal: ConfirmModal,
    plan: &codegen::BuildPlan,
) {
    let (title, border_color) = match modal.action {
        ConfirmAction::Build => (" Confirm Build ", Color::Cyan),
        ConfirmAction::Flash => (" Confirm Flash ", Color::Yellow),
        ConfirmAction::FactoryReset => (" Confirm Factory Reset (Wipe NVS) ", Color::Red),
    };

    let mut lines = Vec::new();
    match modal.action {
        ConfirmAction::FactoryReset => {
            let port_label = app
                .board_ports
                .first()
                .map(|p| p.port.as_str())
                .unwrap_or("auto-detect");
            lines.push(Line::from(format!("port: {port_label}")));
            lines.push(Line::from(format!(
                "region: nvs ({}, {} / 24 KB)",
                board::NVS_OFFSET,
                board::NVS_SIZE
            )));
            lines.push(Line::from(Span::styled(
                "Erases saved Wi-Fi credentials, BLE bonds, selected pump/CGM, device state, and history.",
                Style::default().fg(Color::Yellow),
            )));
            lines.push(Line::from(Span::styled(
                "Firmware stays installed; the board will reboot fresh.",
                Style::default().fg(Color::Gray),
            )));
        }
        ConfirmAction::Build | ConfirmAction::Flash => {
            lines.push(Line::from(format!(
                "chip: {} ({})",
                app.cfg.chip.as_str(),
                plan.target
            )));
            lines.push(Line::from(format!("features: {}", plan.features.join(","))));
            if modal.action == ConfirmAction::Flash {
                let port_label = app
                    .board_ports
                    .first()
                    .map(|p| p.port.as_str())
                    .unwrap_or("auto-detect");
                lines.push(Line::from(format!("port: {port_label}")));
                let note = match board::build_state(&app.cfg) {
                    board::BuildState::Current => "plan: flash existing ELF (NVS preserved)",
                    board::BuildState::Missing => {
                        "plan: build firmware first, then flash (NVS preserved)"
                    }
                    board::BuildState::Stale { .. } => {
                        "plan: rebuild (config changed), then flash (NVS preserved)"
                    }
                    board::BuildState::Unstamped => {
                        "plan: rebuild (external ELF), then flash (NVS preserved)"
                    }
                };
                lines.push(Line::from(Span::styled(
                    note,
                    Style::default().fg(Color::Gray),
                )));
            }
            if app.dirty {
                lines.push(Line::from(Span::styled(
                    format!("Unsaved changes will be saved to {}.", app.path.display()),
                    Style::default().fg(Color::Yellow),
                )));
            }
        }
    }
    lines.push(Line::from(""));

    let yes_style = if modal.yes_selected {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Green)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let no_style = if !modal.yes_selected {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Red)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    lines.push(
        Line::from(vec![
            Span::styled(" [ Yes ] ", yes_style),
            Span::raw("    "),
            Span::styled(" [ No ] ", no_style),
        ])
        .alignment(Alignment::Center),
    );
    lines.push(Line::from(""));
    lines.push(
        Line::from(Span::styled(
            "←/→/Tab: select   Enter: confirm   y/n   Esc: cancel",
            Style::default().fg(Color::DarkGray),
        ))
        .alignment(Alignment::Center),
    );

    let height = (lines.len() as u16).saturating_add(2);
    let area = centered_rect(64, height, frame.area());
    frame.render_widget(Clear, area);
    let popup = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(border_color)),
    );
    frame.render_widget(popup, area);
}

fn draw(frame: &mut Frame, app: &App) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(3),
        ])
        .split(frame.area());

    let dirty_mark = if app.dirty { " *" } else { "" };
    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " ESP-Sim Configurator ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "— {}{dirty_mark} ({})",
            app.path.display(),
            app.cfg.chip.as_str()
        )),
    ]))
    .block(Block::default().borders(Borders::ALL));
    frame.render_widget(header, outer[0]);

    let body = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(54), Constraint::Percentage(46)])
        .split(outer[1]);

    // Left: section-grouped interactive list.
    let rows = app.rows_for_screen();
    let mut selected_display_idx = None;
    let mut item_idx = 0usize;
    let items: Vec<ListItem> = rows
        .iter()
        .enumerate()
        .map(|(display_idx, row)| match row {
            Row::Header(title) => ListItem::new(Line::from(Span::styled(
                title.clone(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ))),
            Row::Item(kind) => {
                let is_selected = item_idx == app.selected;
                if is_selected {
                    selected_display_idx = Some(display_idx);
                }
                item_idx += 1;

                let line = match *kind {
                    ItemKind::Field(field) if field.is_checkbox() => {
                        let mut spans = vec![
                            Span::raw("  "),
                            Span::styled(
                                format!("{} ", app.value_string(field)),
                                Style::default().fg(Color::Yellow),
                            ),
                            Span::raw(format!("{:<24}", field.label())),
                        ];
                        if let Some((_, true)) = app.configurable_submenu(field) {
                            spans.push(Span::styled(
                                " [e] Constants",
                                Style::default().fg(Color::DarkGray),
                            ));
                        } else if field == Field::VirtualPerson && !app.cfg.cgms.any() {
                            spans.push(Span::styled(
                                " (requires a CGM)",
                                Style::default().fg(Color::DarkGray),
                            ));
                        }
                        Line::from(spans)
                    }
                    ItemKind::Field(field) => {
                        let val = if is_selected {
                            app.editing
                                .as_ref()
                                .map(|e| format!("{e}_"))
                                .unwrap_or_else(|| app.value_string(field))
                        } else {
                            app.value_string(field)
                        };
                        Line::from(vec![
                            Span::raw(format!("  {:<24} ", field.label())),
                            Span::styled(val, Style::default().fg(Color::Yellow)),
                        ])
                    }
                    ItemKind::Const(spec) => {
                        let val = if is_selected {
                            app.editing
                                .as_ref()
                                .map(|e| format!("{e}_"))
                                .unwrap_or_else(|| app.cfg.display_const(spec))
                        } else {
                            app.cfg.display_const(spec)
                        };
                        Line::from(vec![
                            Span::raw(format!("  {:<24} ", spec.label)),
                            Span::styled(val, Style::default().fg(Color::Yellow)),
                        ])
                    }
                    ItemKind::Submenu(screen) => Line::from(vec![
                        Span::raw("  "),
                        Span::styled("▸ ", Style::default().fg(Color::Cyan)),
                        Span::raw(format!("{:<24}", screen.label())),
                        Span::styled(
                            app.submenu_summary(screen),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]),
                    ItemKind::Back => {
                        let style = if is_selected {
                            Style::default()
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        Line::from(Span::styled("  ← Back", style))
                    }
                };
                ListItem::new(line)
            }
        })
        .collect();
    let mut state = ListState::default();
    state.select(selected_display_idx);
    let list = List::new(items)
        .block(
            Block::default()
                .title(app.screen.title())
                .borders(Borders::ALL),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_stateful_widget(list, body[0], &mut state);

    // Right: live budget gauges, Cargo features, validation messages.
    let report = budget::estimate(&app.cfg);
    let plan = codegen::build_plan(&app.cfg);
    let (errors, warnings) = app.cfg.validate();

    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(4),
            Constraint::Length(5),
            Constraint::Length(6),
            Constraint::Min(4),
        ])
        .split(body[1]);

    let flash_gauge = Gauge::default()
        .block(
            Block::default()
                .title("Flash OTA Slot")
                .borders(Borders::ALL),
        )
        .gauge_style(Style::default().fg(status_color(report.flash_status)))
        .percent(report.flash_pct.min(100) as u16)
        .label(format!(
            "{} / {} KB ({}%)",
            report.flash_used_kb, report.flash_limit_kb, report.flash_pct
        ));
    frame.render_widget(flash_gauge, right[0]);

    let ram_gauge = Gauge::default()
        .block(
            Block::default()
                .title("Internal SRAM")
                .borders(Borders::ALL),
        )
        .gauge_style(Style::default().fg(status_color(report.ram_status)))
        .percent(report.ram_pct.min(100) as u16)
        .label(format!(
            "{} / {} KB ({}%)",
            report.ram_used_kb, report.ram_limit_kb, report.ram_pct
        ));
    frame.render_widget(ram_gauge, right[1]);

    let mut board_lines = Vec::new();
    if let Some(ref p) = app.board_probe {
        let color = if p.ready { Color::Green } else { Color::Yellow };
        board_lines.push(Line::from(Span::styled(
            format!("{}: {}", p.port, p.detail),
            Style::default().fg(color),
        )));
    } else if let Some(first) = app.board_ports.first() {
        let tag = if first.is_espressif_usb_jtag {
            " (USB JTAG)"
        } else {
            ""
        };
        board_lines.push(Line::from(Span::styled(
            format!("{}{tag} — press d to probe", first.port),
            Style::default().fg(Color::Cyan),
        )));
    } else {
        board_lines.push(Line::from(Span::styled(
            "No ESP32 detected — plug in USB & press d",
            Style::default().fg(Color::DarkGray),
        )));
    }
    if let Some(ref hint) = app.board_hint {
        board_lines.push(Line::from(Span::styled(
            hint.clone(),
            Style::default().fg(Color::Yellow),
        )));
    }
    let board_box = Paragraph::new(board_lines)
        .wrap(Wrap { trim: false })
        .block(Block::default().title("Board").borders(Borders::ALL));
    frame.render_widget(board_box, right[2]);

    let (build_label, build_color) = match board::build_state(&app.cfg) {
        board::BuildState::Current => ("build: up to date", Color::Green),
        board::BuildState::Missing => ("build: not built (press b)", Color::Yellow),
        board::BuildState::Stale { .. } => (
            "build: stale — config changed (press b or f)",
            Color::Yellow,
        ),
        board::BuildState::Unstamped => ("build: external ELF — will rebuild on f", Color::Yellow),
    };
    let feats = Paragraph::new(vec![
        Line::from(format!("target: {}", plan.target)),
        Line::from(format!("features: {}", plan.features.join(","))),
        Line::from(Span::styled(build_label, Style::default().fg(build_color))),
    ])
    .wrap(Wrap { trim: false })
    .block(Block::default().title("Cargo Build").borders(Borders::ALL));
    frame.render_widget(feats, right[3]);

    let mut msg_lines = Vec::new();
    let diag_title = if let Some(ItemKind::Const(spec)) = app.current_item() {
        let def = if spec.default_s3 == spec.default_c3 {
            if spec.default_s3.is_empty() {
                "(random)".to_string()
            } else {
                spec.default_s3.to_string()
            }
        } else {
            format!("s3={}, c3={}", spec.default_s3, spec.default_c3)
        };
        let kind_str = match spec.kind {
            ConstKind::Int { min, max, unit } => {
                if unit.is_empty() {
                    format!("int {min}..={max}")
                } else {
                    format!("int {min}..={max} {unit}")
                }
            }
            ConstKind::Enum { options } => format!("enum {}", options.join(" | ")),
            ConstKind::Text {
                max_len,
                allow_empty,
                empty_label,
                ..
            } => {
                if allow_empty {
                    format!("text 0..={max_len} (empty = {empty_label})")
                } else {
                    format!("text 1..={max_len}")
                }
            }
        };
        msg_lines.push(Line::from(vec![
            Span::styled("const: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                spec.env_var,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        msg_lines.push(Line::from(format!("key: {}  |  default: {def}", spec.key)));
        msg_lines.push(Line::from(format!("type: {kind_str}")));
        msg_lines.push(Line::from(Span::styled(
            spec.description,
            Style::default().fg(Color::Gray),
        )));
        if !errors.is_empty() || !warnings.is_empty() {
            msg_lines.push(Line::from(""));
        }
        "Compile-Time Constant"
    } else {
        "Diagnostics"
    };
    for e in errors {
        msg_lines.push(Line::from(Span::styled(
            format!("ERR: {e}"),
            Style::default().fg(Color::Red),
        )));
    }
    for w in warnings {
        msg_lines.push(Line::from(Span::styled(
            format!("WARN: {w}"),
            Style::default().fg(Color::Yellow),
        )));
    }
    if diag_title == "Diagnostics" {
        for n in report.notes {
            msg_lines.push(Line::from(Span::styled(
                format!("• {n}"),
                Style::default().fg(Color::Gray),
            )));
        }
    }
    if msg_lines.is_empty() {
        msg_lines.push(Line::from(Span::styled(
            "All checks OK",
            Style::default().fg(Color::Green),
        )));
    }
    let notes = Paragraph::new(msg_lines)
        .wrap(Wrap { trim: false })
        .block(Block::default().title(diag_title).borders(Borders::ALL));
    frame.render_widget(notes, right[4]);

    let help = if app.confirm.is_some() {
        "←/→/Tab: choose Yes/No  Enter: confirm  y: yes  n/Esc: cancel"
    } else if app.editing.is_some() {
        match app.current_item() {
            Some(ItemKind::Field(Field::AirReplayPath)) => {
                "Enter: commit (empty = synthetic)  Esc: cancel  Backspace: delete"
            }
            Some(ItemKind::Const(spec)) => match spec.kind {
                ConstKind::Text {
                    allow_empty: true,
                    empty_label,
                    ..
                } => {
                    if empty_label == "(random)" {
                        "Enter: commit (empty = random)  Esc: cancel  Backspace: delete"
                    } else {
                        "Enter: commit (empty allowed)  Esc: cancel  Backspace: delete"
                    }
                }
                _ if spec.key == "dana.basal_rates" => {
                    "Enter: commit (1 rate or 24 comma-separated U/h)  Esc: cancel  Backspace: delete"
                }
                _ => "Enter: commit  Esc: cancel  Backspace: delete",
            },
            _ => "Enter: commit  Esc: cancel  Backspace: delete",
        }
    } else if app.screen != Screen::Main {
        "↑/↓: move  Space/Enter/e: edit  ←/Esc: back  d: detect  b: build  f: flash  w: wipe NVS  s: save  q: quit"
    } else {
        "↑/↓: move  Space/Enter: toggle  e: cfg  d: detect  b: build  f: flash  w: wipe NVS  p: preset  s: save  q: quit"
    };
    let footer = Paragraph::new(format!("{help}   |   {}", app.status))
        .block(Block::default().borders(Borders::ALL));
    frame.render_widget(footer, outer[2]);

    if let Some(modal) = app.confirm {
        draw_confirm_modal(frame, app, modal, &plan);
    }
}

fn with_suspended_tui<F>(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    f: F,
) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    let res = f();
    print!("\nPress Enter to return to configurator...");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);

    enable_raw_mode()?;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.clear()?;
    res
}

pub fn run(cfg: SimConfig, path: &Path) -> Result<()> {
    let ports = board::detect_ports();
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = run_loop(&mut terminal, App::with_ports(cfg, path, ports));

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    res
}

fn run_loop(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    mut app: App,
) -> Result<()> {
    loop {
        terminal.draw(|f| draw(f, &app))?;
        if let Event::Key(key) = event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if let Some(ref mut buf) = app.editing {
                match key.code {
                    KeyCode::Enter => app.commit_edit(),
                    KeyCode::Esc => app.editing = None,
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    KeyCode::Char(c) => buf.push(c),
                    _ => {}
                }
                continue;
            }
            if app.confirm.is_some() {
                if let Some(action) = app.handle_confirm_key(key.code) {
                    if action != ConfirmAction::FactoryReset && app.dirty {
                        app.save();
                    }
                    match action {
                        ConfirmAction::Build => execute_build(terminal, &mut app),
                        ConfirmAction::Flash => execute_flash(terminal, &mut app),
                        ConfirmAction::FactoryReset => execute_factory_reset(terminal, &mut app),
                    }
                }
                continue;
            }
            match key.code {
                KeyCode::Char('q') => break,
                KeyCode::Esc => {
                    if !app.go_back() {
                        break;
                    }
                }
                KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                    app.go_back();
                }
                KeyCode::Up | KeyCode::Char('k') => app.move_up(),
                KeyCode::Down | KeyCode::Char('j') => app.move_down(),
                KeyCode::Char(' ') | KeyCode::Enter => app.activate(),
                KeyCode::Char('e') => app.edit_or_configure(true),
                KeyCode::Right | KeyCode::Char('l') => app.edit_or_configure(false),
                KeyCode::Char('p') => app.cycle_preset(),
                KeyCode::Char('s') => app.save(),
                KeyCode::Char('d') => app.detect_and_probe(),
                KeyCode::Char('b') => {
                    app.open_confirm(ConfirmAction::Build);
                }
                KeyCode::Char('f') => {
                    app.open_confirm(ConfirmAction::Flash);
                }
                KeyCode::Char('w') => {
                    app.open_confirm(ConfirmAction::FactoryReset);
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn execute_build(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    app: &mut App,
) {
    let cfg = app.cfg.clone();
    match with_suspended_tui(terminal, || board::run_build(&cfg)) {
        Ok(()) => {
            app.board_hint = None;
            app.status = "Build succeeded".into();
        }
        Err(e) => {
            let msg = format!("{e:#}");
            app.board_hint = board::classify_error(&msg).map(|(_, h)| h);
            app.status = format!("Build failed: {e}");
        }
    }
}

fn execute_flash(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    app: &mut App,
) {
    let cfg = app.cfg.clone();
    let port = app.board_ports.first().map(|p| p.port.clone());
    let res = with_suspended_tui(terminal, || {
        match board::build_state(&cfg) {
            board::BuildState::Current => {}
            board::BuildState::Missing => {
                println!(
                    "No built firmware found for {}; building first...",
                    cfg.chip.as_str()
                );
                board::run_build(&cfg)?;
            }
            board::BuildState::Stale { built_features } => {
                if let Some(prev) = built_features {
                    println!(
                        "Existing ELF was built for different features ({prev}); rebuilding first..."
                    );
                } else {
                    println!("Existing ELF does not match current config; rebuilding first...");
                }
                board::run_build(&cfg)?;
            }
            board::BuildState::Unstamped => {
                println!(
                    "Existing ELF was built outside espsim-config; rebuilding to match current config..."
                );
                board::run_build(&cfg)?;
            }
        }
        board::run_flash(&cfg, port.as_deref())
    });
    match res {
        Ok(()) => {
            app.board_hint = None;
            app.status = "Flash succeeded".into();
        }
        Err(e) => {
            let msg = format!("{e:#}");
            app.board_hint = board::classify_error(&msg)
                .map(|(_, h)| h)
                .or_else(|| Some(board::BOOTLOADER_HINT.to_string()));
            app.status = format!("Flash failed: {e}");
        }
    }
}

fn execute_factory_reset(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    app: &mut App,
) {
    let port = app.board_ports.first().map(|p| p.port.clone());
    let res = with_suspended_tui(terminal, || board::run_factory_reset(port.as_deref()));
    match res {
        Ok(()) => {
            app.board_hint = None;
            app.status = "Factory reset complete (NVS wiped)".into();
        }
        Err(e) => {
            let msg = format!("{e:#}");
            app.board_hint = board::classify_error(&msg)
                .map(|(_, h)| h)
                .or_else(|| Some(board::BOOTLOADER_HINT.to_string()));
            app.status = format!("Factory reset failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CgmsConfig, PumpsConfig};

    fn test_app(cfg: SimConfig) -> App {
        App::new(cfg, Path::new("espsim.toml"))
    }

    fn select_item(app: &mut App, target: ItemKind) {
        let idx = app
            .selectable_items()
            .iter()
            .position(|&item| item == target)
            .unwrap_or_else(|| panic!("item {target:?} not found on {:?}", app.screen));
        app.selected = idx;
    }

    #[test]
    fn headers_precede_first_items_on_separate_lines() {
        let app = test_app(SimConfig::preset_all_s3());
        let rows = app.rows_for_screen();
        let expected_pairs = [
            (hdr("Target Board"), Row::Item(ItemKind::Field(Field::Chip))),
            (hdr("Pumps"), Row::Item(ItemKind::Field(Field::Dash))),
            (hdr("CGMs"), Row::Item(ItemKind::Field(Field::Dexcom))),
            (
                hdr("Glucose Simulators"),
                Row::Item(ItemKind::Field(Field::VirtualPerson)),
            ),
            (hdr("Features"), Row::Item(ItemKind::Field(Field::Display))),
            (
                hdr("Board Constants"),
                Row::Item(ItemKind::Submenu(Screen::Constants(ConstOwner::BoardWifi))),
            ),
        ];
        for (header, item) in expected_pairs {
            let pos = rows
                .iter()
                .position(|r| r == &header)
                .unwrap_or_else(|| panic!("missing header {header:?}"));
            assert_eq!(rows.get(pos + 1), Some(&item));
        }
    }

    #[test]
    fn build_constants_follow_enabled_devices() {
        let mut cfg = SimConfig::preset_all_s3();
        cfg.pumps = PumpsConfig::none();
        cfg.cgms = CgmsConfig {
            dexcom: true,
            virtual_person: true,
            caresens_air: false,
            air_replay_path: None,
        };
        cfg.features.display = false;
        let app = test_app(cfg);
        let rows = app.rows_for_screen();
        assert!(!rows.contains(&hdr("Build Constants")));
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpTandem
            ))))
        );
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpDana
            ))))
        );
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpMedtrum
            ))))
        );
        assert!(!rows.contains(&Row::Item(ItemKind::Submenu(Screen::ConfigureCaresensAir))));
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::Display
            ))))
        );

        let mut app = test_app(SimConfig::preset_all_s3());
        app.cfg.pumps.medtrum = false;
        app.cfg.cgms.caresens_air = false;
        let rows = app.rows_for_screen();
        assert!(rows.contains(&hdr("Build Constants")));
        assert!(
            rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpTandem
            ))))
        );
        assert!(
            rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpDana
            ))))
        );
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpMedtrum
            ))))
        );
        assert!(!rows.contains(&Row::Item(ItemKind::Submenu(Screen::ConfigureCaresensAir))));
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::Display
            ))))
        );
    }

    #[test]
    fn disabling_cgms_keeps_glucose_simulators_visible_and_clears_air_replay() {
        let mut app = test_app(SimConfig::preset_all_s3());
        app.cfg.cgms.air_replay_path = Some(PathBuf::from("capture.bin"));

        select_item(&mut app, ItemKind::Field(Field::CaresensAir));
        app.activate();
        assert!(!app.cfg.cgms.caresens_air);
        assert!(app.cfg.cgms.air_replay_path.is_none());
        assert!(app.cfg.cgms.virtual_person);

        select_item(&mut app, ItemKind::Field(Field::Dexcom));
        app.activate();
        assert!(!app.cfg.cgms.dexcom);
        assert!(app.cfg.cgms.virtual_person);
        assert!(app.rows_for_screen().contains(&hdr("Glucose Simulators")));
        assert!(app
            .selectable_items()
            .contains(&ItemKind::Field(Field::VirtualPerson)));
    }

    #[test]
    fn configure_key_and_back_navigation() {
        let mut app = test_app(SimConfig::preset_all_s3());
        select_item(&mut app, ItemKind::Field(Field::Tandem));
        let tandem_idx = app.selected;

        app.edit_or_configure(true);
        assert_eq!(app.screen, Screen::Constants(ConstOwner::PumpTandem));
        assert_eq!(
            app.selectable_items(),
            vec![
                ItemKind::Const(build_consts::find("tandem.history").unwrap()),
                ItemKind::Back
            ]
        );

        assert!(app.go_back());
        assert_eq!(app.screen, Screen::Main);
        assert_eq!(app.selected, tandem_idx);

        app.activate(); // Disable Tandem.
        assert!(!app.cfg.pumps.tandem);
        app.edit_or_configure(true);
        assert_eq!(app.screen, Screen::Main);
        assert!(app.status.contains("Enable Tandem Mobi first"));
    }

    #[test]
    fn submenus_and_commit_edit_work() {
        let mut app = test_app(SimConfig::preset_all_s3());

        select_item(
            &mut app,
            ItemKind::Submenu(Screen::Constants(ConstOwner::BoardWifi)),
        );
        app.activate();
        assert_eq!(app.screen, Screen::Constants(ConstOwner::BoardWifi));
        let timeout_spec = build_consts::find("wifi.join_timeout_s").unwrap();
        assert_eq!(
            app.selectable_items(),
            vec![
                ItemKind::Const(build_consts::find("wifi.ap_ssid_prefix").unwrap()),
                ItemKind::Const(build_consts::find("wifi.ap_password").unwrap()),
                ItemKind::Const(timeout_spec),
                ItemKind::Back,
            ]
        );
        select_item(&mut app, ItemKind::Const(timeout_spec));
        app.editing = Some("not-a-number".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.wifi_join_timeout_s, 60);
        assert!(app.status.contains("Invalid number"));
        app.editing = Some("90".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.wifi_join_timeout_s, 90);
        app.go_back();

        select_item(
            &mut app,
            ItemKind::Submenu(Screen::Constants(ConstOwner::BoardSystem)),
        );
        app.activate();
        let tz_spec = build_consts::find("system.tz").unwrap();
        assert_eq!(
            app.selectable_items(),
            vec![
                ItemKind::Const(build_consts::find("system.log_kb").unwrap()),
                ItemKind::Const(tz_spec),
                ItemKind::Back,
            ]
        );
        select_item(&mut app, ItemKind::Const(tz_spec));
        app.editing = Some("CET-1CEST".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.tz, "CET-1CEST");
        app.go_back();

        select_item(&mut app, ItemKind::Submenu(Screen::ConfigureCaresensAir));
        app.activate();
        select_item(&mut app, ItemKind::Field(Field::AirReplayPath));
        app.editing = Some("replays/air-replay.bin".into());
        app.commit_edit();
        assert_eq!(
            app.cfg.cgms.air_replay_path,
            Some(PathBuf::from("replays/air-replay.bin"))
        );
        app.editing = Some("   ".into());
        app.commit_edit();
        assert_eq!(app.cfg.cgms.air_replay_path, None);
    }

    #[test]
    fn switching_chip_updates_display_submenu() {
        let mut app = test_app(SimConfig::preset_all_s3());
        assert!(!app.cfg.features.display);
        assert!(!app
            .selectable_items()
            .contains(&ItemKind::Submenu(Screen::Constants(ConstOwner::Display))));

        select_item(&mut app, ItemKind::Field(Field::Chip));
        app.activate();
        assert_eq!(app.cfg.chip, Chip::Esp32C3);
        assert!(app.cfg.features.display);
        assert!(app
            .selectable_items()
            .contains(&ItemKind::Submenu(Screen::Constants(ConstOwner::Display))));
        assert_eq!(
            app.submenu_summary(Screen::Constants(ConstOwner::Display)),
            "5, 6"
        );
    }

    #[test]
    fn apply_probe_syncs_chip_and_sets_bootloader_hint() {
        let mut app = test_app(SimConfig::preset_all_s3());
        assert_eq!(app.cfg.chip, Chip::Esp32S3);
        assert!(!app.dirty);

        app.apply_probe(BoardProbe {
            port: "/dev/cu.usbmodem101".into(),
            chip: Some(Chip::Esp32C3),
            flash_mb: Some(4),
            mac: Some("aa:bb:cc:dd:ee:ff".into()),
            ready: true,
            detail: "esp32c3, 4 MB flash".into(),
            hint: None,
        });
        assert_eq!(app.cfg.chip, Chip::Esp32C3);
        assert!(app.dirty);
        assert!(app.board_hint.is_none());

        app.apply_probe(BoardProbe {
            port: "/dev/cu.usbmodem101".into(),
            chip: None,
            flash_mb: None,
            mac: None,
            ready: false,
            detail: "Not ready to flash".into(),
            hint: None,
        });
        let hint = app.board_hint.as_deref().unwrap_or("");
        assert!(hint.contains("Hold BOOT"));
        assert!(app.status.contains("Not ready to flash"));
    }

    #[test]
    fn confirm_modal_validates_and_handles_yes_no_keys() {
        let mut invalid = test_app(SimConfig::preset_all_s3());
        invalid.cfg.board.ap_password = "short".into();
        assert!(!invalid.open_confirm(ConfirmAction::Build));
        assert!(invalid.confirm.is_none());
        assert!(invalid.status.contains("validation/budget"));
        assert!(!invalid.open_confirm(ConfirmAction::Flash));
        assert!(invalid.confirm.is_none());

        let mut app = test_app(SimConfig::preset_all_s3());
        assert!(app.open_confirm(ConfirmAction::Build));
        assert_eq!(
            app.confirm,
            Some(ConfirmModal {
                action: ConfirmAction::Build,
                yes_selected: true,
            })
        );
        // Toggle to No and cancel with Enter.
        assert_eq!(app.handle_confirm_key(KeyCode::Right), None);
        assert!(!app.confirm.unwrap().yes_selected);
        assert_eq!(app.handle_confirm_key(KeyCode::Enter), None);
        assert!(app.confirm.is_none());
        assert_eq!(app.status, "Cancelled");

        // Toggle Left/Tab and confirm with Enter.
        assert!(app.open_confirm(ConfirmAction::Flash));
        assert_eq!(app.handle_confirm_key(KeyCode::Tab), None);
        assert!(!app.confirm.unwrap().yes_selected);
        assert_eq!(app.handle_confirm_key(KeyCode::Left), None);
        assert!(app.confirm.unwrap().yes_selected);
        assert_eq!(
            app.handle_confirm_key(KeyCode::Enter),
            Some(ConfirmAction::Flash)
        );
        assert!(app.confirm.is_none());

        // Shortcuts y / n / Esc.
        assert!(app.open_confirm(ConfirmAction::Build));
        assert_eq!(
            app.handle_confirm_key(KeyCode::Char('y')),
            Some(ConfirmAction::Build)
        );
        assert!(app.open_confirm(ConfirmAction::Flash));
        assert_eq!(app.handle_confirm_key(KeyCode::Char('n')), None);
        assert!(app.confirm.is_none());
        assert!(app.open_confirm(ConfirmAction::Flash));
        assert_eq!(app.handle_confirm_key(KeyCode::Esc), None);
        assert!(app.confirm.is_none());
    }

    #[test]
    fn factory_reset_modal_defaults_to_no_and_ignores_config_errors() {
        let mut invalid = test_app(SimConfig::preset_all_s3());
        invalid.cfg.board.ap_password = "short".into();
        assert!(invalid.open_confirm(ConfirmAction::FactoryReset));
        assert_eq!(
            invalid.confirm,
            Some(ConfirmModal {
                action: ConfirmAction::FactoryReset,
                yes_selected: false,
            })
        );
        // Pressing Enter immediately cancels because No is selected by default.
        assert_eq!(invalid.handle_confirm_key(KeyCode::Enter), None);
        assert!(invalid.confirm.is_none());
        assert_eq!(invalid.status, "Cancelled");

        // Re-open, move to Yes, and confirm.
        assert!(invalid.open_confirm(ConfirmAction::FactoryReset));
        assert_eq!(invalid.handle_confirm_key(KeyCode::Tab), None);
        assert!(invalid.confirm.unwrap().yes_selected);
        assert_eq!(
            invalid.handle_confirm_key(KeyCode::Enter),
            Some(ConfirmAction::FactoryReset)
        );
        assert!(invalid.confirm.is_none());
    }

    #[test]
    fn centered_rect_clamps_to_small_area() {
        let big = Rect::new(0, 0, 120, 40);
        let r = centered_rect(64, 10, big);
        assert_eq!(r, Rect::new(28, 15, 64, 10));

        let small = Rect::new(2, 1, 30, 6);
        let rs = centered_rect(64, 10, small);
        assert_eq!(rs, Rect::new(2, 1, 30, 6));
    }

    #[test]
    fn dana_field_toggles_and_follows_tandem() {
        let mut app = test_app(SimConfig::preset_dana_dexcom_c3());
        assert!(app.cfg.pumps.dana);
        assert_eq!(app.value_string(Field::Dana), "[x]");
        assert_eq!(Field::Dana.label(), "Sooil Dana-i");
        assert!(Field::Dana.is_checkbox());

        let items = app.selectable_items();
        let tandem_pos = items
            .iter()
            .position(|&i| i == ItemKind::Field(Field::Tandem))
            .unwrap();
        assert_eq!(
            items.get(tandem_pos + 1),
            Some(&ItemKind::Field(Field::Dana))
        );

        select_item(&mut app, ItemKind::Field(Field::Dana));
        app.activate();
        assert!(!app.cfg.pumps.dana);
        assert_eq!(app.value_string(Field::Dana), "[ ]");
        assert!(app.dirty);

        app.activate();
        assert!(app.cfg.pumps.dana);
        assert_eq!(app.value_string(Field::Dana), "[x]");
    }

    #[test]
    fn configure_dana_submenu_and_editing_work() {
        let mut app = test_app(SimConfig::preset_dana_dexcom_c3());
        select_item(&mut app, ItemKind::Field(Field::Dana));
        app.edit_or_configure(true);
        assert_eq!(app.screen, Screen::Constants(ConstOwner::PumpDana));
        let sn = build_consts::find("dana.serial").unwrap();
        let pin = build_consts::find("dana.pairing_code").unwrap();
        let res = build_consts::find("dana.reservoir_u").unwrap();
        let prof = build_consts::find("dana.basal_profile").unwrap();
        let rates = build_consts::find("dana.basal_rates").unwrap();
        assert_eq!(
            app.selectable_items(),
            vec![
                ItemKind::Const(sn),
                ItemKind::Const(pin),
                ItemKind::Const(res),
                ItemKind::Const(prof),
                ItemKind::Const(rates),
                ItemKind::Back,
            ]
        );
        assert_eq!(app.cfg.display_const(sn), "(random)");
        assert_eq!(app.cfg.get_const(sn), "");
        assert_eq!(app.cfg.display_const(pin), "123456");

        select_item(&mut app, ItemKind::Const(sn));
        app.editing = Some("sim12345ab".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.dana_serial, "SIM12345AB");

        select_item(&mut app, ItemKind::Const(pin));
        app.editing = Some("   ".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.dana_pairing_code, "");
        assert_eq!(app.cfg.display_const(pin), "(random)");

        select_item(&mut app, ItemKind::Const(res));
        app.editing = Some("220".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.dana_reservoir_u, 220);

        select_item(&mut app, ItemKind::Const(prof));
        app.activate();
        assert_eq!(app.cfg.display_const(prof), "B");

        select_item(&mut app, ItemKind::Const(rates));
        app.editing = Some("0.85".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.dana_basal_rates, "0.85");
    }
}
