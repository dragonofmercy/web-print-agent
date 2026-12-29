//! The panel: a sidebar and four pages.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use egui::{Align, CursorIcon, FontData, FontDefinitions, Layout, RichText, Stroke, Ui, UiBuilder, ViewportCommand, vec2};
use fastframe_fonts::{FontSetup, LocalFont, Weight};
use fastframe_shell::{Held, Lease};
use fastframe_text::{Hinting, TextRendering};
use fastframe_ui::{
    AlertDialog, AlertDialogAction, Button, Column, Dialog, Empty, GroupBox, Label, Link, Scrollable, Separator, SettingItem, Sidebar, SidebarCollapsible, SidebarHeader, SidebarMenuItem, Table, TableCell, TableDelegate, Tag, TextRole, Toggle, tokens,
};
use windows::Win32::Foundation::SYSTEMTIME;

use super::app::App;
use super::state::{Page, UpdateState};
use super::{look, time};
use crate::install::APP_ID;
use crate::jobs::{JobRecord, JobStatus};
use crate::printers::PrinterStatus;
use crate::strings;

const MARGIN: f32 = 24.0;
const EMPTY_ICON: f32 = 48.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

fastframe_icons::icons! {
    enum Icon {
        prefix: "printagent-",
        directory: "../../assets/icons/",
        Activity => "activity",
        Printer => "printer",
        Globe => "globe",
        Settings => lucide "settings",
        Refresh => lucide "refresh-cw",
        Failed => lucide "circle-x",
    }
}

fn icon(icon: Icon) -> egui::Image<'static> {
    icon.image(egui::Color32::WHITE, 16.0)
}

enum Removal {
    One(String),
    All,
}

pub struct Panel {
    app: Held<App>,
    system_theme: Option<egui::Theme>,
    recovery_checked: bool,
    removal: Removal,
    confirm_open: bool,
    about_open: bool,
}

impl Panel {
    pub(super) fn new(cc: &eframe::CreationContext<'_>, lease: Lease<App>) -> Self {
        let ctx = &cc.egui_ctx;
        let mut app = lease.take(ctx);
        app.show = false;
        app.state.window_changed(true, true);
        app.refresh();

        // Light only, title bar included, whatever the theme of Windows.
        ctx.set_theme(egui::Theme::Light);
        fastframe_ui::set_look(ctx, look::look().egui_visuals(true));
        ctx.set_fonts(fonts().clone());
        let rendering = text_rendering();
        ctx.all_styles_mut(|style| rendering.apply_to_visuals(&mut style.visuals));
        egui_extras::install_image_loaders(ctx);
        cleartype(cc);
        fastframe_icons::install::<Icon>(ctx);
        Self {
            app,
            system_theme: None,
            recovery_checked: false,
            removal: Removal::All,
            confirm_open: false,
            about_open: false,
        }
    }
}

/// Without it, the text is egui's own.
fn cleartype(cc: &eframe::CreationContext<'_>) {
    if std::env::var_os("PRINTAGENT_CLEARTYPE").is_some_and(|value| value == "0") {
        tracing::info!("ClearType is off (PRINTAGENT_CLEARTYPE)");
        return;
    }
    let Some(state) = &cc.wgpu_render_state else { return };
    match egui_cleartype::install_wgpu(&cc.egui_ctx, state, Default::default()) {
        Ok(()) => tracing::info!("ClearType is on"),
        Err(e) => tracing::warn!("No ClearType: {e}"),
    }
}

/// For the text `egui-cleartype` leaves to egui. Full hinting for sharp stems at 100% scale. Glyphs start on whole pixels, or a
/// fractional start would blur the stems again.
fn text_rendering() -> TextRendering {
    TextRendering {
        hinting: Hinting::Full,
        subpixel_positioning: false,
        ..fastframe_text::detect()
    }
}

