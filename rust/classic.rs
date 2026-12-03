use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::Duration,
};

use anyhow::{Result, anyhow};
use eframe::egui::{
    self, Align, Align2, Button, Color32, ComboBox, FontId, Layout, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, TextureHandle, Ui, Vec2, ViewportCommand, pos2, vec2,
};

use super::Session;
use divinelabs_installer::{
    model::Progress, package::Cancelled, paths, platform, transaction::Engine,
};

const LOGO: &[u8] = include_bytes!("../assets/DivineLabs.png");

pub fn run(session: Session) -> Result<()> {
    let app_icon = image::load_from_memory(session.icon.as_deref().unwrap_or(LOGO))
        .or_else(|_| image::load_from_memory(LOGO))?
        .to_rgba8();
    let (width, height) = app_icon.dimensions();
    let viewport = egui::ViewportBuilder::default()
        .with_title(&session.product.name)
        .with_inner_size([1100.0, 790.0])
        .with_min_inner_size([940.0, 690.0])
        .with_decorations(false)
        .with_icon(egui::IconData {
            rgba: app_icon.into_raw(),
            width,
            height,
        });
    eframe::run_native(
        "DivineLabs Installer",
        eframe::NativeOptions {
            viewport,
            centered: true,
            ..Default::default()
        },
        Box::new(move |context| Ok(Box::new(Wizard::new(session, &context.egui_ctx)))),
    )
    .map_err(|error| anyhow!(error.to_string()))
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Welcome,
    Licenses,
    Options,
    Progress,
    Finish,
}

enum Event {
    Progress(u8, String),
    Finished(Result<Vec<String>>),
}

struct Operation {
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

struct Wizard {
    session: Session,
    page: Page,
    russian: bool,
    dark: bool,
    accepted: bool,
    license_tab: usize,
    target: String,
    installations: Vec<(PathBuf, String)>,
    logo: TextureHandle,
    icon: Option<TextureHandle>,
    cover: Option<TextureHandle>,
    confirmation: bool,
    closing: bool,
    operation: Option<Operation>,
    progress: u8,
    detail: String,
    successful: bool,
    error: String,
}

impl Wizard {
    fn new(session: Session, context: &egui::Context) -> Self {
        load_fonts(context);
        let logo = texture(context, LOGO, "DivineLabs logo").expect("embedded installer logo");
        let icon = session
            .icon
            .as_deref()
            .and_then(|bytes| texture(context, bytes, "Product icon"));
        let cover = session
            .cover
            .as_deref()
            .and_then(|bytes| texture(context, bytes, "Product cover"));
        let title = session.target.display().to_string();
        let installations = platform::installations(&session.product);
        Self {
            russian: session.product.language == "ru",
            target: title,
            session,
            page: Page::Welcome,
            dark: false,
            accepted: false,
            license_tab: 0,
            installations,
            logo,
            icon,
            cover,
            confirmation: false,
            closing: false,
            operation: None,
            progress: 0,
            detail: String::new(),
            successful: false,
            error: String::new(),
        }
    }

    fn t<'a>(&self, en: &'a str, ru: &'a str) -> &'a str {
        if self.russian { ru } else { en }
    }

    fn advance(&mut self, context: &egui::Context) {
        match self.page {
            Page::Welcome => {
                self.page = if self.session.uninstall {
                    Page::Options
                } else {
                    Page::Licenses
                }
            }
            Page::Licenses if self.accepted => self.page = Page::Options,
            Page::Options => self.begin(context),
            _ => {}
        }
    }

    fn begin(&mut self, context: &egui::Context) {
        if self.session.package.is_none() && !self.session.uninstall {
            self.error = self
                .t(
                    "Build an installer with DivineLabs Pack to install an application.",
                    "Чтобы установить программу, соберите пакет через DivineLabs Pack.",
                )
                .into();
            return;
        }
        let target = match paths::target(&PathBuf::from(&self.target)) {
            Ok(path) => path,
            Err(error) => {
                self.error = format!("{error:#}");
                return;
            }
        };
        self.session.target = target.clone();
        let runtime = self.session.runtime.clone();
        let options = self.session.options;
        let package = self.session.package.clone();
        let remove_data = self.session.remove_data;
        let (sender, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancellation = Arc::clone(&cancel);
        let context = context.clone();
        std::thread::spawn(move || {
            let reporting = |event: Progress<'_>| {
                let _ = sender.send(Event::Progress(event.percent, event.detail.to_owned()));
                context.request_repaint();
            };
            let engine = Engine::new(platform::System);
            let result = if let Some(package) = package {
                engine.install(
                    &package,
                    &target,
                    Some(&runtime),
                    options,
                    &cancellation,
                    reporting,
                )
            } else {
                engine.uninstall(&target, remove_data, &cancellation, reporting)
            };
            let _ = sender.send(Event::Finished(result));
            context.request_repaint();
        });
        self.progress = 0;
        self.detail.clear();
        self.error.clear();
        self.page = Page::Progress;
        self.operation = Some(Operation { events, cancel });
    }

