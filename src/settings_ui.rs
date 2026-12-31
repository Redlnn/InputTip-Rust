use crate::config::{
    AppConfig, BackdropMaterial, BadgeAnchor, BadgeTheme, SETTINGS_MUTEX_NAME,
    default_anticheat_processes, default_game_blacklist, detect_system_dark_mode,
    find_daemon_window, notify_daemon_preview_state, notify_daemon_reload,
};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Layout, Margin, Mesh, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
    Visuals, epaint::Hsva,
};
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::sync::Arc;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND};
use windows::Win32::Graphics::Dwm::{
    DWMWINDOWATTRIBUTE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcessId};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetWindowTextW, GetWindowThreadProcessId, SW_RESTORE,
    SetForegroundWindow, ShowWindow,
};
use windows::core::PCWSTR;

const SETTINGS_WINDOW_TITLE: &str = "InputTip 设置";

pub fn run_settings_window() {
    unsafe {
        let mutex = CreateMutexW(None, false, SETTINGS_MUTEX_NAME).ok();
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let title_wide: Vec<u16> = SETTINGS_WINDOW_TITLE
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            if let Ok(existing) = FindWindowW(PCWSTR::null(), PCWSTR(title_wide.as_ptr()))
                && !existing.is_invalid()
            {
                let _ = ShowWindow(existing, SW_RESTORE);
                let _ = SetForegroundWindow(existing);
            }
            if let Some(h) = mutex {
                let _ = CloseHandle(h);
            }
            return;
        }

        let viewport = egui::ViewportBuilder::default()
            .with_title(SETTINGS_WINDOW_TITLE)
            .with_transparent(true)
            .with_inner_size([540.0, 660.0])
            .with_min_inner_size([500.0, 540.0])
            .with_maximize_button(false);

        let options = eframe::NativeOptions {
            viewport,
            renderer: eframe::Renderer::Glow,
            ..Default::default()
        };

        let _ = eframe::run_native(
            SETTINGS_WINDOW_TITLE,
            options,
            Box::new(|cc| Ok(Box::new(SettingsApp::new(cc)))),
        );

        if let Some(h) = mutex {
            let _ = CloseHandle(h);
        }
    }
}

struct SettingsApp {
    cfg: AppConfig,
    anticheat_text: String,
    blacklist_text: String,
    is_dark: bool,
    applied_backdrop_dark: Option<bool>,
    hex_edit_buf: String,
    hex_edit_active_label: Option<&'static str>,
    preview_state_idx: usize,
    status_toast: Option<(String, f64)>,
}

impl SettingsApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_cjk_system_fonts(&cc.egui_ctx);
        let is_dark = detect_system_dark_mode();
        apply_fluent_theme(&cc.egui_ctx, is_dark);

        let cfg = AppConfig::load();
        let anticheat_text = cfg.anticheat_processes.join("\n");
        let blacklist_text = cfg.blacklist_processes.join("\n");

        Self {
            cfg,
            anticheat_text,
            blacklist_text,
            is_dark,
            applied_backdrop_dark: None,
            hex_edit_buf: String::new(),
            hex_edit_active_label: None,
            preview_state_idx: 0,
            status_toast: None,
        }
    }

    fn commit_changes(&mut self, now: f64) {
        self.cfg.anticheat_processes = self
            .anticheat_text
            .lines()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        self.cfg.blacklist_processes = self
            .blacklist_text
            .lines()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        self.cfg.sanitize();
        if self.cfg.save().is_ok() {
            notify_daemon_reload();
            self.status_toast = Some(("已自动保存并实时生效".into(), now));
        }
    }
}