/// Segoe UI from the Windows fonts folder at its real weights, read once per process, ahead of egui's own text, symbol and
/// emoji fonts.
pub fn fonts() -> &'static FontDefinitions {
    static FONTS: OnceLock<FontDefinitions> = OnceLock::new();
    FONTS.get_or_init(|| {
        // Without the static files: whatever interface face fastframe finds, else egui's own.
        let mut fonts = segoe_ui().unwrap_or_else(|| FontSetup::default().system_fallbacks(false).definitions());
        text_rendering().apply_to(&mut fonts);
        fonts
    })
}

fn segoe_ui() -> Option<FontDefinitions> {
    let folder = PathBuf::from(std::env::var_os("WINDIR")?).join("Fonts");
    let mut fonts = FontDefinitions::default();
    let fallbacks = fonts.families[&Weight::Regular.family()].clone();
    // Segoe UI has no 500, so medium is semibold, as fastframe-fonts itself picks it.
    // The families keep the names fastframe-ui looks up ("inter-semibold"...).
    for (file, weights) in [("segoeui.ttf", &[Weight::Regular][..]), ("seguisb.ttf", &[Weight::Medium, Weight::SemiBold]), ("segoeuib.ttf", &[Weight::Bold])] {
        let bytes = std::fs::read(folder.join(file)).ok()?;
        // egui panics on a damaged font, so check it first.
        LocalFont::from_bytes(bytes.clone(), 0).ok()?;
        fonts.font_data.insert(file.into(), Arc::new(FontData::from_owned(bytes)));
        for weight in weights {
            let family = std::iter::once(file.to_owned()).chain(fallbacks.iter().cloned()).collect();
            fonts.families.insert(weight.family(), family);
        }
    }
    Some(fonts)
}

impl eframe::App for Panel {
    // eframe skips `ui` for a minimized window, so events are read here.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !std::mem::replace(&mut self.recovery_checked, true) {
            fastframe_shell::window::recover_offscreen(ctx, frame);
        }
        let app = &mut *self.app;
        app.geometry.remember(ctx);
        // Before the events, whose notifications depend on it. Windows' own settings may have changed in the meantime.
        let (visible, focused) = ctx.input(|input| (input.viewport().minimized != Some(true), input.focused));
        let back = app.state.window_changed(visible, focused);
        if back {
            app.refresh();
        }
        // winit gives the title bar the theme of Windows again at each change of the system settings.
        let system_theme = ctx.input(|input| input.raw.system_theme);
        if std::mem::replace(&mut self.system_theme, system_theme) != system_theme || back {
            ctx.send_viewport_cmd(ViewportCommand::SetTheme(egui::SystemTheme::Light));
        }
        app.poll();
        if app.quitting {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        // eframe shows the window only after its first frame, so focus waits for the next ones.
        let frame_nr = ctx.cumulative_frame_nr();
        if frame_nr < 3 {
            ctx.request_repaint();
        }
        if std::mem::take(&mut app.show) || frame_nr == 2 {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let theme = tokens(ui.ctx());
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme.background)).show(ui, |ui| {
            ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                self.sidebar(ui);
                let mut rect = ui.available_rect_before_wrap();
                rect.min += vec2(MARGIN, MARGIN);
                rect.max.y -= MARGIN;
                // The right margin is inside the scroll area, which leaves the bar at the window's edge.
                let mut page = ui.new_child(UiBuilder::new().id_salt(self.app.state.page).max_rect(rect).layout(Layout::top_down(Align::Min)));
                page.spacing_mut().item_spacing = vec2(8.0, 8.0);
                self.page(&mut page);
            });
            // Last, over the sidebar: it parts the title bar from the panel.
            let rect = ui.max_rect();
            ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, theme.border));
        });
        self.dialogs(ui.ctx());
    }
}