    fn poll(&mut self) {
        let Some(operation) = &self.operation else {
            return;
        };
        let mut finished = false;
        while let Ok(event) = operation.events.try_recv() {
            match event {
                Event::Progress(percent, detail) => {
                    self.progress = percent;
                    self.detail = detail;
                }
                Event::Finished(result) => {
                    self.successful = result.is_ok();
                    self.error = match result {
                        Ok(warnings) => warnings.join("\n"),
                        Err(error) if error.is::<Cancelled>() => self
                            .t(
                                "Cancelled. Installation changes were rolled back.",
                                "Операция отменена. Изменения файлов восстановлены.",
                            )
                            .into(),
                        Err(error) => format!("{error:#}"),
                    };
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.operation = None;
            self.page = Page::Finish;
            self.confirmation = false;
        }
    }

    fn close(&mut self, context: &egui::Context) {
        self.closing = true;
        context.send_viewport_cmd(ViewportCommand::Close);
    }

    fn request_close(&mut self, context: &egui::Context) {
        if self.page == Page::Finish {
            self.close(context);
        } else {
            self.confirmation = true;
        }
    }

    fn product_icon(&self, ui: &Ui, at: Rect, framework: bool) {
        let appearance = self.appearance();
        let texture = if framework {
            Some(&self.logo)
        } else {
            self.icon.as_ref().or_else(|| {
                self.session
                    .product
                    .branding
                    .show_framework_branding
                    .then_some(&self.logo)
            })
        };
        if let Some(texture) = texture {
            draw_image(ui, texture, at, false);
        } else {
            ui.painter()
                .rect_filled(at, (at.width() * 0.2) as u8, appearance.accent);
            let initial = self
                .session
                .product
                .name
                .chars()
                .next()
                .unwrap_or('?')
                .to_string();
            ui.painter().text(
                at.center(),
                Align2::CENTER_CENTER,
                initial,
                FontId::proportional(at.width() * 0.5),
                Color32::WHITE,
            );
        }
    }

    fn appearance(&self) -> Palette {
        let accent =
            u32::from_str_radix(&self.session.product.branding.accent[1..], 16).unwrap_or(0x6658e8);
        Palette::new(self.dark, rgb(accent))
    }

    fn header(&mut self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let context = ui.ctx().clone();
        ui.painter().rect_filled(rect, 0, palette.header);
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            Stroke::new(1.0_f32, palette.line),
        );
        let left = rect.left() + 16.0;
        let center = rect.center().y;
        self.product_icon(
            ui,
            Rect::from_center_size(pos2(left + 14.0, center), Vec2::splat(28.0)),
            self.session.product.branding.show_framework_branding,
        );
        ui.painter().text(
            pos2(left + 40.0, center),
            Align2::LEFT_CENTER,
            &self.session.product.name,
            FontId::proportional(16.0),
            palette.text,
        );
        let drag = Rect::from_min_max(
            pos2(left, rect.top()),
            pos2(rect.right() - 456.0, rect.bottom()),
        );
        if ui
            .interact(drag, ui.id().with("window_drag"), Sense::click_and_drag())
            .drag_started()
        {
            context.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        let lang =
            Rect::from_min_size(pos2(rect.right() - 456.0, center - 17.0), vec2(140.0, 34.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(lang), |ui| {
            ui.spacing_mut().interact_size.y = 34.0;
            ComboBox::from_id_salt("language")
                .width(134.0)
                .selected_text(if self.russian {
                    "Русский"
                } else {
                    "English"
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.russian, false, "English");
                    ui.selectable_value(&mut self.russian, true, "Русский");
                });
        });
        let light = self.t("Light", "Светлая");
        let dark = self.t("Dark", "Тёмная");
        let mut selected_theme = egui::text::LayoutJob::default();
        selected_theme.append(
            if self.dark { dark } else { light },
            17.0,
            egui::TextFormat {
                font_id: FontId::proportional(12.0),
                color: palette.text,
                ..Default::default()
            },
        );
        let theme = lang.translate(vec2(156.0, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(theme), |ui| {
            ui.spacing_mut().interact_size.y = 34.0;
            ComboBox::from_id_salt("theme")
                .width(134.0)
                .selected_text(selected_theme)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.dark, false, light);
                    ui.selectable_value(&mut self.dark, true, dark);
                });
        });

        theme_icon(ui, pos2(theme.left() + 14.0, center), self.dark, palette);

        let maxed = context.input(|input| input.viewport().maximized.unwrap_or(false));
        for (index, label) in [
            self.t("Minimize", "Свернуть"),
            if maxed {
                self.t("Restore", "Восстановить")
            } else {
                self.t("Maximize", "Развернуть")
            },
            self.t("Close", "Закрыть"),
        ]
        .into_iter()
        .enumerate()
        {
            let button = Rect::from_min_size(
                pos2(rect.right() - (3 - index) as f32 * 48.0, rect.top()),
                vec2(48.0, 49.0),
            );
            let response = ui
                .put(
                    button,
                    Button::new("")
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE),
                )
                .on_hover_text(label);
            if response.hovered() {
                ui.painter()
                    .rect_filled(button.shrink(2.0), 6, palette.surface);
            }
            let center = button.center();
            let stroke = Stroke::new(1.2_f32, palette.text);
            match index {
                0 => {
                    ui.painter()
                        .line_segment([center - vec2(6.0, 0.0), center + vec2(6.0, 0.0)], stroke);
                }
                1 => {
                    ui.painter().rect_stroke(
                        Rect::from_center_size(center, Vec2::splat(12.0)),
                        0,
                        stroke,
                        StrokeKind::Inside,
                    );
                }
                _ => {
                    ui.painter()
                        .line_segment([center - vec2(6.0, 6.0), center + vec2(6.0, 6.0)], stroke);
                    ui.painter()
                        .line_segment([center - vec2(6.0, -6.0), center + vec2(6.0, -6.0)], stroke);
                }
            }
            if response.clicked() {
                match index {
                    0 => context.send_viewport_cmd(ViewportCommand::Minimized(true)),
                    1 => context.send_viewport_cmd(ViewportCommand::Maximized(!maxed)),
                    _ => self.request_close(&context),
                }
            }
        }
    }