impl eframe::App for SettingsApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Transparent OpenGL framebuffer so native Win11 MicaAlt / Mica / Win10 Acrylic shows directly!
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);

        if self.applied_backdrop_dark != Some(self.is_dark)
            && let Some(hwnd) = find_own_settings_hwnd()
        {
            apply_settings_window_backdrop(hwnd, self.is_dark);
            self.applied_backdrop_dark = Some(self.is_dark);
        }

        egui::CentralPanel::default()
            .frame(
                Frame::NONE
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::same(16)),
            )
            .show(ui, |ui| {
                // Top title & daemon status bar
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("InputTip")
                                .size(20.0)
                                .strong()
                                .color(text_primary(self.is_dark)),
                        );
                        ui.label(
                            RichText::new("Win8 风格光标旁 CJK 输入状态瞬态提示")
                                .size(12.0)
                                .color(text_secondary(self.is_dark)),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let daemon_hwnd = find_daemon_window();
                        let ac_hit = daemon_hwnd.and_then(query_daemon_anticheat_hit);
                        let (dot_col, status_str) = if daemon_hwnd.is_none() {
                            (Color32::from_rgb(210, 120, 30), "后台未运行".to_string())
                        } else if !self.cfg.enabled {
                            (Color32::from_rgb(140, 145, 155), "已暂停".to_string())
                        } else if let Some(ac) = ac_hit {
                            (
                                Color32::from_rgb(225, 138, 20),
                                format!("反作弊避让 ({ac})"),
                            )
                        } else {
                            (Color32::from_rgb(38, 178, 96), "守护运行中".to_string())
                        };

                        Frame::NONE
                            .fill(card_bg(self.is_dark))
                            .stroke(Stroke::new(1.0, card_border(self.is_dark)))
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                    ui.painter().circle_filled(rect.center(), 4.0, dot_col);
                                    ui.label(
                                        RichText::new(status_str)
                                            .size(12.0)
                                            .color(text_primary(self.is_dark)),
                                    );
                                });
                            });

                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(if self.is_dark {
                                        "浅色外观"
                                    } else {
                                        "深色外观"
                                    })
                                    .size(12.0),
                                )
                                .corner_radius(CornerRadius::same(14)),
                            )
                            .clicked()
                        {
                            self.is_dark = !self.is_dark;
                            apply_fluent_theme(&ctx, self.is_dark);
                        }
                    });
                });

                ui.add_space(10.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut changed = false;

                        // ── Live Interactive Preview Card ──
                        fluent_card(ui, self.is_dark, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("实时效果预览")
                                        .size(14.0)
                                        .strong()
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("在屏幕上弹出预览")
                                                    .size(12.0)
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(Color32::from_rgb(0, 120, 212))
                                            .corner_radius(CornerRadius::same(6)),
                                        )
                                        .clicked()
                                    {
                                        let _ = self.cfg.save();
                                        notify_daemon_reload();
                                        notify_daemon_preview_state(self.preview_state_idx + 1);
                                    }
                                });
                            });

                            ui.add_space(8.0);
                            draw_live_preview_canvas(
                                ui,
                                &self.cfg,
                                self.is_dark,
                                &mut self.preview_state_idx,
                                now,
                            );
                        });

                        ui.add_space(10.0);

                        // ── Card 1: Master Switch & Theme ──
                        fluent_card(ui, self.is_dark, |ui| {
                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "启用光标旁状态提示",
                                "关闭后暂停一切悬浮提示，后台零干扰待机",
                                &mut self.cfg.enabled,
                            );

                            card_divider(ui, self.is_dark);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("视觉形状")
                                        .size(13.5)
                                        .strong()
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    for theme in
                                        [BadgeTheme::Win8Classic, BadgeTheme::FluentCapsule]
                                    {
                                        let selected = self.cfg.theme == theme;
                                        let btn = egui::Button::new(
                                            RichText::new(theme.label()).size(12.0).color(
                                                if selected {
                                                    Color32::WHITE
                                                } else {
                                                    text_primary(self.is_dark)
                                                },
                                            ),
                                        )
                                        .fill(if selected {
                                            Color32::from_rgb(0, 120, 212)
                                        } else {
                                            subtle_btn_bg(self.is_dark)
                                        })
                                        .stroke(if selected {
                                            Stroke::NONE
                                        } else {
                                            Stroke::new(1.0, control_border(self.is_dark))
                                        })
                                        .corner_radius(CornerRadius::same(6));
                                        if ui.add(btn).clicked() && !selected {
                                            self.cfg.theme = theme;
                                            changed = true;
                                        }
                                    }
                                });
                            });

                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("背景材质")
                                    .size(13.5)
                                    .strong()
                                    .color(text_primary(self.is_dark)),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                for mat in [
                                    BackdropMaterial::Mica,
                                    BackdropMaterial::MicaAlt,
                                    BackdropMaterial::Acrylic,
                                    BackdropMaterial::Solid,
                                ] {
                                    let selected = self.cfg.backdrop == mat;
                                    let btn = egui::Button::new(
                                        RichText::new(mat.label()).size(12.0).color(if selected {
                                            Color32::WHITE
                                        } else {
                                            text_primary(self.is_dark)
                                        }),
                                    )
                                    .fill(if selected {
                                        Color32::from_rgb(0, 120, 212)
                                    } else {
                                        subtle_btn_bg(self.is_dark)
                                    })
                                    .stroke(if selected {
                                        Stroke::NONE
                                    } else {
                                        Stroke::new(1.0, control_border(self.is_dark))
                                    })
                                    .corner_radius(CornerRadius::same(6));
                                    if ui.add(btn).clicked() && !selected {
                                        self.cfg.backdrop = mat;
                                        changed = true;
                                    }
                                }
                            });

                            ui.add_space(8.0);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("外框大小")
                                        .size(13.0)
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let mut pct = (self.cfg.scale * 100.0).round() as i32;
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut pct, 65..=200)
                                                .suffix("%")
                                                .show_value(true),
                                        )
                                        .changed()
                                    {
                                        self.cfg.scale = pct as f32 / 100.0;
                                        changed = true;
                                    }
                                });
                            });

                            ui.add_space(4.0);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("文字字号")
                                        .size(13.0)
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut self.cfg.font_size, 10.0..=32.0)
                                                .step_by(0.5)
                                                .suffix(" px")
                                                .show_value(true),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                            });

                            ui.add_space(4.0);

                            if self.cfg.backdrop.is_system_material() {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("材质染色浓度（0% 为无染色纯毛玻璃）")
                                            .size(13.0)
                                            .color(text_primary(self.is_dark)),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let mut tint_pct =
                                            (self.cfg.material_tint * 100.0).round() as i32;
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut tint_pct, 0..=60)
                                                    .suffix("%")
                                                    .show_value(true),
                                            )
                                            .changed()
                                        {
                                            self.cfg.material_tint = tint_pct as f32 / 100.0;
                                            changed = true;
                                        }
                                    });
                                });

                                card_divider(ui, self.is_dark);
                                changed |= setting_switch_row(
                                    ui,
                                    self.is_dark,
                                    "系统材质下文字自动适配深浅色",
                                    "浅色材质自动用深墨色文字，深色材质自动用亮白色文字",
                                    &mut self.cfg.auto_text_color,
                                );
                            } else {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("卡片背景不透明度")
                                            .size(13.0)
                                            .color(text_primary(self.is_dark)),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let mut pct = (self.cfg.opacity * 100.0).round() as i32;
                                        if ui
                                            .add(
                                                egui::Slider::new(&mut pct, 40..=100)
                                                    .suffix("%")
                                                    .show_value(true),
                                            )
                                            .changed()
                                        {
                                            self.cfg.opacity = pct as f32 / 100.0;
                                            changed = true;
                                        }
                                    });
                                });
                            }

                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("状态配色（点击色块打开调色板）")
                                    .size(12.5)
                                    .color(text_secondary(self.is_dark)),
                            );
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                changed |= color_chip(
                                    ui,
                                    "中文",
                                    &mut self.cfg.color_cn,
                                    self.is_dark,
                                    &mut self.hex_edit_buf,
                                    &mut self.hex_edit_active_label,
                                );
                                changed |= color_chip(
                                    ui,
                                    "英文",
                                    &mut self.cfg.color_en,
                                    self.is_dark,
                                    &mut self.hex_edit_buf,
                                    &mut self.hex_edit_active_label,
                                );
                                changed |= color_chip(
                                    ui,
                                    "日文",
                                    &mut self.cfg.color_jp,
                                    self.is_dark,
                                    &mut self.hex_edit_buf,
                                    &mut self.hex_edit_active_label,
                                );
                                changed |= color_chip(
                                    ui,
                                    "韩文",
                                    &mut self.cfg.color_kr,
                                    self.is_dark,
                                    &mut self.hex_edit_buf,
                                    &mut self.hex_edit_active_label,
                                );
                                changed |= color_chip(
                                    ui,
                                    "大写",
                                    &mut self.cfg.color_caps,
                                    self.is_dark,
                                    &mut self.hex_edit_buf,
                                    &mut self.hex_edit_active_label,
                                );
                                changed |= color_chip(
                                    ui,
                                    "文字",
                                    &mut self.cfg.color_text,
                                    self.is_dark,
                                    &mut self.hex_edit_buf,
                                    &mut self.hex_edit_active_label,
                                );
                            });
                        });

                        ui.add_space(10.0);

                        // ── Card 2: Win8 Trigger & Dismiss Behavior ──
                        fluent_card(ui, self.is_dark, |ui| {
                            ui.label(
                                RichText::new("触发与隐藏逻辑")
                                    .size(14.0)
                                    .strong()
                                    .color(text_primary(self.is_dark)),
                            );
                            ui.add_space(6.0);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "输入框获得焦点时提示",
                                "点击或 Tab 进入可编辑输入框时短暂显示当前语言状态",
                                &mut self.cfg.show_on_focus,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "自动忽略同一输入框重复回焦",
                                "点击应用空白处被自动拉回原输入框时不重复弹窗",
                                &mut self.cfg.ignore_repeat_same_input,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "焦点内切换语言 / 模式时提示",
                                "在输入框内按 Shift、Win+Space、半角/全角或 CapsLock 时弹出",
                                &mut self.cfg.show_on_mode_change,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "开始打字时立即隐藏",
                                "敲击字符键输入时 55ms 快速淡出，不遮挡正在输入的文字",
                                &mut self.cfg.hide_on_typing,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "密码输入框内隐藏提示",
                                "自动识别密码框并抑制悬浮窗弹出",
                                &mut self.cfg.ignore_password,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "区分美式英文键盘为 EN",
                                "开启后纯英文键盘显示 EN，中文输入法英文模式显示 英",
                                &mut self.cfg.distinguish_us_keyboard,
                            );
                            card_divider(ui, self.is_dark);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("自动消失停留时长")
                                        .size(13.0)
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Slider::new(
                                                &mut self.cfg.duration_ms,
                                                400..=3000,
                                            )
                                            .step_by(50.0)
                                            .suffix(" ms"),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                            });
                        });

                        ui.add_space(10.0);

                        // ── Card 3: Position & Offsets ──
                        fluent_card(ui, self.is_dark, |ui| {
                            ui.label(
                                RichText::new("光标相对位置与偏移")
                                    .size(14.0)
                                    .strong()
                                    .color(text_primary(self.is_dark)),
                            );
                            ui.add_space(6.0);

                            ui.horizontal_wrapped(|ui| {
                                for anchor in [
                                    BadgeAnchor::BottomRight,
                                    BadgeAnchor::TopRight,
                                    BadgeAnchor::BottomLeft,
                                    BadgeAnchor::TopLeft,
                                ] {
                                    let sel = self.cfg.anchor == anchor;
                                    let btn = egui::Button::new(
                                        RichText::new(anchor.label()).size(12.0).color(if sel {
                                            Color32::WHITE
                                        } else {
                                            text_primary(self.is_dark)
                                        }),
                                    )
                                    .fill(if sel {
                                        Color32::from_rgb(0, 120, 212)
                                    } else {
                                        subtle_btn_bg(self.is_dark)
                                    })
                                    .stroke(if sel {
                                        Stroke::NONE
                                    } else {
                                        Stroke::new(1.0, control_border(self.is_dark))
                                    })
                                    .corner_radius(CornerRadius::same(6));
                                    if ui.add(btn).clicked() && !sel {
                                        self.cfg.anchor = anchor;
                                        changed = true;
                                    }
                                }
                            });

                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("水平偏移 (X)")
                                        .size(13.0)
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut self.cfg.offset_x, -40..=40)
                                                .suffix(" px"),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("垂直偏移 (Y)")
                                        .size(13.0)
                                        .color(text_primary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut self.cfg.offset_y, -40..=40)
                                                .suffix(" px"),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                });
                            });

                            card_divider(ui, self.is_dark);
                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "自绘编辑器降级跟随鼠标点击处",
                                "当纯 Canvas 自绘框未暴露光标坐标时，在最近点击处附近显示",
                                &mut self.cfg.fallback_to_mouse,
                            );
                        });

                        ui.add_space(10.0);

                        // ── Card 4: Gaming & Anti-Cheat Safety ──
                        fluent_card(ui, self.is_dark, |ui| {
                            ui.label(
                                RichText::new("游戏防打扰与反作弊安全")
                                    .size(14.0)
                                    .strong()
                                    .color(text_primary(self.is_dark)),
                            );
                            ui.add_space(6.0);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "检测到反作弊进程运行时自动停止",
                                "发现 ACE / EAC / BE / Vanguard 运行时立即卸载钩子",
                                &mut self.cfg.stop_on_anticheat,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "检测到反作弊时直接退出程序",
                                "关闭则游戏退出后自动恢复；开启则直接退出后台进程",
                                &mut self.cfg.exit_on_anticheat,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "全屏窗口自动静默",
                                "独占全屏、无边框全屏及 F11 全屏时自动隐藏提示",
                                &mut self.cfg.pause_on_fullscreen,
                            );
                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "鼠标指针被捕获并锁定时自动静默",
                                "如窗口化 MC / CS 等视角锁鼠状态下全局静默一切提示",
                                &mut self.cfg.pause_on_mouse_lock,
                            );
                            card_divider(ui, self.is_dark);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("反作弊进程黑名单（检测到运行即全局停止）")
                                        .size(12.5)
                                        .color(text_secondary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("重置内置反作弊名单").size(11.5),
                                            )
                                            .corner_radius(CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        self.cfg.anticheat_processes =
                                            default_anticheat_processes();
                                        self.anticheat_text =
                                            self.cfg.anticheat_processes.join("\n");
                                        changed = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            changed |= scrollable_process_list_editor(
                                ui,
                                "anticheat_scroll_area",
                                self.is_dark,
                                &mut self.anticheat_text,
                                "sguard64.exe\neasyanticheat_eos.exe\nbeservice.exe\nvgc.exe",
                            );

                            ui.add_space(8.0);

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("排除应用黑名单（仅在该窗口内静默）")
                                        .size(12.5)
                                        .color(text_secondary(self.is_dark)),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("补充常见游戏名单").size(11.5),
                                            )
                                            .corner_radius(CornerRadius::same(5)),
                                        )
                                        .clicked()
                                    {
                                        let mut merged: Vec<String> = self
                                            .blacklist_text
                                            .lines()
                                            .map(|s| s.trim().to_ascii_lowercase())
                                            .filter(|s| !s.is_empty())
                                            .collect();
                                        for item in default_game_blacklist() {
                                            if !merged.contains(&item) {
                                                merged.push(item);
                                            }
                                        }
                                        self.blacklist_text = merged.join("\n");
                                        changed = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            changed |= scrollable_process_list_editor(
                                ui,
                                "blacklist_scroll_area",
                                self.is_dark,
                                &mut self.blacklist_text,
                                "cs2.exe\nvalorant.exe",
                            );

                            card_divider(ui, self.is_dark);

                            changed |= setting_switch_row(
                                ui,
                                self.is_dark,
                                "开机自动启动",
                                "登录 Windows 时静默启动后台守护进程",
                                &mut self.cfg.launch_at_startup,
                            );
                        });

                        ui.add_space(10.0);

                        // Footer bar
                        ui.horizontal(|ui| {
                            if let Some((ref msg, ts)) = self.status_toast
                                && now - ts < 2.2
                            {
                                ui.label(
                                    RichText::new(format!("✓ {msg}"))
                                        .size(12.0)
                                        .color(Color32::from_rgb(38, 178, 96)),
                                );
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("恢复默认配置").size(12.0),
                                        )
                                        .corner_radius(CornerRadius::same(6)),
                                    )
                                    .clicked()
                                {
                                    let keep_autostart = self.cfg.launch_at_startup;
                                    self.cfg = AppConfig::default();
                                    self.cfg.launch_at_startup = keep_autostart;
                                    self.anticheat_text = self.cfg.anticheat_processes.join("\n");
                                    self.blacklist_text = self.cfg.blacklist_processes.join("\n");
                                    changed = true;
                                }
                            });
                        });

                        ui.add_space(6.0);

                        if changed {
                            self.commit_changes(now);
                        }
                    });
            });
    }
}