impl Panel {
    fn sidebar(&mut self, ui: &mut Ui) {
        let tile = tokens(ui.ctx()).primary.background;
        let current = self.app.state.page;
        let mut chosen = current;
        Sidebar::new("navigation").width(200.0).collapsible(SidebarCollapsible::None).show(ui, |nav| {
            nav.header(|nav| {
                let header = SidebarHeader::new("PrintAgent").subtitle(strings::version(VERSION)).icon(icon(Icon::Printer)).tile(tile).no_chevron();
                if nav.add_header(header).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    self.about_open = true;
                }
            });
            nav.content(|nav| {
                nav.ui().spacing_mut().item_spacing.y = 2.0;
                for (page, label, glyph) in [
                    (Page::Status, strings::status_title(), Icon::Activity),
                    (Page::Printers, strings::printers_title(), Icon::Printer),
                    (Page::Sites, strings::sites_title(), Icon::Globe),
                    (Page::Settings, strings::settings_title(), Icon::Settings),
                ] {
                    if nav.item(SidebarMenuItem::new(label).icon(icon(glyph)).active(current == page)).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        chosen = page;
                    }
                }
            });
        });
        if chosen != current {
            self.app.state.page = chosen;
            self.app.refresh();
        }
    }

    fn page(&mut self, ui: &mut Ui) {
        let page = self.app.state.page;
        // This page's table scrolls by itself, down to the bottom of the window.
        if page == Page::Status {
            ui.set_max_width(ui.available_width() - MARGIN);
            return self.status(ui);
        }
        Scrollable::vertical().id_salt(page).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width() - MARGIN);
            match page {
                Page::Status => {}
                Page::Printers => self.printers(ui),
                Page::Sites => self.sites(ui),
                Page::Settings => self.settings(ui),
            }
        });
    }

    fn status(&mut self, ui: &mut Ui) {
        heading(ui, strings::status_title(), strings::status_subtitle());
        let (mut check, mut install) = (false, false);
        let state = &self.app.state;
        rows(ui, None, |ui| {
            SettingItem::new(strings::status_address()).description(format!("wss://127.0.0.1:{}", self.app.services.port)).show(ui, |ui| {
                ui.add(Tag::success(strings::status_listening()));
            });
            ui.add(Separator::horizontal());
            SettingItem::new(strings::version(VERSION)).description(state.update_message()).show(ui, |ui| match state.update {
                UpdateState::Installing => {
                    ui.add(Button::primary(strings::status_install()).loading(true));
                }
                UpdateState::Ready(_) | UpdateState::Busy => install = ui.add(Button::primary(strings::status_install())).clicked(),
                UpdateState::Checking => {
                    ui.add(Button::new(strings::status_check()).loading(true));
                }
                UpdateState::Idle | UpdateState::UpToDate | UpdateState::Failed => check = ui.add(Button::new(strings::status_check()).icon(icon(Icon::Refresh))).clicked(),
            });
        });
        if check {
            self.app.check_updates();
        }
        if install {
            self.app.install_update();
        }

        ui.add_space(12.0);
        ui.add(Label::new(strings::prints_title()).font(TextRole::Headline));
        self.prints(ui);
    }

    fn prints(&mut self, ui: &mut Ui) {
        let columns = [
            Column::new("time", strings::prints_time()).width(60.0).resizable(false),
            Column::new("site", strings::prints_site()).width(150.0),
            Column::new("printer", strings::prints_printer()).width(160.0),
            Column::new("result", strings::prints_result()).min_width(140.0).fill(),
        ];
        let height = ui.available_height().max(120.0);
        let app = &mut *self.app;
        let table = Table::new(&mut app.table, &columns).max_height(height).row_selectable(false).accessibility_label(strings::prints_title());
        table.show(
            ui,
            &mut Prints {
                prints: &app.state.prints,
                now: time::local(SystemTime::now()),
            },
        );
    }

    fn printers(&mut self, ui: &mut Ui) {
        heading(ui, strings::printers_title(), strings::printers_subtitle());
        let state = &self.app.state;
        let Some(printers) = &state.printers else {
            ui.add(Label::new(strings::printers_loading()).color(tokens(ui.ctx()).muted_foreground));
            return;
        };
        if printers.is_empty() {
            empty(ui, Icon::Printer, strings::printers_empty(), strings::printers_empty_hint());
            return;
        }
        let testing = state.testing();
        let mut test = None;
        rows(ui, None, |ui| {
            for (index, printer) in printers.iter().enumerate() {
                if index > 0 {
                    ui.add(Separator::horizontal());
                }
                SettingItem::new(&printer.name).show(ui, |ui| {
                    let here = testing == Some(&printer.name);
                    if ui.add(Button::new(strings::printer_test_page()).small().loading(here).disabled(testing.is_some() && !here)).clicked() {
                        test = Some(printer.name.clone());
                    }
                    let status = strings::printer_status(printer.status);
                    ui.add(match printer.status {
                        PrinterStatus::Offline | PrinterStatus::Paused => Tag::danger(status),
                        PrinterStatus::Unknown => Tag::new(status),
                        PrinterStatus::Idle | PrinterStatus::Available | PrinterStatus::Printing | PrinterStatus::Warmup => Tag::success(status),
                    });
                    if printer.is_default {
                        ui.add(Tag::new(strings::printer_default()));
                    }
                });
            }
        });
        if let Some(printer) = test {
            self.app.print_test_page(printer);
        }
    }

    fn sites(&mut self, ui: &mut Ui) {
        heading(ui, strings::sites_title(), strings::sites_subtitle());
        let sites = &self.app.state.config.allowed_origins;
        if sites.is_empty() {
            empty(ui, Icon::Globe, strings::sites_empty(), strings::sites_empty_hint());
            return;
        }
        let mut removal = None;
        rows(ui, None, |ui| {
            for (index, site) in sites.iter().enumerate() {
                if index > 0 {
                    ui.add(Separator::horizontal());
                }
                SettingItem::new(site).show(ui, |ui| {
                    let label = format!("{} {site}", strings::sites_remove());
                    if ui.add(Button::new(strings::sites_remove()).small().accessibility_label(label)).clicked() {
                        removal = Some(Removal::One(site.clone()));
                    }
                });
            }
        });
        ui.add_space(4.0);
        if ui.add(Button::destructive(strings::sites_remove_all())).clicked() {
            removal = Some(Removal::All);
        }
        if let Some(removal) = removal {
            self.removal = removal;
            self.confirm_open = true;
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        heading(ui, strings::settings_title(), strings::settings_subtitle());
        let app = &mut *self.app;
        rows(ui, Some(strings::settings_general()), |ui| {
            SettingItem::new(strings::settings_autostart()).description(strings::settings_autostart_hint()).show(ui, |ui| {
                let mut on = app.state.autostart.unwrap_or(false);
                if toggle(ui, &mut on, app.state.autostart.is_some()) {
                    app.set_autostart(on);
                }
            });
            ui.add(Separator::horizontal());
            SettingItem::new(strings::settings_auto_update()).description(strings::settings_auto_update_hint()).show(ui, |ui| {
                let mut on = app.state.config.auto_update;
                if toggle(ui, &mut on, true) {
                    app.set_auto_update(on);
                }
            });
        });
        ui.add_space(12.0);
        rows(ui, Some(strings::settings_support()), |ui| {
            SettingItem::new(strings::settings_logs()).description(strings::settings_logs_hint()).show(ui, |ui| {
                if ui.add(Button::new(strings::tray_open_logs())).clicked() {
                    app.open_logs();
                }
            });
            ui.add(Separator::horizontal());
            SettingItem::new("PrintAgent").description(strings::version(VERSION)).show(ui, |ui| {
                if ui.add(Button::new(strings::about())).clicked() {
                    self.about_open = true;
                }
            });
        });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let (title, description) = match &self.removal {
            Removal::One(site) => (strings::sites_confirm_one(), strings::sites_confirm_one_details(site)),
            Removal::All => (strings::sites_confirm_all(), strings::sites_confirm_all_details().into()),
        };
        let answer = AlertDialog::new("remove-sites")
            .title(title)
            .description(description)
            .confirm()
            .destructive()
            .ok_text(strings::sites_remove())
            .cancel_text(strings::cancel())
            .centered()
            .show(ctx, &mut self.confirm_open);
        if answer.action == Some(AlertDialogAction::Ok) {
            match &self.removal {
                Removal::One(site) => self.app.remove_site(site.clone()),
                Removal::All => self.app.remove_all_sites(),
            }
        }

        let mut link = None;
        Dialog::new("about")
            .title("PrintAgent")
            .description(format!("{}\n{}", strings::version(VERSION), strings::copyright()))
            .width(400.0)
            .centered()
            .footer(|ui| {
                if ui.add(Button::primary(strings::close())).clicked() {
                    ui.close();
                }
            })
            .show(ctx, &mut self.about_open, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 24.0;
                    for (label, url) in [(strings::about_repository(), REPOSITORY), (strings::about_releases(), RELEASES)] {
                        if ui.add(Link::new(label)).clicked() {
                            link = Some(url);
                        }
                    }
                });
            });
        // Not `Link::href`: eframe is built without its `links` feature.
        if let Some(url) = link {
            self.app.open(url);
        }
    }
}