    fn cover(&self, ui: &Ui, rect: Rect) {
        if let Some(cover) = &self.cover {
            draw_image(ui, cover, rect, true);
        } else {
            gradient(ui, rect, rgb(0x6455e5), rgb(0x17182b), true);
            let icon = Rect::from_center_size(
                pos2(rect.center().x, rect.top() + rect.height() * 0.43),
                Vec2::splat(rect.width() * 0.45),
            );
            self.product_icon(
                ui,
                icon,
                self.session.product.branding.show_framework_branding,
            );
        }
        let tint = Rect::from_min_max(
            pos2(rect.left(), rect.top() + rect.height() * 0.45),
            rect.max,
        );
        gradient(
            ui,
            tint,
            Color32::TRANSPARENT,
            Color32::from_rgba_unmultiplied(21, 23, 37, 207),
            false,
        );
        let mut job = egui::text::LayoutJob::simple(
            self.session.product.name.clone(),
            bold_font(34.0),
            rgb(0xe6c86e),
            rect.width() - 46.0,
        );
        job.halign = Align::Center;
        let text = ui.painter().layout_job(job);
        ui.painter().galley(
            pos2(rect.center().x, rect.bottom() - 58.0 - text.size().y),
            text,
            rgb(0xe6c86e),
        );
    }