fn draw_live_preview_canvas(
    ui: &mut Ui,
    cfg: &AppConfig,
    is_dark: bool,
    selected_idx: &mut usize,
    now: f64,
) {
    let samples: [(&str, [u8; 3]); 5] = [
        ("中", cfg.color_cn),
        (
            if cfg.distinguish_us_keyboard { "EN" } else { "英" },
            cfg.color_en,
        ),
        ("あ", cfg.color_jp),
        ("가", cfg.color_kr),
        ("大写", cfg.color_caps),
    ];

    // Mock editor box (ample height so badge at any offset/scale never clips)
    let desired = Vec2::new(ui.available_width(), 96.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();

    let editor_bg = if is_dark {
        Color32::from_rgba_unmultiplied(16, 18, 22, 165)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 195)
    };
    painter.rect_filled(rect, CornerRadius::same(8), editor_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, card_border(is_dark)),
        StrokeKind::Inside,
    );

    let sample_text = "你好，Win8 光标状态提示";
    let base_y = match cfg.anchor {
        BadgeAnchor::TopRight | BadgeAnchor::TopLeft => rect.center().y + 10.0,
        BadgeAnchor::BottomRight | BadgeAnchor::BottomLeft => rect.center().y - 12.0,
    };
    let text_pos = Pos2::new(rect.left() + 24.0, base_y - 10.0);
    let galley = painter.layout_no_wrap(
        sample_text.to_string(),
        FontId::proportional(15.0),
        text_primary(is_dark),
    );
    let caret_x = text_pos.x + galley.size().x + 2.0;
    let caret_top = base_y - 10.0;
    let caret_bot = base_y + 10.0;
    painter.galley(text_pos, galley, text_primary(is_dark));

    // Smoothly pulsing I-beam caret (never completely disappears so anchor relationship is always clear)
    let pulse = ((now * 4.5).sin() * 0.5 + 0.5) as f32;
    let caret_alpha = (115.0 + 140.0 * pulse).round() as u8;
    let tp = text_primary(is_dark);
    let caret_col = Color32::from_rgba_unmultiplied(tp.r(), tp.g(), tp.b(), caret_alpha);
    painter.line_segment(
        [Pos2::new(caret_x, caret_top), Pos2::new(caret_x, caret_bot)],
        Stroke::new(1.8, caret_col),
    );
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(45));

    // Simulated floating badge matching Direct2D overlay.rs geometry, independent font_size & DWM material
    let (badge_str, rgb) = samples[*selected_idx % samples.len()];
    let char_cnt = badge_str.chars().count();
    let font_px = if char_cnt <= 1 {
        cfg.font_size
    } else {
        cfg.font_size * 0.85
    };
    let base_h = match cfg.theme {
        BadgeTheme::Win8Classic => 30.0,
        BadgeTheme::FluentCapsule => 32.0,
    };
    let bh = (base_h * cfg.scale).round().clamp(18.0, 64.0);
    let bw = if char_cnt <= 1 {
        bh
    } else {
        let extra = (font_px * 0.94).max(12.0 * cfg.scale);
        (bh + (char_cnt as f32 - 1.0) * extra).round().max(bh)
    };

    let ox = cfg.offset_x as f32;
    let oy = cfg.offset_y as f32;
    let (bx, by) = match cfg.anchor {
        BadgeAnchor::BottomRight => (caret_x + 1.0 + ox, caret_bot + oy),
        BadgeAnchor::TopRight => (caret_x + 1.0 + ox, caret_top - bh - oy),
        BadgeAnchor::BottomLeft => (caret_x - bw - ox, caret_bot + oy),
        BadgeAnchor::TopLeft => (caret_x - bw - ox, caret_top - bh - oy),
    };
    let badge_rect = Rect::from_min_size(
        Pos2::new(
            bx.clamp(rect.left() + 8.0, rect.right() - bw - 8.0),
            by.clamp(rect.top() + 8.0, rect.bottom() - bh - 8.0),
        ),
        Vec2::new(bw, bh),
    );

    let is_sys_mat = cfg.backdrop.is_system_material();
    let alpha_f = if is_sys_mat {
        1.0
    } else {
        cfg.opacity.clamp(0.35, 1.0)
    };
    let alpha = (alpha_f * 255.0).round() as u8;

    let fg_rgb = if is_sys_mat && cfg.auto_text_color && cfg.material_tint < 0.45 {
        if is_dark {
            [246, 248, 252]
        } else {
            [24, 28, 36]
        }
    } else {
        cfg.color_text
    };
    let fg = Color32::from_rgba_unmultiplied(fg_rgb[0], fg_rgb[1], fg_rgb[2], alpha);

    let radius = match cfg.theme {
        BadgeTheme::Win8Classic => 0u8,
        BadgeTheme::FluentCapsule => {
            if is_sys_mat {
                4 // Matches Win11 DWMWCP_ROUNDSMALL compact flyout radius
            } else {
                (bh * 0.29).round().max(5.0) as u8
            }
        }
    };
    let cr = CornerRadius::same(radius);

    // Compact tooltip shadow for system material; multi-ring elevation shadow for solid capsule
    if cfg.theme == BadgeTheme::Win8Classic && !is_sys_mat {
        painter.rect_filled(
            badge_rect.translate(Vec2::new(1.5, 1.5)),
            CornerRadius::ZERO,
            Color32::from_black_alpha((45.0 * alpha_f) as u8),
        );
    } else if is_sys_mat && cfg.theme == BadgeTheme::FluentCapsule {
        for i in (1..=3).rev() {
            let spread = i as f32 * 0.9;
            let y_shift = i as f32 * 0.4;
            let ring_alpha = ((12.0 * (1.0 - (i as f32 - 1.0) / 3.5)) * alpha_f).round() as u8;
            let sh_rect = Rect::from_min_max(
                Pos2::new(badge_rect.min.x - spread, badge_rect.min.y - spread * 0.5 + y_shift),
                Pos2::new(badge_rect.max.x + spread, badge_rect.max.y + spread + y_shift),
            );
            painter.rect_filled(
                sh_rect,
                CornerRadius::same(radius.saturating_add(spread.round() as u8)),
                Color32::from_black_alpha(ring_alpha),
            );
        }
    } else if !is_sys_mat {
        for i in (1..=5).rev() {
            let spread = i as f32 * 1.1;
            let y_shift = i as f32 * 0.45;
            let ring_alpha = ((14.0 * (1.0 - (i as f32 - 1.0) / 5.2)) * alpha_f).round() as u8;
            let sh_rect = Rect::from_min_max(
                Pos2::new(
                    badge_rect.min.x - spread,
                    badge_rect.min.y - spread * 0.6 + y_shift,
                ),
                Pos2::new(
                    badge_rect.max.x + spread,
                    badge_rect.max.y + spread + y_shift,
                ),
            );
            painter.rect_filled(
                sh_rect,
                CornerRadius::same(radius.saturating_add(spread.round() as u8)),
                Color32::from_black_alpha(ring_alpha),
            );
        }
    }

    // Cut out interior shadow first
    painter.rect_filled(badge_rect, cr, editor_bg);

    if is_sys_mat {
        // Simulated DWM Mica / MicaAlt / Pearlescent Acrylic base plate + optional light tint
        let mat_base = match (cfg.backdrop, is_dark) {
            (BackdropMaterial::Mica, false) => Color32::from_rgba_unmultiplied(245, 246, 249, 250),
            (BackdropMaterial::Mica, true) => Color32::from_rgba_unmultiplied(32, 34, 38, 246),
            (BackdropMaterial::MicaAlt, false) => Color32::from_rgba_unmultiplied(233, 235, 240, 250),
            (BackdropMaterial::MicaAlt, true) => Color32::from_rgba_unmultiplied(26, 28, 32, 248),
            (_, false) => Color32::from_rgba_unmultiplied(248, 250, 254, 236),
            (_, true) => Color32::from_rgba_unmultiplied(36, 39, 46, 232),
        };
        painter.rect_filled(badge_rect, cr, mat_base);

        let tint_a = (cfg.material_tint.clamp(0.0, 0.65) * alpha_f * 255.0).round() as u8;
        if tint_a > 0 {
            let tint_col = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], tint_a);
            painter.rect_filled(badge_rect, cr, tint_col);
        }

        let rim = if is_dark {
            Color32::from_white_alpha((38.0 * alpha_f) as u8)
        } else {
            Color32::from_black_alpha((24.0 * alpha_f) as u8)
        };
        painter.rect_stroke(badge_rect, cr, Stroke::new(1.0, rim), StrokeKind::Inside);
    } else {
        let fill = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], alpha);
        painter.rect_filled(badge_rect, cr, fill);
        let rim = match cfg.theme {
            BadgeTheme::Win8Classic => {
                let lum = 0.299 * (rgb[0] as f32) + 0.587 * (rgb[1] as f32) + 0.114 * (rgb[2] as f32);
                if lum > 184.0 {
                    Color32::from_black_alpha((85.0 * alpha_f) as u8)
                } else {
                    Color32::from_white_alpha((72.0 * alpha_f) as u8)
                }
            }
            BadgeTheme::FluentCapsule => Color32::from_white_alpha((48.0 * alpha_f) as u8),
        };
        painter.rect_stroke(badge_rect, cr, Stroke::new(1.0, rim), StrokeKind::Inside);
    }

    painter.text(
        Pos2::new(badge_rect.center().x, badge_rect.center().y - 0.5),
        Align2::CENTER_CENTER,
        badge_str,
        FontId::proportional(font_px),
        fg,
    );

    // Quick state switcher pills below canvas
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("点击切换预览状态：")
                .size(12.0)
                .color(text_secondary(is_dark)),
        );
        for (idx, (label, col)) in samples.iter().enumerate() {
            let active = *selected_idx == idx;
            let pill = egui::Button::new(
                RichText::new(*label)
                    .size(12.0)
                    .color(if active { Color32::WHITE } else { text_primary(is_dark) }),
            )
            .fill(if active {
                Color32::from_rgb(col[0], col[1], col[2])
            } else {
                subtle_btn_bg(is_dark)
            })
            .stroke(if active {
                Stroke::NONE
            } else {
                Stroke::new(1.0, control_border(is_dark))
            })
            .corner_radius(CornerRadius::same(5));
            if ui.add(pill).clicked() {
                *selected_idx = idx;
            }
        }
    });
}