struct Prints<'a> {
    prints: &'a [JobRecord],
    now: SYSTEMTIME,
}

impl TableDelegate for Prints<'_> {
    fn row_count(&self) -> usize {
        self.prints.len()
    }

    fn cell(&mut self, ui: &mut Ui, cell: &TableCell<'_>) {
        let theme = tokens(ui.ctx());
        let print = &self.prints[cell.row];
        match cell.key {
            "time" => cell.label(ui, RichText::new(time::label(&time::local(print.time), &self.now)).color(theme.muted_foreground)),
            "site" if print.origin == APP_ID => cell.label(ui, strings::printer_test_page()),
            "site" => cell.label(ui, print.origin.strip_prefix("https://").unwrap_or(&print.origin)),
            "printer" => cell.label(ui, &print.printer),
            _ if print.status == JobStatus::Failed => {
                cell.gap(ui, 6.0);
                ui.add(Icon::Failed.image(theme.danger.background, 14.0));
                cell.label(ui, RichText::new(print.error.as_deref().unwrap_or_default()).color(theme.danger.background))
            }
            _ => cell.label(ui, RichText::new(strings::job_status(print.status)).color(theme.muted_foreground)),
        };
    }

    /// The table's own inbox is translucent, so its strokes show where they cross.
    fn empty_state(&mut self, ui: &mut Ui) -> bool {
        let theme = tokens(ui.ctx());
        ui.add_space(((ui.available_height() - EMPTY_ICON) / 2.0).max(0.0));
        ui.add(fastframe_ui::Icon::Inbox.size(EMPTY_ICON).color(theme.background.lerp_to_gamma(theme.muted_foreground, 0.6)));
        true
    }
}

fn heading(ui: &mut Ui, title: &str, description: &str) {
    ui.add(Label::new(title).font(TextRole::Title));
    ui.add(Label::new(description).color(tokens(ui.ctx()).muted_foreground));
    ui.add_space(8.0);
}

/// A switch with the hand of the buttons. Returns whether it changed.
fn toggle(ui: &mut Ui, on: &mut bool, enabled: bool) -> bool {
    let response = ui.add(Toggle::without_label(on).disabled(!enabled));
    let changed = response.changed();
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand);
    }
    changed
}

fn empty(ui: &mut Ui, glyph: Icon, title: &str, description: &str) {
    Empty::new().outline().icon(icon(glyph)).title(title).description(description).min_height(280.0).show(ui, |_| {});
}

/// An outlined box of rows.
fn rows(ui: &mut Ui, title: Option<&str>, add: impl FnOnce(&mut Ui)) {
    let mut group = GroupBox::new().outline();
    if let Some(title) = title {
        group = group.title(title);
    }
    group.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        add(ui);
    });
}