    fn steps(&self, ui: &Ui, rect: Rect, palette: Palette) {
        let mut steps = vec![(Page::Welcome, self.t("Start", "Начало"))];
        if !self.session.uninstall {
            steps.push((Page::Licenses, self.t("Licenses", "Лицензии")));
        }
        steps.extend([
            (Page::Options, self.t("Options", "Параметры")),
            (
                Page::Progress,
                if self.session.uninstall {
                    self.t("Uninstall", "Удаление")
                } else {
                    self.t("Install", "Установка")
                },
            ),
            (Page::Finish, self.t("Done", "Готово")),
        ]);
        let y = rect.top() + 20.0;
        let step_width = rect.width() / steps.len() as f32;
        let first = rect.left() + step_width * 0.5;
        let active = steps
            .iter()
            .position(|(page, _)| *page == self.page)
            .unwrap_or(0);
        ui.painter().line_segment(
            [pos2(first, y), pos2(rect.right() - step_width * 0.5, y)],
            Stroke::new(1.0_f32, palette.line),
        );
        for (index, (_, label)) in steps.iter().enumerate() {
            let center = pos2(first + index as f32 * step_width, y);
            let reached = index <= active;
            ui.painter().circle(
                center,
                19.0,
                if reached {
                    palette.accent
                } else {
                    palette.background
                },
                if reached {
                    Stroke::NONE
                } else {
                    Stroke::new(1.0_f32, palette.line)
                },
            );
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                index + 1,
                FontId::proportional(16.0),
                if reached {
                    Color32::WHITE
                } else {
                    palette.muted
                },
            );
            ui.painter().text(
                center + vec2(0.0, 38.0),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(14.0),
                if index == active {
                    palette.text
                } else {
                    palette.muted
                },
            );
        }
    }

    fn welcome(&mut self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let height: f32 = 356.0
            + if self.session.uninstall { 34.0 } else { 0.0 }
            + if self.session.product.links.is_empty() { 0.0 } else { 66.0 };
        let width = rect.width().min(660.0);
        let body = Rect::from_center_size(rect.center(), vec2(width, height.min(rect.height())));
        let scale = (body.height() / height).clamp(0.69, 1.0);
        let icon = 132.0 * scale;
        self.product_icon(
            ui,
            Rect::from_center_size(
                pos2(body.center().x, body.top() + icon * 0.5),
                Vec2::splat(icon),
            ),
            false,
        );
        let mut offset = icon + 18.0 * scale;
        let titles = if self.session.uninstall {
            (
                self.t("Until next time", "До встречи"),
                self.t(
                    "Remove the app. Keep your progress.",
                    "Удалим программу. Ваш прогресс останется.",
                ),
                self.t(
                    "Your settings and backups are kept by default.",
                    "Настройки и данные по умолчанию сохранятся.",
                ),
            )
        } else {
            (
                self.t("Welcome", "Добро пожаловать"),
                "",
                self.session.product.description.as_str(),
            )
        };
        for (text, size, color, line) in [
            (titles.0, 36.0, palette.text, 45.0),
            (titles.1, 22.0, palette.muted, 34.0),
            (titles.2, 15.0, palette.muted, 50.0),
        ] {
            if text.is_empty() {
                continue;
            }
            centered(
                ui,
                horizontal_band(body, offset, line * scale),
                text,
                size,
                color,
                size == 36.0,
            );
            offset += line * scale;
        }
        let cards = horizontal_band(body, offset + 2.0 * scale, 94.0 * scale);
        let half = (cards.width() - 16.0) * 0.5;
        let features = [
            (
                self.t(
                    "Ready to use\nA simple guided setup.",
                    "Быстрая установка\nВсё в одном комплекте.",
                ),
                false,
            ),
            (
                if self.session.uninstall {
                    self.t(
                        "Your choice\nKeep or remove app data.",
                        "Ваш выбор\nСохранить или удалить данные.",
                    )
                } else {
                    self.t(
                        "Flexible options\nSet it up your way.",
                        "Гибкая настройка\nПод ваши предпочтения.",
                    )
                },
                true,
            ),
        ];
        for (index, (text, settings)) in features.into_iter().enumerate() {
            let card = Rect::from_min_size(
                cards.min + vec2(index as f32 * (half + 16.0), 0.0),
                vec2(half, cards.height()),
            );
            panel(ui, card, palette, palette.background);
            feature_icon(
                ui,
                pos2(card.left() + 38.0, card.center().y),
                palette.accent,
                palette.background,
                settings,
            );
            ui.painter().text(
                pos2(card.left() + 68.0, card.center().y),
                Align2::LEFT_CENTER,
                text,
                FontId::proportional(15.0),
                palette.muted,
            );
        }
        self.links(
            ui,
            horizontal_band(body, offset + 114.0 * scale, 44.0),
            palette,
        );
    }

    fn links(&self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let count = self.session.product.links.len();
        if count == 0 {
            return;
        }
        let width = (rect.width() - 16.0 * count.saturating_sub(1) as f32) / count as f32;
        if width < 40.0 {
            return;
        }
        for (index, link) in self.session.product.links.iter().enumerate() {
            let button = Rect::from_min_size(
                rect.min + vec2(index as f32 * (width + 16.0), 0.0),
                vec2(width, rect.height()),
            );
            if action(ui, button, &link.label, palette, Tone::Outline, true).clicked() {
                let _ = platform::open_link(&link.url);
            }
        }
    }

    fn licenses(&mut self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let rect = rect.shrink2(vec2(20.0, 0.0));
        centered(
            ui,
            horizontal_band(rect, 0.0, 34.0),
            self.t("Before we begin", "Перед началом установки"),
            28.0,
            palette.text,
            true,
        );
        centered(
            ui,
            horizontal_band(rect, 42.0, 26.0),
            self.t(
                "Read the application license.",
                "Ознакомьтесь с лицензией программы.",
            ),
            14.0,
            palette.muted,
            false,
        );
        let tabbar = horizontal_band(rect, 82.0, 40.0);
        let mut left = tabbar.left();
        for (index, title) in [
            &self.session.product.name,
            self.t("Installer", "Установщик"),
            self.t("Components", "Компоненты"),
        ]
        .into_iter()
        .enumerate()
        {
            let width = (title.chars().count() as f32 * 8.0 + 26.0).clamp(90.0, 240.0);
            let tab = Rect::from_min_size(pos2(left, tabbar.top()), vec2(width, 39.0));
            if ui.put(tab, Button::new(title).frame(false)).clicked() {
                self.license_tab = index;
            }
            if self.license_tab == index {
                ui.painter().hline(
                    tab.x_range(),
                    tab.bottom(),
                    Stroke::new(2.0_f32, palette.accent),
                );
            }
            left += width;
        }
        let area = Rect::from_min_max(
            pos2(rect.left(), tabbar.bottom() + 8.0),
            pos2(rect.right(), rect.bottom() - 52.0),
        );
        panel(ui, area, palette, palette.card);
        let text = match self.license_tab {
            0 => self.session.license.as_str(),
            1 => include_str!("../LICENSE"),
            _ => self.session.notices.as_str(),
        };
        let inner = area.shrink(16.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(self.license_tab)
                .max_height(inner.height())
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(text).size(12.0).color(palette.text))
                            .wrap()
                            .selectable(true),
                    );
                });
        });
        let accept = self.t(
            "I accept the license terms",
            "Я принимаю условия лицензионного соглашения",
        );
        ui.put(
            horizontal_band(rect, rect.height() - 39.0, 36.0),
            egui::Checkbox::new(&mut self.accepted, accept),
        );
    }

    fn options(&mut self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let uninstall = self.session.uninstall;
        let heading = if uninstall {
            self.t("Review before uninstalling", "Проверим перед удалением")
        } else {
            self.t("Where should we install?", "Куда установить программу?")
        };
        let subtitle = if uninstall {
            self.t(
                "The application will be removed from this folder.",
                "Будет удалена программа из этой папки.",
            )
            .to_owned()
        } else if self.russian {
            format!("Выберите папку для {}.", self.session.product.name)
        } else {
            format!("Choose a folder for {}.", self.session.product.name)
        };
        let browse = self.t("Browse…", "Выбрать…");
        let picker = self.t("Application folder", "Папка программы");
        let desktop = self.t(
            "Create a desktop shortcut",
            "Создать ярлык на рабочем столе",
        );
        let menu = self.t("Add to the applications menu", "Добавить в меню приложений");
        let remove_data = self.t(
            "Remove application data as well",
            "Полное удаление, включая данные программы",
        );
        let width = rect.width().min(720.0);
        let area = Rect::from_center_size(rect.center(), vec2(width, rect.height()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .max_height(area.height())
                .show(ui, |ui| {
                    ui.add_space((area.height() - 365.0).max(0.0) * 0.36);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(heading)
                                .size(29.0)
                                .strong()
                                .color(palette.text),
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new(subtitle).size(14.0).color(palette.muted));
                        ui.add_space(22.0);
                    });
                    card(ui, palette, palette.card).show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), 42.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                folder_icon(ui, palette.accent);
                                let browse_width = 110.0;
                                let field_width = ui.available_width()
                                    - if uninstall {
                                        0.0
                                    } else {
                                        browse_width + ui.spacing().item_spacing.x
                                    };
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.target)
                                        .interactive(!uninstall)
                                        .font(FontId::proportional(14.0))
                                        .text_color(palette.text)
                                        .background_color(palette.surface)
                                        .margin(egui::Margin::symmetric(12, 6))
                                        .desired_width(field_width - 24.0)
                                        .min_size(vec2(field_width, 42.0))
                                        .vertical_align(Align::Center),
                                );
                                if !uninstall
                                    && ui.add_sized(
                                        [browse_width, 42.0],
                                        Button::new(
                                            RichText::new(browse).size(13.0).color(palette.text),
                                        )
                                            .fill(palette.surface)
                                            .stroke(Stroke::new(1.0_f32, palette.line))
                                        .corner_radius(7),
                                    )
                                    .clicked()
                                    && let Some(path) = rfd::FileDialog::new()
                                        .set_title(picker)
                                        .set_directory(&self.target)
                                        .pick_folder()
                                {
                                    self.target = path.to_string_lossy().into_owned();
                                }
                            },
                        );
                    });
                    let hint = if uninstall {
                        self.t(
                            "Only files recorded by this installer will be removed.",
                            "Удаляются только файлы из списка установки.",
                        )
                    } else {
                        self.t(
                            "Existing installations can be updated in place.",
                            "Существующую установку можно обновить в той же папке.",
                        )
                    };
                    ui.add_space(6.0);
                    ui.label(RichText::new(hint).size(12.0).color(palette.muted));
                    ui.add_space(16.0);
                    if !uninstall && !self.installations.is_empty() {
                        egui::CollapsingHeader::new(
                            self.t("Other installations", "Другие установки программы"),
                        )
                        .show(ui, |ui| {
                            for (path, version) in &self.installations {
                                if ui
                                    .button(format!("{}  ·  {version}", path.display()))
                                    .clicked()
                                {
                                    self.target = path.to_string_lossy().into_owned();
                                }
                            }
                        });
                        ui.add_space(14.0);
                    }
                    if uninstall {
                        card(ui, palette, palette.surface).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.strong(self.t("Your progress is kept", "Ваш прогресс сохранится"));
                            ui.label(RichText::new(self.t(
                            "Settings, logs and unrelated files are preserved by default.",
                            "Настройки, журналы и посторонние файлы по умолчанию сохраняются.",
                        )).size(13.0).color(palette.muted));
                            ui.checkbox(&mut self.session.remove_data, remove_data);
                        });
                    } else if self.session.options.integrations && !cfg!(target_os = "macos") {
                        let quick = self.t(
                            "Quick access to the application.",
                            "Быстрый доступ к программе.",
                        );
                        let find = self.t(
                            "Find the application in the system menu.",
                            "Находите программу среди приложений.",
                        );
                        checkbox_card(
                            ui,
                            palette,
                            &mut self.session.options.desktop_shortcut,
                            desktop,
                            quick,
                        );
                        ui.add_space(8.0);
                        checkbox_card(
                            ui,
                            palette,
                            &mut self.session.options.menu_shortcut,
                            menu,
                            find,
                        );
                    }
                    if !self.error.is_empty() {
                        ui.add_space(10.0);
                        ui.colored_label(palette.error, &self.error);
                    }
                });
        });
    }

    fn progress(&self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let height = 346.0;
        let body = Rect::from_center_size(rect.center(), vec2(rect.width().min(720.0), height));
        let uninstall = self.session.uninstall;
        let title = if uninstall {
            self.t("Removing the application", "Удаляем программу")
        } else {
            self.t("Installing the application", "Устанавливаем программу")
        };
        let hint = if uninstall {
            self.t(
                "Disconnecting components and removing installed files.",
                "Отключаем компоненты и удаляем установленные файлы.",
            )
        } else {
            self.t(
                "Copying and verifying the package files.",
                "Копируем и проверяем файлы выбранного комплекта.",
            )
        };
        centered(
            ui,
            horizontal_band(body, 0.0, 42.0),
            title,
            28.0,
            palette.text,
            true,
        );
        centered(
            ui,
            horizontal_band(body, 44.0, 28.0),
            hint,
            14.0,
            palette.muted,
            false,
        );
        let center = pos2(body.center().x, body.top() + 142.0);
        let radius = 52.0;
        ui.painter()
            .circle_stroke(center, radius, Stroke::new(9.0_f32, palette.line));
        let time = ui.input(|input| input.time) as f32;
        let (start, fraction) = if self.progress == 0 {
            (time * 4.0, 0.15)
        } else {
            (
                -std::f32::consts::FRAC_PI_2,
                f32::from(self.progress) * 0.01,
            )
        };
        let points = (0..=48)
            .map(|index| {
                let angle = start + std::f32::consts::TAU * fraction * index as f32 / 48.0;
                center + vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            points,
            Stroke::new(9.0_f32, palette.accent),
        ));
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            format!("{}%", self.progress),
            FontId::proportional(22.0),
            palette.text,
        );
        let detail = if self.detail.is_empty() {
            self.t("Preparing…", "Подготовка…")
        } else {
            &self.detail
        };
        centered(
            ui,
            horizontal_band(body, 210.0, 36.0),
            detail,
            14.0,
            palette.muted,
            false,
        );
        for (index, label) in [
            self.t("Preparation", "Подготовка"),
            if uninstall {
                self.t("Removing files", "Удаление файлов")
            } else {
                self.t("Installing files", "Установка файлов")
            },
            self.t("Verification", "Проверка"),
        ]
        .into_iter()
        .enumerate()
        {
            let row = horizontal_band(body, 259.0 + index as f32 * 33.0, 31.0);
            let complete = self.progress >= [45, 95, 100][index];
            let status = if complete {
                self.t("Done", "Готово")
            } else if self.progress >= [0, 45, 95][index] {
                self.t("In progress…", "Выполняется…")
            } else {
                self.t("Waiting", "Ожидание")
            };
            panel(ui, row, palette, palette.card);
            ui.painter().text(
                pos2(row.left() + 12.0, row.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(13.0),
                palette.text,
            );
            let right = pos2(row.right() - 12.0, row.center().y);
            if complete {
                let mark = right - vec2(5.0, 0.0);
                ui.painter().add(egui::Shape::line(
                    vec![
                        mark + vec2(-5.0, 0.0),
                        mark + vec2(-1.0, 4.0),
                        mark + vec2(5.0, -4.0),
                    ],
                    Stroke::new(1.6_f32, palette.accent),
                ));
            }
            ui.painter().text(
                right - vec2(if complete { 20.0 } else { 0.0 }, 0.0),
                Align2::RIGHT_CENTER,
                status,
                FontId::proportional(12.0),
                palette.muted,
            );
        }
        if self.progress == 0 {
            ui.ctx().request_repaint_after(Duration::from_millis(32));
        }
    }

    fn finish(&mut self, ui: &mut Ui, rect: Rect, palette: Palette) {
        let width = rect.width().min(660.0);
        let body = Rect::from_center_size(rect.center(), vec2(width, rect.height().min(400.0)));
        let title = if !self.successful {
            self.t("Operation stopped", "Операция остановлена")
        } else if self.session.uninstall {
            self.t("Uninstall complete", "Удаление завершено")
        } else {
            self.t("You're all set", "Всё готово")
        };
        self.product_icon(
            ui,
            Rect::from_center_size(pos2(body.center().x, body.top() + 50.0), Vec2::splat(100.0)),
            false,
        );
        centered(
            ui,
            horizontal_band(body, 116.0, 48.0),
            title,
            36.0,
            palette.text,
            true,
        );
        if self.successful {
            let subtitle = if self.session.uninstall {
                self.t(
                    "The application is removed. Your data choices were respected.",
                    "Программа удалена с выбранными настройками сохранения данных.",
                )
                .to_owned()
            } else if self.russian {
                format!("{} готова к работе.", self.session.product.name)
            } else {
                format!("{} is ready to use.", self.session.product.name)
            };
            centered(
                ui,
                horizontal_band(body, 164.0, 36.0),
                &subtitle,
                15.0,
                palette.muted,
                false,
            );
        }
        if !self.error.is_empty() {
            let errors = horizontal_band(body, 200.0, 78.0);
            ui.scope_builder(egui::UiBuilder::new().max_rect(errors), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(errors.height())
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(&self.error)
                                .color(if self.successful {
                                    palette.warning
                                } else {
                                    palette.error
                                })
                                .size(13.0),
                        );
                    });
            });
        }
        if self.successful
            && let Some(entry) = &self.session.entry
        {
            let launch = Rect::from_center_size(
                pos2(body.center().x, body.top() + 304.0),
                vec2(200.0, 44.0),
            );
            if action(
                ui,
                launch,
                self.t("Launch application", "Запустить программу"),
                palette,
                Tone::Primary,
                true,
            )
            .clicked()
                && let Err(error) = platform::launch(&self.session.target, entry)
            {
                self.error = format!("{error:#}");
            }
        }
        self.links(ui, horizontal_band(body, 346.0, 44.0), palette);
    }

    fn footer(&mut self, ui: &mut Ui, rect: Rect, palette: Palette) {
        ui.painter().hline(
            rect.x_range(),
            rect.top(),
            Stroke::new(1.0_f32, palette.line),
        );
        let text = if !self.session.product.branding.footer_text.trim().is_empty() {
            &self.session.product.branding.footer_text
        } else if self.session.product.branding.show_framework_branding {
            self.t(
                "Built with DivineLabs Installer",
                "Разработано с DivineLabs Installer",
            )
        } else {
            &self.session.product.publisher
        };
        ui.painter().text(
            pos2(rect.left(), rect.center().y + 9.0),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(10.0),
            palette.muted,
        );
        let cx = ui.ctx().clone();
        let primary = Rect::from_min_size(
            pos2(rect.right() - 130.0, rect.bottom() - 44.0),
            vec2(130.0, 44.0),
        );
        if self.page == Page::Finish {
            if action(
                ui,
                primary,
                self.t("Done", "Готово"),
                palette,
                Tone::Primary,
                true,
            )
            .clicked()
            {
                self.close(&cx);
            }
            return;
        }

        let show_next = self.page != Page::Progress;
        let show_back = matches!(self.page, Page::Licenses | Page::Options);
        let mut right = rect.right();
        if show_next {
            let removing = self.page == Page::Options && self.session.uninstall;
            let label = if removing {
                self.t("Uninstall", "Удалить")
            } else if self.page == Page::Options {
                self.t("Install", "Установить")
            } else {
                self.t("Next", "Далее")
            };
            let enabled = self.page != Page::Licenses || self.accepted;
            let response = action(ui, primary, label, palette, Tone::Primary, enabled);
            if !removing {
                let mark = pos2(primary.right() - 16.0, primary.center().y);
                let color = Color32::WHITE.gamma_multiply(if enabled { 1.0 } else { 0.45 });
                ui.painter().add(egui::Shape::line(
                    vec![
                        mark + vec2(-3.0, -4.0),
                        mark + vec2(1.0, 0.0),
                        mark + vec2(-3.0, 4.0),
                    ],
                    Stroke::new(1.6_f32, color),
                ));
            }
            if response.clicked() {
                self.advance(&cx);
            }
            right -= 150.0;
        }
        if show_back {
            let back = Rect::from_min_size(pos2(right - 78.0, primary.top()), vec2(78.0, 44.0));
            if action(
                ui,
                back,
                self.t("Back", "Назад"),
                palette,
                Tone::Secondary,
                true,
            )
            .clicked()
            {
                self.page = if self.page == Page::Options && !self.session.uninstall {
                    Page::Licenses
                } else {
                    Page::Welcome
                };
                self.error.clear();
            }
            right -= 88.0;
        }
        let cancel = Rect::from_min_size(pos2(right - 77.0, primary.top()), vec2(77.0, 44.0));
        if action(
            ui,
            cancel,
            self.t("Cancel", "Отмена"),
            palette,
            Tone::Secondary,
            true,
        )
        .clicked()
        {
            self.request_close(&cx);
        }
    }

    fn confirmation(&mut self, context: &egui::Context, palette: Palette) {
        let busy = self.operation.is_some();
        let result = egui::Modal::new(egui::Id::new("cancel_wizard")).show(context, |ui| {
            ui.set_width(420.0);
            ui.label(
                RichText::new(self.t("Cancel this operation?", "Отменить операцию?"))
                    .size(24.0)
                    .strong()
                    .color(palette.text),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(if busy {
                    self.t(
                        "File changes will be rolled back.",
                        "Изменения файлов будут отменены.",
                    )
                } else {
                    self.t(
                        "The application has not been changed.",
                        "Программа пока не изменена.",
                    )
                })
                .color(palette.muted),
            );
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let cancel = ui
                    .add_sized(
                        [115.0, 40.0],
                        Button::new(
                            RichText::new(self.t("Cancel", "Отменить")).color(Color32::WHITE),
                        )
                        .fill(palette.accent),
                    )
                    .clicked();
                let keep = ui
                    .add_sized([115.0, 40.0], Button::new(self.t("Continue", "Продолжить")))
                    .clicked();
                (cancel, keep)
            })
            .inner
        });
        if result.inner.0 {
            self.confirmation = false;
            if let Some(operation) = &self.operation {
                operation.cancel.store(true, Ordering::Relaxed);
            } else {
                self.close(context);
            }
        } else if result.inner.1 || result.should_close() {
            self.confirmation = false;
        }
    }
}