fn fluent_card(ui: &mut Ui, is_dark: bool, add_contents: impl FnOnce(&mut Ui)) {
    let target_outer_w = (ui.available_width() - 10.0).max(200.0);
    let inner_w = (target_outer_w - 28.0).max(160.0);
    Frame::NONE
        .fill(card_bg(is_dark))
        .stroke(Stroke::new(1.0, card_border(is_dark)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            add_contents(ui);
        });
}

fn card_divider(ui: &mut Ui, is_dark: bool) {
    ui.add_space(5.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter()
        .line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0, card_border(is_dark)));
    ui.add_space(5.0);
}

fn setting_switch_row(
    ui: &mut Ui,
    is_dark: bool,
    title: &str,
    subtitle: &str,
    value: &mut bool,
) -> bool {
    let mut toggled = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(title)
                    .size(13.5)
                    .color(text_primary(is_dark)),
            );
            ui.label(
                RichText::new(subtitle)
                    .size(11.5)
                    .color(text_secondary(is_dark)),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if pill_toggle(ui, value, is_dark).changed() {
                toggled = true;
            }
        });
    });
    toggled
}

fn pill_toggle(ui: &mut Ui, on: &mut bool, is_dark: bool) -> egui::Response {
    let desired_size = Vec2::new(40.0, 21.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
    let off_bg = if is_dark {
        Color32::from_rgb(68, 72, 82)
    } else {
        Color32::from_rgb(198, 203, 212)
    };
    let on_bg = Color32::from_rgb(0, 120, 212);
    let bg = lerp_color(off_bg, on_bg, how_on);

    let radius = (rect.height() * 0.5).round() as u8;
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), bg);

    let circle_x = egui::lerp((rect.left() + 10.5)..=(rect.right() - 10.5), how_on);
    ui.painter().circle_filled(
        Pos2::new(circle_x, rect.center().y),
        7.5,
        Color32::WHITE,
    );
    response
}

