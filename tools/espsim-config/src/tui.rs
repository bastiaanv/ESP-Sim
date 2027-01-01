//! Interactive terminal configurator built with `ratatui` and `crossterm`.
//!
//! SPDX-License-Identifier: GPL-3.0-or-later

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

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

use crate::board::{self, ConnectedBoard, FirmwareStatus};
use crate::budget::{self, BudgetStatus};
use crate::codegen;
use crate::config::SimConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Main,
    SelectBoard,
    Constants(ConstOwner),
    ConfigureCaresensAir,
}

impl Screen {
    fn title(self) -> String {
        match self {
            Self::Main => "Configuration".into(),
            Self::SelectBoard => "Configuration > Select Connected Board".into(),
            Self::Constants(owner) => format!("Configuration > {}", owner.title()),
            Self::ConfigureCaresensAir => "Configuration > Configure CareSens Air".into(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Main => "Configuration",
            Self::SelectBoard => "Select Board",
            Self::Constants(owner) => owner.submenu_label(),
            Self::ConfigureCaresensAir => "Configure CareSens Air",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Board,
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
    Eversense,
    Display,
    UsbControl,
    AirReplayPath,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Board => "Device",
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
            Self::Eversense => "Eversense E3",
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
                | Self::Eversense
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
    Board(usize),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeSync {
    Always,
    #[cfg(test)]
    IfClean,
    #[cfg(test)]
    Never,
}

struct ProbeOutcome {
    boards: Vec<ConnectedBoard>,
    sync: ProbeSync,
    manual: bool,
    auto_identified: bool,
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
    boards: Vec<ConnectedBoard>,
    selected_board: usize,
    board_hint: Option<String>,
    identifying: bool,
    probing: bool,
    probe_rx: Option<mpsc::Receiver<ProbeOutcome>>,
    status: String,
    dirty: bool,
}

impl App {
    #[cfg(test)]
    fn new(cfg: SimConfig, path: &Path) -> Self {
        Self::with_boards(cfg, path, Vec::new())
    }

    fn with_boards(cfg: SimConfig, path: &Path, boards: Vec<ConnectedBoard>) -> Self {
        let status = if let Some(b) = boards.first() {
            format!("Loaded {} | board: {}", path.display(), b.port.port)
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
            boards,
            selected_board: 0,
            board_hint: None,
            identifying: false,
            probing: false,
            probe_rx: None,
            status,
            dirty: false,
        }
    }

    fn active_board(&self) -> Option<&ConnectedBoard> {
        self.boards.get(self.selected_board)
    }

    fn locked_chip(&self) -> Option<Chip> {
        self.active_board().and_then(|b| b.chip)
    }

    fn identify_target_index(&self) -> Option<usize> {
        if self.screen == Screen::SelectBoard {
            if let Some(ItemKind::Board(idx)) = self.current_item() {
                return Some(idx);
            }
        }
        if self.boards.is_empty() {
            None
        } else {
            Some(self.selected_board.min(self.boards.len() - 1))
        }
    }

    fn select_board(&mut self, idx: usize) {
        if idx >= self.boards.len() {
            return;
        }
        self.selected_board = idx;
        if self.identifying {
            board::stop_identify_boards(&mut self.boards);
            self.identifying = false;
        }
        let synced = if let Some(chip) = self.boards[idx].chip {
            if self.cfg.chip != chip {
                self.cfg.set_chip(chip);
                self.dirty = true;
                Some(chip)
            } else {
                None
            }
        } else {
            None
        };
        let b = &self.boards[idx];
        self.board_hint = b.hint.clone();
        self.status = match synced {
            Some(chip) => format!(
                "Selected #{} {}: {} (chip synced to {})",
                b.index,
                b.port.port,
                b.status_label(),
                chip.as_str()
            ),
            None => format!(
                "Selected #{} {}: {}",
                b.index,
                b.port.port,
                b.status_label()
            ),
        };
    }

    fn toggle_identify(&mut self, duration_s: u8) {
        let Some(target_idx) = self.identify_target_index() else {
            self.status = "No connected board to identify".into();
            return;
        };
        if self.boards[target_idx].identifying {
            board::stop_identify_board(&mut self.boards[target_idx]);
            self.identifying = self.boards.iter().any(|b| b.identifying);
            self.status = format!("Stopped identifying #{}", self.boards[target_idx].index);
            return;
        }
        for (i, b) in self.boards.iter_mut().enumerate() {
            if i != target_idx && b.identifying {
                board::stop_identify_board(b);
            }
        }
        if !self.boards[target_idx].supports_identify() {
            self.identifying = false;
            let b = &self.boards[target_idx];
            self.status = format!(
                "#{} {} does not support LED identify (flash ESP-Sim first)",
                b.index, b.port.port
            );
            return;
        }
        let ok = board::identify_board(&mut self.boards[target_idx], duration_s);
        self.identifying = ok;
        let b = &self.boards[target_idx];
        if ok {
            let (cname, _) = b.color_info();
            self.status = format!(
                "Identifying #{} ({cname} · {}x) for {duration_s}s — press i to stop",
                b.index, b.index
            );
        } else {
            self.status = format!("Failed to reach #{} {} for identify", b.index, b.port.port);
        }
    }

    fn chip_mismatch_warning(&self) -> Option<String> {
        let detected = self.active_board().and_then(|b| b.chip)?;
        (detected != self.cfg.chip).then(|| {
            format!(
                "Selected board is {}, but target is {}.",
                detected.as_str(),
                self.cfg.chip.as_str()
            )
        })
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
                if let Some(warn) = self.chip_mismatch_warning() {
                    self.status = format!("Flash blocked: {warn} Press d to re-probe.");
                    return false;
                }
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

    #[cfg(test)]
    fn apply_probe_boards(&mut self, boards: Vec<ConnectedBoard>, sync: ProbeSync) {
        self.apply_probe_outcome(ProbeOutcome {
            boards,
            sync,
            manual: true,
            auto_identified: false,
        });
    }

    fn apply_probe_outcome(&mut self, outcome: ProbeOutcome) {
        let prev_port = self.active_board().map(|b| b.port.port.clone());
        self.boards = outcome.boards;
        self.identifying = outcome.auto_identified || self.boards.iter().any(|b| b.identifying);

        if self.boards.is_empty() {
            self.selected_board = 0;
            if outcome.manual {
                self.board_hint = Some(format!(
                    "No ESP32 serial port detected. {}",
                    board::BOOTLOADER_HINT
                ));
                self.status = "No ESP32 board detected".into();
            } else {
                self.board_hint = None;
            }
            return;
        }

        // Preserve previously selected port across re-probes when still present.
        self.selected_board = prev_port
            .and_then(|prev| self.boards.iter().position(|b| b.port.port == prev))
            .unwrap_or(0);

        let sync_chip = match outcome.sync {
            ProbeSync::Always => true,
            #[cfg(test)]
            ProbeSync::IfClean => !self.dirty,
            #[cfg(test)]
            ProbeSync::Never => false,
        };
        let mut mismatch = false;
        let mut synced_chip = None;
        let (port_str, detail, ready, hint) = {
            let b = &self.boards[self.selected_board];
            (
                b.port.port.clone(),
                b.detail.clone(),
                b.ready,
                b.hint.clone(),
            )
        };
        if ready {
            self.board_hint = None;
            if let Some(chip) = self.boards[self.selected_board].chip {
                if self.cfg.chip != chip {
                    if sync_chip {
                        synced_chip = Some(chip);
                    } else {
                        mismatch = true;
                    }
                }
            }
            if let Some(chip) = synced_chip {
                self.cfg.set_chip(chip);
                self.dirty = true;
            }
            let multi = if self.boards.len() > 1 {
                format!(" ({} boards connected)", self.boards.len())
            } else {
                String::new()
            };
            if mismatch {
                self.status = format!(
                    "Probed {port_str}: {detail} (mismatch with target {}){multi}",
                    self.cfg.chip.as_str()
                );
            } else {
                self.status = format!("Probed {port_str}: {detail}{multi}");
            }
        } else {
            self.board_hint = hint.or_else(|| Some(board::BOOTLOADER_HINT.to_string()));
            self.status = format!("{port_str}: {detail}");
        }
    }

    fn start_async_probe(&mut self, sync: ProbeSync, manual: bool, auto_identify_multi: bool) {
        if self.probing {
            return;
        }
        self.probing = true;
        if manual {
            self.status = "Probing connected boards…".into();
        }
        let (tx, rx) = mpsc::channel();
        self.probe_rx = Some(rx);
        thread::spawn(move || {
            let boards = board::probe_all_boards(auto_identify_multi);
            let auto_identified = boards.iter().any(|b| b.identifying);
            let _ = tx.send(ProbeOutcome {
                boards,
                sync,
                manual,
                auto_identified,
            });
        });
    }

    fn poll_probe(&mut self) -> bool {
        let Some(ref rx) = self.probe_rx else {
            return false;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.probing = false;
                self.probe_rx = None;
                self.apply_probe_outcome(outcome);
                true
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.probing = false;
                self.probe_rx = None;
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
        }
    }

    fn wait_for_probe(&mut self) {
        if let Some(rx) = self.probe_rx.take() {
            self.probing = false;
            if let Ok(outcome) = rx.recv() {
                self.apply_probe_outcome(outcome);
            }
        }
    }

    fn rows_for_screen(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        match self.screen {
            Screen::Main => {
                rows.push(hdr("Target Board"));
                rows.push(Row::Item(ItemKind::Field(Field::Board)));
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
                rows.push(Row::Item(ItemKind::Field(Field::Eversense)));

                rows.push(hdr("Glucose Simulators"));
                rows.push(Row::Item(ItemKind::Field(Field::VirtualPerson)));

                rows.push(hdr("Features"));
                rows.push(Row::Item(ItemKind::Field(Field::Display)));
                rows.push(Row::Item(ItemKind::Field(Field::UsbControl)));

                rows.push(hdr("Board Configuration"));
                for &owner in ConstOwner::BOARD_OWNERS {
                    rows.push(Row::Item(ItemKind::Submenu(Screen::Constants(owner))));
                }
            }
            Screen::SelectBoard => {
                rows.push(hdr("Connected Boards"));
                for i in 0..self.boards.len() {
                    rows.push(Row::Item(ItemKind::Board(i)));
                }
                rows.push(Row::Item(ItemKind::Back));
            }
            Screen::Constants(owner) => {
                rows.push(Row::Header(owner.title().to_string()));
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
            Field::Board => {
                if self.probing {
                    "Probing…".into()
                } else if let Some(b) = self.active_board() {
                    let count = if self.boards.len() > 1 {
                        format!(" ({}/{})", self.selected_board + 1, self.boards.len())
                    } else {
                        String::new()
                    };
                    format!("#{} {}{count}", b.index, b.port.port)
                } else {
                    "(none detected)".into()
                }
            }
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
            Field::Eversense => check(self.cfg.cgms.eversense),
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
            Screen::SelectBoard => format!("{} connected", self.boards.len()),
            Screen::Main => String::new(),
        }
    }

    fn configurable_submenu(&self, f: Field) -> Option<(Screen, bool)> {
        if f == Field::CaresensAir {
            return Some((
                Screen::ConfigureCaresensAir,
                self.cfg.is_owner_enabled(ConstOwner::CgmAir),
            ));
        }
        let owner = match f {
            Field::Dash => ConstOwner::PumpDash,
            Field::Omnipod5 => ConstOwner::PumpO5,
            Field::Ypsopump => ConstOwner::PumpYpso,
            Field::Medtrum => ConstOwner::PumpMedtrum,
            Field::Tandem => ConstOwner::PumpTandem,
            Field::Dana => ConstOwner::PumpDana,
            Field::Dexcom => ConstOwner::CgmDexcom,
            Field::Display => ConstOwner::Display,
            _ => return None,
        };
        build_consts::owner_has_constants(owner)
            .then(|| (Screen::Constants(owner), self.cfg.is_owner_enabled(owner)))
    }

    fn show_configure_hint(&self, f: Field) -> bool {
        matches!(self.configurable_submenu(f), Some((_, true)))
    }

    fn activate(&mut self) {
        let Some(item) = self.current_item() else {
            return;
        };
        match item {
            ItemKind::Submenu(screen) => self.enter_screen(screen),
            ItemKind::Board(idx) => {
                self.select_board(idx);
                self.go_back();
            }
            ItemKind::Back => {
                self.go_back();
            }
            ItemKind::Const(spec) => {
                if matches!(spec.kind, ConstKind::Enum { .. }) {
                    if let Some(next) = self.cfg.cycle_enum_const(spec) {
                        self.dirty = true;
                        self.status = format!("{} = {next}", spec.label);
                    }
                } else {
                    self.editing = Some(self.cfg.get_const(spec));
                }
            }
            ItemKind::Field(field) => match field {
                Field::Board => {
                    self.enter_screen(Screen::SelectBoard);
                    self.selected = self.selected_board;
                    self.clamp_selected();
                }
                Field::Chip => {
                    if let Some(locked) = self.locked_chip() {
                        self.status = format!(
                            "Chip locked to connected {} (disconnect or select another board to change)",
                            locked.as_str()
                        );
                    } else {
                        let next = match self.cfg.chip {
                            Chip::Esp32S3 => Chip::Esp32C3,
                            Chip::Esp32C3 => Chip::Esp32S3,
                        };
                        self.cfg.set_chip(next);
                        self.dirty = true;
                    }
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
                Field::Eversense => {
                    self.cfg.cgms.eversense = !self.cfg.cgms.eversense;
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
                            self.status = format!("{} = {next}", spec.label);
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
            ItemKind::Board(idx) => {
                self.select_board(idx);
                self.go_back();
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
                        self.status = format!("{} cleared (random)", spec.label);
                    } else if spec.key == "wifi.ap_password" {
                        self.status = format!("{} updated", spec.label);
                    } else {
                        self.status = format!("{} = {stored}", spec.label);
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
        if let Some(locked) = self.locked_chip() {
            self.cfg.set_chip(locked);
        }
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
                .active_board()
                .map(|b| format!("#{} {}", b.index, b.port.port))
                .unwrap_or_else(|| "auto-detect".into());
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
                    .active_board()
                    .map(|b| format!("#{} {}", b.index, b.port.port))
                    .unwrap_or_else(|| "auto-detect".into());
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
                        if app.show_configure_hint(field) {
                            let hint_color = if is_selected {
                                Color::Cyan
                            } else {
                                Color::DarkGray
                            };
                            spans.push(Span::styled(
                                " [e] Configure",
                                Style::default().fg(hint_color),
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
                        if field == Field::Chip && app.locked_chip().is_some() {
                            Line::from(vec![
                                Span::raw(format!("  {:<24} ", field.label())),
                                Span::styled(val, Style::default().fg(Color::DarkGray)),
                                Span::styled(
                                    " (locked to board)",
                                    Style::default().fg(Color::DarkGray),
                                ),
                            ])
                        } else {
                            Line::from(vec![
                                Span::raw(format!("  {:<24} ", field.label())),
                                Span::styled(val, Style::default().fg(Color::Yellow)),
                            ])
                        }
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
                    ItemKind::Board(idx) => {
                        let b = &app.boards[idx];
                        let marker = if idx == app.selected_board {
                            "●"
                        } else {
                            " "
                        };
                        let status_color = match b.firmware {
                            FirmwareStatus::EspSim { .. } => Color::Green,
                            FirmwareStatus::Unflashed => Color::Yellow,
                            FirmwareStatus::Unreachable => Color::Red,
                        };
                        let (cname, _) = b.color_info();
                        let led_tag = if b.supports_identify() {
                            let led_color = match cname {
                                "Cyan" => Color::Cyan,
                                "Green" => Color::Green,
                                "Magenta" => Color::Magenta,
                                "Amber" => Color::Yellow,
                                "Red" => Color::Red,
                                _ => Color::Cyan,
                            };
                            if b.identifying {
                                Span::styled(
                                    format!(" [blinking {cname} · {}x]", b.index),
                                    Style::default().fg(led_color).add_modifier(Modifier::BOLD),
                                )
                            } else {
                                Span::styled(
                                    format!(" [{cname} · {}x]", b.index),
                                    Style::default().fg(led_color),
                                )
                            }
                        } else {
                            Span::styled(" [no LED]", Style::default().fg(Color::DarkGray))
                        };
                        Line::from(vec![
                            Span::raw(format!("  {marker} #{:<2} {}  ", b.index, b.port.port)),
                            Span::styled(b.status_label(), Style::default().fg(status_color)),
                            led_tag,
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
    let (errors, mut warnings) = app.cfg.validate();
    let chip_mismatch = app.chip_mismatch_warning();
    if let Some(ref warn) = chip_mismatch {
        warnings.push(warn.clone());
    }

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
    if app.probing {
        board_lines.push(Line::from(Span::styled(
            "Probing connected boards…",
            Style::default().fg(Color::Cyan),
        )));
    } else if let Some(b) = app.active_board() {
        let color = match b.firmware {
            FirmwareStatus::EspSim { .. } => Color::Green,
            FirmwareStatus::Unflashed => Color::Yellow,
            FirmwareStatus::Unreachable => Color::Red,
        };
        let count_tag = if app.boards.len() > 1 {
            format!(" [{}/{}]", app.selected_board + 1, app.boards.len())
        } else {
            String::new()
        };
        board_lines.push(Line::from(Span::styled(
            format!("#{} {}: {}{count_tag}", b.index, b.port.port, b.detail),
            Style::default().fg(color),
        )));
        if b.identifying {
            let (cname, _) = b.color_info();
            board_lines.push(Line::from(Span::styled(
                format!("Blinking {cname} ({}x) — press i to stop", b.index),
                Style::default().fg(Color::Cyan),
            )));
        }
    } else {
        board_lines.push(Line::from(Span::styled(
            "No ESP32 detected — plug in USB & press d",
            Style::default().fg(Color::DarkGray),
        )));
    }
    if let Some(ref warn) = chip_mismatch {
        board_lines.push(Line::from(Span::styled(
            format!("WARN: {warn}"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )));
    } else if let Some(ref hint) = app.board_hint {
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
            Span::styled("env: ", Style::default().fg(Color::DarkGray)),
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
        "Setting"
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
    } else if app.screen == Screen::SelectBoard {
        "↑/↓: move  Enter: select  i: identify  d: detect  ←/Esc: back  q: quit"
    } else if app.screen != Screen::Main {
        "↑/↓: move  Space/Enter/e: edit  ←/Esc: back  d: detect  i: identify  b: build  f: flash  w: wipe NVS  s: save  q: quit"
    } else {
        "↑/↓: move  Space/Enter: toggle  e: cfg  d: detect  i: identify  b: build  f: flash  w: wipe NVS  p: preset  s: save  q: quit"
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
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::with_boards(cfg, path, Vec::new());
    app.start_async_probe(ProbeSync::Always, false, false);
    let res = run_loop(&mut terminal, app);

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
        app.poll_probe();
        terminal.draw(|f| draw(f, &app))?;
        if app.probing && !event::poll(Duration::from_millis(100))? {
            continue;
        }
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
                        ConfirmAction::Flash => {
                            app.wait_for_probe();
                            execute_flash(terminal, &mut app);
                        }
                        ConfirmAction::FactoryReset => {
                            app.wait_for_probe();
                            execute_factory_reset(terminal, &mut app);
                        }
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
                KeyCode::Char('d') => app.start_async_probe(ProbeSync::Always, true, false),
                KeyCode::Char('i') => app.toggle_identify(15),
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
    if app.identifying {
        board::stop_identify_boards(&mut app.boards);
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
    let port = app.active_board().map(|b| b.port.port.clone());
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
    let port = app.active_board().map(|b| b.port.port.clone());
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
            (
                hdr("Target Board"),
                Row::Item(ItemKind::Field(Field::Board)),
            ),
            (hdr("Pumps"), Row::Item(ItemKind::Field(Field::Dash))),
            (hdr("CGMs"), Row::Item(ItemKind::Field(Field::Dexcom))),
            (
                hdr("Glucose Simulators"),
                Row::Item(ItemKind::Field(Field::VirtualPerson)),
            ),
            (hdr("Features"), Row::Item(ItemKind::Field(Field::Display))),
            (
                hdr("Board Configuration"),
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
    fn device_configuration_shows_inline_configure_for_enabled_devices() {
        let mut cfg = SimConfig::preset_all_s3();
        cfg.pumps = PumpsConfig::none();
        cfg.cgms = CgmsConfig {
            dexcom: true,
            virtual_person: true,
            caresens_air: false,
            eversense: false,
            air_replay_path: None,
        };
        cfg.features.display = false;
        let app = test_app(cfg);
        let rows = app.rows_for_screen();
        assert!(!rows.contains(&hdr("Device Configuration")));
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
        assert!(!app.show_configure_hint(Field::Dana));
        assert!(!app.show_configure_hint(Field::CaresensAir));
        assert!(!app.show_configure_hint(Field::Display));

        let app = test_app(SimConfig::preset_all_s3());
        let rows = app.rows_for_screen();
        assert!(!rows.contains(&hdr("Device Configuration")));
        assert!(
            !rows.contains(&Row::Item(ItemKind::Submenu(Screen::Constants(
                ConstOwner::PumpDana
            ))))
        );
        // Hint is shown for every checked/enabled configurable row.
        assert!(app.show_configure_hint(Field::Dana));
        assert!(app.show_configure_hint(Field::Medtrum));
        assert!(app.show_configure_hint(Field::Tandem));
        assert!(app.show_configure_hint(Field::CaresensAir));
        assert!(!app.show_configure_hint(Field::Display));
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
                ItemKind::Const(build_consts::find("led.type").unwrap()),
                ItemKind::Const(build_consts::find("led.gpio").unwrap()),
                ItemKind::Back,
            ]
        );
        select_item(&mut app, ItemKind::Const(tz_spec));
        app.editing = Some("CET-1CEST".into());
        app.commit_edit();
        assert_eq!(app.cfg.board.tz, "CET-1CEST");
        app.go_back();

        select_item(&mut app, ItemKind::Field(Field::CaresensAir));
        app.edit_or_configure(true);
        assert_eq!(app.screen, Screen::ConfigureCaresensAir);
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
        assert_eq!(
            app.configurable_submenu(Field::Display),
            Some((Screen::Constants(ConstOwner::Display), false))
        );
        assert!(!app.show_configure_hint(Field::Display));

        select_item(&mut app, ItemKind::Field(Field::Chip));
        app.activate();
        assert_eq!(app.cfg.chip, Chip::Esp32C3);
        assert!(app.cfg.features.display);
        assert_eq!(
            app.configurable_submenu(Field::Display),
            Some((Screen::Constants(ConstOwner::Display), true))
        );
        assert!(app.show_configure_hint(Field::Display));
        assert_eq!(
            app.submenu_summary(Screen::Constants(ConstOwner::Display)),
            "5, 6"
        );
        select_item(&mut app, ItemKind::Field(Field::Display));
        app.edit_or_configure(true);
        assert_eq!(app.screen, Screen::Constants(ConstOwner::Display));
    }

    fn mk_board(
        index: usize,
        port: &str,
        chip: Option<Chip>,
        ready: bool,
        firmware: FirmwareStatus,
    ) -> ConnectedBoard {
        ConnectedBoard {
            index,
            port: board::DetectedPort {
                port: port.into(),
                vid_pid: Some("303A:1001".into()),
                description: "USB JTAG".into(),
                is_espressif_usb_jtag: true,
            },
            chip,
            flash_mb: Some(16),
            mac: None,
            ready,
            detail: format!("{}, test", chip.map(Chip::as_str).unwrap_or("unknown")),
            hint: (!ready).then(|| board::BOOTLOADER_HINT.to_string()),
            firmware,
            identifying: false,
        }
    }

    #[test]
    fn apply_probe_syncs_chip_and_sets_bootloader_hint() {
        let mut app = test_app(SimConfig::preset_all_s3());
        assert_eq!(app.cfg.chip, Chip::Esp32S3);
        assert!(!app.dirty);

        app.apply_probe_boards(
            vec![mk_board(
                1,
                "/dev/cu.usbmodem101",
                Some(Chip::Esp32C3),
                true,
                FirmwareStatus::Unflashed,
            )],
            ProbeSync::Always,
        );
        assert_eq!(app.cfg.chip, Chip::Esp32C3);
        assert!(app.dirty);
        assert!(app.board_hint.is_none());

        app.apply_probe_boards(
            vec![mk_board(
                1,
                "/dev/cu.usbmodem101",
                None,
                false,
                FirmwareStatus::Unreachable,
            )],
            ProbeSync::Always,
        );
        let hint = app.board_hint.as_deref().unwrap_or("");
        assert!(hint.contains("Hold BOOT"));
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

    #[test]
    fn chip_locks_to_connected_board_and_flash_guards_mismatch() {
        // Without a connected board, Chip toggles freely.
        let mut unplugged = test_app(SimConfig::preset_all_s3());
        select_item(&mut unplugged, ItemKind::Field(Field::Chip));
        unplugged.activate();
        assert_eq!(unplugged.cfg.chip, Chip::Esp32C3);
        unplugged.activate();
        assert_eq!(unplugged.cfg.chip, Chip::Esp32S3);

        let mut app = test_app(SimConfig::preset_all_s3());
        app.apply_probe_boards(
            vec![mk_board(
                1,
                "/dev/cu.usbmodem101",
                Some(Chip::Esp32S3),
                true,
                FirmwareStatus::EspSim {
                    version: "0.1.0".into(),
                    pump: Some("Dana-i".into()),
                    ip: Some("192.168.3.57".into()),
                    supports_identify: true,
                },
            )],
            ProbeSync::Always,
        );
        assert_eq!(app.locked_chip(), Some(Chip::Esp32S3));
        assert!(app.chip_mismatch_warning().is_none());

        // Chip selector is locked when a board with a known chip is connected.
        select_item(&mut app, ItemKind::Field(Field::Chip));
        app.activate();
        assert_eq!(app.cfg.chip, Chip::Esp32S3);
        assert!(app.status.contains("Chip locked"));

        // Cycling presets preserves the locked chip.
        app.cycle_preset();
        assert_eq!(app.cfg.chip, Chip::Esp32S3);

        // Defense-in-depth: if a mismatch exists via ProbeSync::Never, Flash is blocked.
        app.apply_probe_boards(
            vec![mk_board(
                1,
                "/dev/cu.usbmodem101",
                Some(Chip::Esp32C3),
                true,
                FirmwareStatus::Unflashed,
            )],
            ProbeSync::Never,
        );
        let warn = app
            .chip_mismatch_warning()
            .expect("expected mismatch warning");
        assert!(warn.contains("esp32c3"));
        assert!(warn.contains("esp32s3"));
        assert!(!app.open_confirm(ConfirmAction::Flash));
        assert!(app.confirm.is_none());
        assert!(app.status.contains("Flash blocked"));
    }

    #[test]
    fn async_probe_poll_and_sync_modes() {
        let one = |chip: Chip| {
            vec![mk_board(
                1,
                "/dev/cu.usbmodem101",
                Some(chip),
                true,
                FirmwareStatus::Unflashed,
            )]
        };

        // ProbeSync::Never keeps the loaded chip and surfaces a mismatch warning.
        let mut app = test_app(SimConfig::preset_all_s3());
        let (tx, rx) = mpsc::channel();
        app.probing = true;
        app.probe_rx = Some(rx);
        tx.send(ProbeOutcome {
            boards: one(Chip::Esp32C3),
            sync: ProbeSync::Never,
            manual: false,
            auto_identified: false,
        })
        .unwrap();
        assert!(app.poll_probe());
        assert!(!app.probing);
        assert!(app.probe_rx.is_none());
        assert_eq!(app.cfg.chip, Chip::Esp32S3);
        assert!(app.chip_mismatch_warning().is_some());

        // ProbeSync::IfClean skips syncing when dirty, syncs when clean.
        let mut dirty_app = test_app(SimConfig::preset_all_s3());
        dirty_app.dirty = true;
        dirty_app.apply_probe_boards(one(Chip::Esp32C3), ProbeSync::IfClean);
        assert_eq!(dirty_app.cfg.chip, Chip::Esp32S3);
        assert!(dirty_app.chip_mismatch_warning().is_some());

        let mut clean_app = test_app(SimConfig::preset_all_s3());
        clean_app.apply_probe_boards(one(Chip::Esp32C3), ProbeSync::IfClean);
        assert_eq!(clean_app.cfg.chip, Chip::Esp32C3);
        assert!(clean_app.chip_mismatch_warning().is_none());

        // ProbeSync::Always syncs even when dirty.
        dirty_app.apply_probe_boards(one(Chip::Esp32C3), ProbeSync::Always);
        assert_eq!(dirty_app.cfg.chip, Chip::Esp32C3);
        assert!(dirty_app.chip_mismatch_warning().is_none());
    }

    #[test]
    fn multi_board_selection_preserves_port_and_checks_chip_per_board() {
        let b1 = mk_board(
            1,
            "/dev/cu.usbmodem101",
            Some(Chip::Esp32S3),
            true,
            FirmwareStatus::EspSim {
                version: "0.1.0".into(),
                pump: Some("Dana-i".into()),
                ip: None,
                supports_identify: true,
            },
        );
        let b2 = mk_board(
            2,
            "/dev/cu.usbmodem201",
            Some(Chip::Esp32C3),
            true,
            FirmwareStatus::Unflashed,
        );
        assert!(b1.status_label().contains("ESP-Sim"));
        assert!(b2.status_label().contains("Unflashed"));
        assert!(b1.supports_identify());
        assert!(!b2.supports_identify());

        let mut app = test_app(SimConfig::preset_all_s3());
        app.apply_probe_boards(vec![b1.clone(), b2.clone()], ProbeSync::Never);
        assert_eq!(app.selected_board, 0);
        assert_eq!(app.identify_target_index(), Some(0));
        assert!(app.open_confirm(ConfirmAction::Flash));
        app.handle_confirm_key(KeyCode::Esc);

        // Opening SelectBoard does NOT auto-blink and focuses the active board.
        select_item(&mut app, ItemKind::Field(Field::Board));
        app.activate();
        assert_eq!(app.screen, Screen::SelectBoard);
        assert!(!app.identifying);
        assert_eq!(app.selected, 0);
        assert_eq!(app.identify_target_index(), Some(0));
        app.move_down();
        assert_eq!(app.identify_target_index(), Some(1));

        // Selecting board #2 (C3) auto-syncs cfg.chip to Esp32C3 and locks Field::Chip.
        app.select_board(1);
        app.go_back();
        assert_eq!(app.active_board().unwrap().port.port, "/dev/cu.usbmodem201");
        assert_eq!(app.cfg.chip, Chip::Esp32C3);
        assert_eq!(app.locked_chip(), Some(Chip::Esp32C3));
        assert!(app.chip_mismatch_warning().is_none());
        assert_eq!(app.identify_target_index(), Some(1));

        select_item(&mut app, ItemKind::Field(Field::Chip));
        app.activate();
        assert_eq!(app.cfg.chip, Chip::Esp32C3);
        assert!(app.status.contains("Chip locked"));

        // Re-probe preserves selection by port path even if ordering changes.
        app.apply_probe_boards(vec![b2, b1], ProbeSync::Never);
        assert_eq!(app.selected_board, 0);
        assert_eq!(app.active_board().unwrap().port.port, "/dev/cu.usbmodem201");
    }
}