impl eframe::App for Wizard {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        if context.input(|input| input.viewport().close_requested())
            && !self.closing
            && self.page != Page::Finish
        {
            context.send_viewport_cmd(ViewportCommand::CancelClose);
            self.request_close(context);
        }
        let palette = self.appearance();
        context.set_theme(if self.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        style_widgets(context, palette);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(context, |ui| {
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, 0, palette.background);
                self.header(ui, horizontal_band(rect, 0.0, 50.0), palette);
                let with_cover = matches!(self.page, Page::Welcome | Page::Finish);
                let column = if with_cover { 330.0 } else { 0.0 };
                if with_cover {
                    let cover = Rect::from_min_max(
                        pos2(rect.left() + 1.0, rect.top() + 51.0),
                        pos2(rect.left() + column + 1.0, rect.bottom() - 1.0),
                    );
                    self.cover(ui, cover);
                }
                let pane = Rect::from_min_max(
                    pos2(rect.left() + column + 34.0, rect.top() + 74.0),
                    rect.max - vec2(34.0, 20.0),
                );
                self.steps(ui, horizontal_band(pane, 0.0, 82.0), palette);
                let content = Rect::from_min_max(
                    pos2(pane.left(), pane.top() + 91.0),
                    pos2(pane.right(), pane.bottom() - 62.0),
                );
                match self.page {
                    Page::Welcome => self.welcome(ui, content, palette),
                    Page::Licenses => self.licenses(ui, content, palette),
                    Page::Options => self.options(ui, content, palette),
                    Page::Progress => self.progress(ui, content, palette),
                    Page::Finish => self.finish(ui, content, palette),
                }
                let footer = horizontal_band(pane, pane.height() - 62.0, 62.0);
                self.footer(ui, footer, palette);
                ui.painter().rect_stroke(
                    rect,
                    0,
                    Stroke::new(1.0_f32, palette.line),
                    StrokeKind::Inside,
                );
            });
        if self.confirmation {
            self.confirmation(context, palette);
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    background: Color32,
    surface: Color32,
    header: Color32,
    card: Color32,
    line: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    error: Color32,
    warning: Color32,
}

impl Palette {
    fn new(dark: bool, accent: Color32) -> Self {
        let [
            background,
            surface,
            header,
            card,
            line,
            text,
            muted,
            error,
            warning,
        ] = if dark {
            [
                0x10141c, 0x1a2230, 0x151b28, 0x151d29, 0x303d50, 0xeef2f8, 0xa4b0c2, 0xff8699,
                0xe2ba6c,
            ]
        } else {
            [
                0xf8f9fc, 0xf0f2f8, 0xf5f6fc, 0xffffff, 0xdee3ed, 0x1b2638, 0x667389, 0xa32c42,
                0x996116,
            ]
        }
        .map(rgb);
        Self {
            background,
            surface,
            header,
            card,
            line,
            text,
            muted,
            accent,
            error,
            warning,
        }
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Primary,
    Secondary,
    Outline,
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn horizontal_band(rect: Rect, offset: f32, height: f32) -> Rect {
    Rect::from_min_size(rect.min + vec2(0.0, offset), vec2(rect.width(), height))
}

fn action(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    palette: Palette,
    tone: Tone,
    enabled: bool,
) -> Response {
    let (fill, stroke, color) = match tone {
        Tone::Primary => (palette.accent, Stroke::NONE, Color32::WHITE),
        Tone::Secondary => (
            palette.surface,
            Stroke::new(1.0_f32, palette.line),
            palette.text,
        ),
        Tone::Outline => (
            palette.background,
            Stroke::new(1.0_f32, palette.line),
            palette.text,
        ),
    };
    let label = RichText::new(label).size(13.0).color(color);
    let label = if matches!(tone, Tone::Primary) {
        label.font(bold_font(13.0))
    } else {
        label
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            ui.put(
                rect,
                Button::new(label)
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(8),
            )
        })
        .inner
    })
    .inner
}