fn color_chip(
    ui: &mut Ui,
    label: &'static str,
    rgb: &mut [u8; 3],
    is_dark: bool,
    hex_buf: &mut String,
    active_hex_label: &mut Option<&'static str>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let swatch_col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
        let (swatch_rect, swatch_resp) =
            ui.allocate_exact_size(Vec2::new(22.0, 16.0), Sense::click());
        ui.painter()
            .rect_filled(swatch_rect, CornerRadius::same(4), swatch_col);
        let border_col = if swatch_resp.hovered() {
            Color32::from_rgb(0, 120, 212)
        } else {
            card_border(is_dark)
        };
        ui.painter().rect_stroke(
            swatch_rect,
            CornerRadius::same(4),
            Stroke::new(1.0, border_col),
            StrokeKind::Inside,
        );

        egui::Popup::menu(&swatch_resp)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(228.0);
                if *active_hex_label != Some(label) {
                    *hex_buf = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                    *active_hex_label = Some(label);
                }
                changed |= draw_chinese_color_picker(ui, label, rgb, is_dark, hex_buf);
            });

        ui.label(
            RichText::new(label)
                .size(12.5)
                .color(text_primary(is_dark)),
        );
    });
    changed
}

fn draw_chinese_color_picker(
    ui: &mut Ui,
    label: &str,
    rgb: &mut [u8; 3],
    is_dark: bool,
    hex_buf: &mut String,
) -> bool {
    let mut changed = false;

    // Header: Title + #RRGGBB hex input + Copy button (no cryptic "U8" or missing emoji box!)
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{label}配色"))
                .size(12.5)
                .strong()
                .color(text_primary(is_dark)),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let current_hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
            if ui
                .add(
                    egui::Button::new(RichText::new("复制").size(11.5))
                        .corner_radius(CornerRadius::same(4)),
                )
                .clicked()
            {
                ui.ctx().copy_text(current_hex.clone());
            }
            let hex_resp = ui.add(
                egui::TextEdit::singleline(hex_buf)
                    .desired_width(74.0)
                    .font(FontId::monospace(12.0)),
            );
            if hex_resp.changed() {
                if let Some(parsed) = parse_hex_rgb(hex_buf) {
                    *rgb = parsed;
                    changed = true;
                }
            } else if !hex_resp.has_focus() && *hex_buf != current_hex {
                *hex_buf = current_hex;
            }
        });
    });

    ui.add_space(4.0);

    // 2D Saturation-Value GPU Mesh canvas + Hue rainbow bar
    let mut hsva = Hsva::from_srgb(*rgb);

    let sv_size = Vec2::new(ui.available_width(), 126.0);
    let (sv_rect, sv_resp) = ui.allocate_exact_size(sv_size, Sense::click_and_drag());
    if (sv_resp.clicked() || sv_resp.dragged())
        && let Some(pos) = sv_resp.interact_pointer_pos()
    {
        hsva.s = ((pos.x - sv_rect.left()) / sv_rect.width()).clamp(0.0, 1.0);
        hsva.v = (1.0 - (pos.y - sv_rect.top()) / sv_rect.height()).clamp(0.0, 1.0);
        *rgb = hsva.to_srgb();
        *hex_buf = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
        changed = true;
    }

    // Render smooth 2D SV gradient via 12x10 GPU triangle mesh
    {
        let nx = 12usize;
        let ny = 10usize;
        let mut mesh = Mesh::default();
        for iy in 0..=ny {
            let v = 1.0 - (iy as f32 / ny as f32);
            let y = egui::lerp(sv_rect.top()..=sv_rect.bottom(), iy as f32 / ny as f32);
            for ix in 0..=nx {
                let s = ix as f32 / nx as f32;
                let x = egui::lerp(sv_rect.left()..=sv_rect.right(), s);
                let col: Color32 = Hsva::new(hsva.h, s, v, 1.0).into();
                mesh.colored_vertex(Pos2::new(x, y), col);
            }
        }
        let stride = (nx + 1) as u32;
        for iy in 0..(ny as u32) {
            for ix in 0..(nx as u32) {
                let i0 = iy * stride + ix;
                let i1 = i0 + 1;
                let i2 = i0 + stride;
                let i3 = i2 + 1;
                mesh.add_triangle(i0, i2, i1);
                mesh.add_triangle(i1, i2, i3);
            }
        }
        ui.painter().add(egui::Shape::mesh(mesh));
        let handle_pos = Pos2::new(
            sv_rect.left() + hsva.s * sv_rect.width(),
            sv_rect.top() + (1.0 - hsva.v) * sv_rect.height(),
        );
        ui.painter()
            .circle_stroke(handle_pos, 6.0, Stroke::new(1.8, Color32::WHITE));
        ui.painter()
            .circle_stroke(handle_pos, 7.2, Stroke::new(1.0, Color32::BLACK));
    }

    ui.add_space(4.0);

    // Hue rainbow bar
    let (h_rect, h_resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 14.0), Sense::click_and_drag());
    if (h_resp.clicked() || h_resp.dragged())
        && let Some(pos) = h_resp.interact_pointer_pos()
    {
        hsva.h = ((pos.x - h_rect.left()) / h_rect.width()).clamp(0.0, 1.0);
        *rgb = hsva.to_srgb();
        *hex_buf = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
        changed = true;
    }
    {
        let stops = 18usize;
        let mut mesh = Mesh::default();
        for i in 0..=stops {
            let t = i as f32 / stops as f32;
            let x = egui::lerp(h_rect.left()..=h_rect.right(), t);
            let col: Color32 = Hsva::new(t.min(0.999), 1.0, 1.0, 1.0).into();
            mesh.colored_vertex(Pos2::new(x, h_rect.top()), col);
            mesh.colored_vertex(Pos2::new(x, h_rect.bottom()), col);
        }
        for i in 0..(stops as u32) {
            let b = i * 2;
            mesh.add_triangle(b, b + 1, b + 2);
            mesh.add_triangle(b + 2, b + 1, b + 3);
        }
        ui.painter().add(egui::Shape::mesh(mesh));
        let hx = h_rect.left() + hsva.h * h_rect.width();
        ui.painter().rect_stroke(
            Rect::from_center_size(Pos2::new(hx, h_rect.center().y), Vec2::new(5.0, 16.0)),
            CornerRadius::same(2),
            Stroke::new(1.8, Color32::WHITE),
            StrokeKind::Outside,
        );
    }

    ui.add_space(4.0);

    // Explicit R / G / B 0..255 sliders
    for (ch_idx, ch_name) in [(0, "R"), (1, "G"), (2, "B")] {
        ui.horizontal(|ui| {
            ui.label(RichText::new(ch_name).size(11.5).monospace());
            if ui
                .add(egui::Slider::new(&mut rgb[ch_idx], 0..=255).show_value(true))
                .changed()
            {
                *hex_buf = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                changed = true;
            }
        });
    }

    ui.add_space(4.0);

    // Quick preset swatches
    let presets: [[u8; 3]; 8] = [
        [0, 120, 212],
        [42, 46, 54],
        [16, 137, 62],
        [122, 56, 178],
        [212, 107, 8],
        [209, 52, 56],
        [255, 255, 255],
        [24, 28, 36],
    ];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for p in presets {
            let (pr, presp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
            ui.painter()
                .rect_filled(pr, CornerRadius::same(4), Color32::from_rgb(p[0], p[1], p[2]));
            ui.painter().rect_stroke(
                pr,
                CornerRadius::same(4),
                Stroke::new(1.0, card_border(is_dark)),
                StrokeKind::Inside,
            );
            if presp.clicked() {
                *rgb = p;
                *hex_buf = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                changed = true;
            }
        }
    });

    changed
}

fn parse_hex_rgb(s: &str) -> Option<[u8; 3]> {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp_u8 = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(
        lerp_u8(a.r(), b.r()),
        lerp_u8(a.g(), b.g()),
        lerp_u8(a.b(), b.b()),
    )
}

fn card_bg(is_dark: bool) -> Color32 {
    // Clean, bright WinUI 3 translucent card layer over live DWM Mica backdrop (never muddy gray!)
    if is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 184)
    }
}

fn card_border(is_dark: bool) -> Color32 {
    if is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 20)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 15)
    }
}

fn control_border(is_dark: bool) -> Color32 {
    if is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 24)
    } else {
        Color32::from_rgba_unmultiplied(0, 0, 0, 22)
    }
}

fn subtle_btn_bg(is_dark: bool) -> Color32 {
    // WinUI 3 ControlFillColorDefaultBrush: elevated bright white in Light Mode (never black soot!)
    if is_dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 20)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 236)
    }
}

fn text_primary(is_dark: bool) -> Color32 {
    if is_dark {
        Color32::from_rgb(242, 244, 248)
    } else {
        Color32::from_rgb(28, 31, 36)
    }
}

fn text_secondary(is_dark: bool) -> Color32 {
    if is_dark {
        Color32::from_rgb(160, 166, 178)
    } else {
        Color32::from_rgb(108, 114, 126)
    }
}