fn panel(ui: &Ui, rect: Rect, palette: Palette, fill: Color32) {
    ui.painter().rect(
        rect,
        10,
        fill,
        Stroke::new(1.0_f32, palette.line),
        StrokeKind::Inside,
    );
}

fn card(_ui: &Ui, palette: Palette, fill: Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(16)
        .corner_radius(10)
        .stroke(Stroke::new(1.0_f32, palette.line))
}

fn checkbox_card(ui: &mut Ui, palette: Palette, value: &mut bool, title: &str, hint: &str) {
    card(ui, palette, palette.background).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.checkbox(value, RichText::new(title).size(15.0).color(palette.text));
        ui.label(RichText::new(hint).size(12.0).color(palette.muted));
    });
}

fn centered(ui: &mut Ui, rect: Rect, text: &str, size: f32, color: Color32, bold: bool) {
    let label = RichText::new(text).size(size).color(color);
    let label = if bold {
        label.font(bold_font(size))
    } else {
        label
    };
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        |ui| {
            ui.add(egui::Label::new(label).wrap());
        },
    );
}

fn texture(context: &egui::Context, bytes: &[u8], name: &str) -> Option<TextureHandle> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let bitmap = reader.decode().ok()?.to_rgba8();
    let size = [bitmap.width() as usize, bitmap.height() as usize];
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size, bitmap.as_raw());
    Some(context.load_texture(name, pixels, egui::TextureOptions::LINEAR))
}