fn apply_fluent_theme(ctx: &egui::Context, is_dark: bool) {
    let theme = if is_dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);

    let mut visuals = if is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.selection.bg_fill = Color32::from_rgb(0, 120, 212);
    if !is_dark {
        // Keep default egui buttons, slider rails, and controls bright & clean over Mica (no gray cast)
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 232);
        visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(0, 0, 0, 16);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, control_border(false));
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(250, 252, 255);
    }
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    let mut style = (*ctx.style_of(theme)).clone();
    style.visuals = visuals;
    style.interaction.selectable_labels = false;
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    ctx.set_style_of(theme, style);
}

fn install_cjk_system_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\YuGothM.ttc",
        r"C:\Windows\Fonts\malgun.ttf",
    ];
    let mut fonts = FontDefinitions::default();
    for (idx, path) in candidates.iter().enumerate() {
        if let Ok(bytes) = fs::read(path) {
            let name = format!("sys_cjk_{idx}");
            fonts
                .font_data
                .insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
            if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
                if idx == 0 {
                    fam.insert(0, name.clone());
                } else {
                    fam.push(name.clone());
                }
            }
            if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
                mono.push(name);
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn scrollable_process_list_editor(
    ui: &mut Ui,
    id_salt: &str,
    is_dark: bool,
    text: &mut String,
    hint: &str,
) -> bool {
    let mut changed = false;
    let editor_bg = if is_dark {
        Color32::from_rgba_unmultiplied(12, 14, 18, 130)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 150)
    };
    Frame::NONE
        .fill(editor_bg)
        .stroke(Stroke::new(1.0, card_border(is_dark)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id_salt)
                .max_height(82.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if ui
                        .add(
                            egui::TextEdit::multiline(text)
                                .frame(Frame::NONE)
                                .desired_rows(3)
                                .desired_width(f32::INFINITY)
                                .hint_text(hint),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                });
        });
    changed
}