fn draw_image(ui: &Ui, texture: &TextureHandle, rect: Rect, cover: bool) {
    let dimensions = texture.size_vec2();
    let ratio = rect.size() / dimensions;
    let (destination, uv) = if cover {
        let scale = ratio.x.max(ratio.y);
        let distance = (Vec2::splat(1.0) - rect.size() / (dimensions * scale)) * 0.5;
        (
            rect,
            Rect::from_min_max(
                pos2(distance.x, distance.y),
                pos2(1.0 - distance.x, 1.0 - distance.y),
            ),
        )
    } else {
        let fitted = Rect::from_center_size(rect.center(), dimensions * ratio.x.min(ratio.y));
        (fitted, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)))
    };
    ui.painter()
        .image(texture.id(), destination, uv, Color32::WHITE);
}

fn gradient(ui: &Ui, rect: Rect, top: Color32, bottom: Color32, diagonal: bool) {
    let mut mesh = egui::Mesh::default();
    let middle = egui::lerp(
        top.to_normalized_gamma_f32()[0]..=bottom.to_normalized_gamma_f32()[0],
        0.5,
    );
    let mix = if diagonal {
        Color32::from_rgb(
            (middle * 255.0) as u8,
            ((u16::from(top.g()) + u16::from(bottom.g())) / 2) as u8,
            ((u16::from(top.b()) + u16::from(bottom.b())) / 2) as u8,
        )
    } else {
        top
    };
    for (pos, color) in [
        (rect.left_top(), top),
        (rect.right_top(), mix),
        (rect.right_bottom(), bottom),
        (rect.left_bottom(), if diagonal { mix } else { bottom }),
    ] {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

fn load_fonts(context: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "Inter Bold".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter-Bold.ttf"
        ))),
    );
    let regular = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    regular.insert(0, "Inter".into());
    let mut bold = regular.clone();
    bold.insert(0, "Inter Bold".into());
    fonts
        .families
        .insert(egui::FontFamily::Name("Inter Bold".into()), bold);
    context.set_fonts(fonts);
}