fn find_own_settings_hwnd() -> Option<HWND> {
    unsafe {
        let self_pid = GetCurrentProcessId();
        let title_wide: Vec<u16> = SETTINGS_WINDOW_TITLE
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut prev = HWND::default();
        while let Ok(h) = FindWindowExW(
            None,
            if prev.0.is_null() { None } else { Some(prev) },
            PCWSTR::null(),
            PCWSTR(title_wide.as_ptr()),
        ) {
            if h.is_invalid() || h.0.is_null() {
                break;
            }
            let mut pid: u32 = 0;
            let _ = GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == self_pid {
                return Some(h);
            }
            prev = h;
        }
        None
    }
}

fn apply_settings_window_backdrop(hwnd: HWND, is_dark: bool) {
    unsafe {
        let dark_val: i32 = if is_dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(20), // DWMWA_USE_IMMERSIVE_DARK_MODE
            &dark_val as *const _ as *const c_void,
            size_of::<i32>() as u32,
        );

        let full_sheet = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &full_sheet);

        // Active Settings Window: prefer bright, clean Win11 Mica (2, matching SystemSettings.exe!)
        // -> fallback MicaAlt (4) -> fallback Win10 Acrylic
        let sbt_mica: i32 = 2;
        let ok_mica = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(38),
            &sbt_mica as *const _ as *const c_void,
            size_of::<i32>() as u32,
        )
        .is_ok();

        if !ok_mica {
            let sbt_mica_alt: i32 = 4;
            let ok_mica_alt = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(38),
                &sbt_mica_alt as *const _ as *const c_void,
                size_of::<i32>() as u32,
            )
            .is_ok();
            if !ok_mica_alt {
                let zero = MARGINS::default();
                let _ = DwmExtendFrameIntoClientArea(hwnd, &zero);
                let abgr = if is_dark { 0xB020232A } else { 0xB8FAFCFF };
                let _ = crate::overlay::set_window_composition_accent(hwnd, 4, 0, abgr);
            }
        }
    }
}

fn query_daemon_anticheat_hit(daemon_hwnd: HWND) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetWindowTextW(daemon_hwnd, &mut buf);
        if len <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        title
            .strip_prefix("InputTipRsDaemon|AC:")
            .filter(|s| !s.is_empty())
            .map(String::from)
    }
}