fn bold_font(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("Inter Bold".into()))
}

fn style_widgets(context: &egui::Context, palette: Palette) {
    context.style_mut(|style| {
        let widget = &mut style.visuals.widgets;
        for state in [
            &mut widget.inactive,
            &mut widget.hovered,
            &mut widget.active,
        ] {
            state.bg_fill = palette.surface;
            state.weak_bg_fill = palette.surface;
            state.bg_stroke = Stroke::new(1.0_f32, palette.line);
            state.fg_stroke = Stroke::new(1.0_f32, palette.text);
            state.corner_radius = 7.into();
        }
        widget.hovered.weak_bg_fill = palette.card;
        widget.hovered.bg_fill = palette.card;
        widget.active.bg_stroke = Stroke::new(1.0_f32, palette.accent);
        style.visuals.extreme_bg_color = palette.card;
        style.visuals.panel_fill = palette.background;
    });
}

fn theme_icon(ui: &Ui, center: Pos2, dark: bool, palette: Palette) {
    if dark {
        ui.painter().circle_filled(center, 4.5, palette.text);
        ui.painter()
            .circle_filled(center + vec2(2.2, -1.7), 3.8, palette.surface);
    } else {
        let stroke = Stroke::new(0.9_f32, palette.text);
        ui.painter().circle_stroke(center, 2.4, stroke);
        for ray in 0..8 {
            let angle = std::f32::consts::TAU * ray as f32 / 8.0;
            let unit = vec2(angle.cos(), angle.sin());
            ui.painter()
                .line_segment([center + unit * 3.9, center + unit * 5.3], stroke);
        }
    }
}

fn folder_icon(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(34.0, 42.0), Sense::hover());
    let center = rect.center();
    let outline = [
        (-12.0, -8.0),
        (-4.0, -8.0),
        (0.0, -4.0),
        (10.0, -4.0),
        (12.0, -2.0),
        (12.0, 7.0),
        (10.0, 9.0),
        (-10.0, 9.0),
        (-12.0, 7.0),
        (-12.0, -8.0),
    ];
    ui.painter().add(egui::Shape::line(
        outline.into_iter().map(|(x, y)| center + vec2(x, y)).collect(),
        Stroke::new(1.8_f32, color),
    ));
}

fn feature_icon(ui: &Ui, center: Pos2, accent: Color32, cut: Color32, settings: bool) {
    if settings {
        ui.painter().circle_filled(center, 12.0, accent);
        for index in 0..8 {
            let angle = std::f32::consts::TAU * index as f32 / 8.0;
            let unit = vec2(angle.cos(), angle.sin());
            ui.painter().line_segment(
                [center + unit * 10.0, center + unit * 15.0],
                Stroke::new(6.0_f32, accent),
            );
        }
        ui.painter().circle_filled(center, 5.2, cut);
    } else {
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                center + vec2(-14.0, -12.0),
                center + vec2(7.0, -12.0),
                center + vec2(14.0, -5.0),
                center + vec2(14.0, 12.0),
                center + vec2(-14.0, 12.0),
            ],
            accent,
            Stroke::NONE,
        ));
        for (y, width) in [(-3.0, 16.0), (4.0, 12.0)] {
            let start = center + vec2(-9.0, y);
            ui.painter()
                .line_segment([start, start + vec2(width, 0.0)], Stroke::new(2.0_f32, cut));
        }
    }
}
