use crate::config::AppConfig;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputStatus {
    ChineseNative,
    ChineseAscii,
    ComboCapsLock,
    EnglishLayout,
    JapaneseHiragana,
    JapaneseKatakanaFull,
    JapaneseKatakanaHalf,
    JapaneseAlphaFull,
    JapaneseAlphaHalf,
    KoreanHangul,
    KoreanAlpha,
    CapsLock,
}

impl InputStatus {
    pub fn display_text(self, _cfg: &AppConfig) -> &'static str {
        match self {
            Self::ChineseNative => "中",
            Self::ChineseAscii | Self::JapaneseAlphaHalf | Self::KoreanAlpha => "a",
            Self::ComboCapsLock => "A",
            Self::EnglishLayout => "EN",
            Self::JapaneseHiragana => "あ",
            Self::JapaneseKatakanaFull => "カ",
            Self::JapaneseKatakanaHalf => "ｶ",
            Self::JapaneseAlphaFull => "Ａ",
            Self::KoreanHangul => "가",
            Self::CapsLock => "⇪",
        }
    }

    pub fn is_caps_arrow(self) -> bool {
        matches!(self, Self::CapsLock)
    }

    pub fn badge_color(self, cfg: &AppConfig) -> [u8; 3] {
        match self {
            Self::ChineseNative => cfg.color_cn,
            Self::ChineseAscii | Self::EnglishLayout => cfg.color_en,
            Self::JapaneseHiragana | Self::JapaneseKatakanaFull | Self::JapaneseKatakanaHalf => {
                cfg.color_jp
            }
            Self::JapaneseAlphaFull | Self::JapaneseAlphaHalf => cfg.color_en,
            Self::KoreanHangul => cfg.color_kr,
            Self::KoreanAlpha => cfg.color_en,
            Self::ComboCapsLock | Self::CapsLock => cfg.color_caps,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub fn is_valid(self) -> bool {
        let w = self.right - self.left;
        let h = self.bottom - self.top;
        w >= 0 && h >= 0 && (self.left != 0 || self.top != 0 || self.right != 0 || self.bottom != 0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKind {
    FocusChanged,
    ModeProbe,
    CaretFollow,
    Preview,
}

#[derive(Debug, Clone)]
pub struct ProbeSnapshot {
    pub trigger: TriggerKind,
    pub fg_hwnd: isize,
    pub focus_hwnd: isize,
    pub element_hash: u64,
    pub element_bounds: Option<ScreenRect>,
    pub process_name: String,
    pub is_editable: bool,
    pub is_password: bool,
    pub terminal_awaiting_prompt: bool,
    pub retry_a11y_probe: bool,
    pub caret_rect: Option<ScreenRect>,
    pub status: InputStatus,
}

#[derive(Debug, Clone, Copy)]
pub enum StateAction {
    ShowBadge {
        status: InputStatus,
        rect: ScreenRect,
    },
    RelocateBadge {
        rect: ScreenRect,
    },
    DeferPrompt,
    FadeOutNormal,
    FadeOutFast,
    HideImmediate,
    None,
}

#[derive(Default)]
pub struct Win8StateMachine {
    active_focus_key: Option<(isize, u64)>,
    active_editable: bool,
    active_password: bool,
    last_status: Option<InputStatus>,
    last_caret: Option<ScreenRect>,
    deferred_terminal_since: Option<(isize, Instant)>,

    // Same-window repeat-focus suppression (prevents blank-space click auto-refocus spam in Electron/Antigravity)
    last_editable_fg_hwnd: isize,
    last_editable_key: Option<(isize, u64)>,
    last_editable_bounds: Option<ScreenRect>,
    last_editable_status: Option<InputStatus>,
    blurred_in_same_fg_at: Option<Instant>,
}

impl Win8StateMachine {
    pub fn new() -> Self {
        Self {
            active_focus_key: None,
            active_editable: false,
            active_password: false,
            last_status: None,
            last_caret: None,
            deferred_terminal_since: None,
            last_editable_fg_hwnd: 0,
            last_editable_key: None,
            last_editable_bounds: None,
            last_editable_status: None,
            blurred_in_same_fg_at: None,
        }
    }

    pub fn reset(&mut self) {
        self.active_focus_key = None;
        self.active_editable = false;
        self.active_password = false;
        self.last_status = None;
        self.last_caret = None;
        self.deferred_terminal_since = None;
        self.last_editable_fg_hwnd = 0;
        self.last_editable_key = None;
        self.last_editable_bounds = None;
        self.last_editable_status = None;
        self.blurred_in_same_fg_at = None;
    }

    pub fn is_active_editable(&self) -> bool {
        self.active_editable && !self.active_password
    }

    pub fn is_awaiting_terminal_prompt(&self) -> bool {
        self.deferred_terminal_since.is_some()
    }

    pub fn on_typing_key(&self, cfg: &AppConfig) -> StateAction {
        if cfg.hide_on_typing {
            StateAction::FadeOutFast
        } else {
            StateAction::None
        }
    }

    pub fn on_snapshot(
        &mut self,
        snap: ProbeSnapshot,
        cfg: &AppConfig,
        last_mouse_click: Option<(i32, i32, Instant)>,
    ) -> StateAction {
        self.on_snapshot_at(snap, cfg, last_mouse_click, Instant::now())
    }

    pub fn on_snapshot_at(
        &mut self,
        snap: ProbeSnapshot,
        cfg: &AppConfig,
        last_mouse_click: Option<(i32, i32, Instant)>,
        now: Instant,
    ) -> StateAction {
        if !cfg.enabled {
            self.reset();
            return StateAction::HideImmediate;
        }

        if snap.trigger == TriggerKind::Preview {
            let rect = snap
                .caret_rect
                .or_else(|| {
                    last_mouse_click.map(|(mx, my, _)| ScreenRect {
                        left: mx,
                        top: my - 10,
                        right: mx + 2,
                        bottom: my + 10,
                    })
                })
                .unwrap_or(ScreenRect {
                    left: 500,
                    top: 400,
                    right: 502,
                    bottom: 420,
                });
            return StateAction::ShowBadge {
                status: snap.status,
                rect,
            };
        }

        if cfg.is_process_blacklisted(&snap.process_name) {
            let was_showing = self.active_editable && !self.active_password;
            self.reset();
            return if was_showing {
                StateAction::FadeOutNormal
            } else {
                StateAction::None
            };
        }

        if !snap.is_editable || snap.focus_hwnd == 0 {
            self.deferred_terminal_since = None;
            let was_showing = self.active_editable && !self.active_password;
            if snap.fg_hwnd != 0 && snap.fg_hwnd == self.last_editable_fg_hwnd {
                // Still in the same foreground window (e.g. clicked blank area in Antigravity/Electron):
                // keep last_editable_* memory so bounce-back to the exact same input won't spam!
                if self.active_editable {
                    self.blurred_in_same_fg_at = Some(now);
                }
            } else {
                // Actually switched to a different top-level window (or desktop/fullscreen guard)
                self.last_editable_fg_hwnd = 0;
                self.last_editable_key = None;
                self.last_editable_bounds = None;
                self.last_editable_status = None;
                self.blurred_in_same_fg_at = None;
            }
            self.active_focus_key = Some((snap.focus_hwnd, snap.element_hash));
            self.active_editable = false;
            self.active_password = false;
            self.last_caret = None;
            return if was_showing {
                StateAction::FadeOutNormal
            } else {
                StateAction::None
            };
        }

        if cfg.ignore_password && snap.is_password {
            self.deferred_terminal_since = None;
            let was_showing = self.active_editable && !self.active_password;
            self.active_focus_key = Some((snap.focus_hwnd, snap.element_hash));
            self.active_editable = true;
            self.active_password = true;
            self.last_status = Some(snap.status);
            self.last_caret = None;
            self.last_editable_key = None;
            return if was_showing {
                StateAction::FadeOutNormal
            } else {
                StateAction::None
            };
        }

        if snap.trigger == TriggerKind::CaretFollow {
            if self.active_editable
                && !self.active_password
                && let Some(rect) = snap.caret_rect.filter(|r| r.is_valid())
            {
                let moved = self
                    .last_caret
                    .map(|old| (rect.left - old.left).abs() >= 3 || (rect.top - old.top).abs() >= 3)
                    .unwrap_or(true);
                if moved {
                    self.last_caret = Some(rect);
                    return StateAction::RelocateBadge { rect };
                }
            }
            return StateAction::None;
        }

        let new_key = (snap.focus_hwnd, snap.element_hash);
        let mut focus_entered = !self.active_editable || self.active_focus_key != Some(new_key);
        let mut mode_switched =
            self.active_editable && !focus_entered && self.last_status != Some(snap.status);

        // When a terminal (PowerShell / CMD / WSL) just opened and hasn't emitted its shell prompt yet
        // (cursor sitting at Column 0 of an empty line), defer popping up to 550ms until the prompt arrives!
        if focus_entered && cfg.show_on_focus && snap.terminal_awaiting_prompt {
            let start_ts = match self.deferred_terminal_since {
                Some((h, ts)) if h == snap.focus_hwnd => ts,
                _ => {
                    self.deferred_terminal_since = Some((snap.focus_hwnd, now));
                    return StateAction::DeferPrompt;
                }
            };
            if now.saturating_duration_since(start_ts) < Duration::from_millis(550) {
                return StateAction::DeferPrompt;
            }
        }
        self.deferred_terminal_since = None;

        // Suppress redundant popups when clicking blank space inside the same app causes focus to
        // momentarily drop and programmatically bounce right back to the exact same input box!
        if focus_entered
            && cfg.ignore_repeat_same_input
            && snap.fg_hwnd != 0
            && snap.fg_hwnd == self.last_editable_fg_hwnd
        {
            let same_key = self.last_editable_key == Some(new_key);
            let same_hwnd_and_bounds = self
                .last_editable_key
                .map(|(h, _)| h == snap.focus_hwnd)
                .unwrap_or(false)
                && match (snap.element_bounds, self.last_editable_bounds) {
                    (Some(a), Some(b)) => bounds_nearly_equal(a, b, 8),
                    _ => false,
                };

            if same_key || same_hwnd_and_bounds {
                if self.last_editable_status.is_some()
                    && self.last_editable_status != Some(snap.status)
                {
                    focus_entered = false;
                    mode_switched = true;
                } else {
                    let transient_bounce = self
                        .blurred_in_same_fg_at
                        .map(|t| now.saturating_duration_since(t) <= Duration::from_millis(1500))
                        .unwrap_or(false);

                    let outside_click_redirect = last_mouse_click
                        .filter(|(_, _, ts)| {
                            now.saturating_duration_since(*ts) <= Duration::from_millis(600)
                        })
                        .map(|(mx, my, _)| {
                            if let Some(eb) = snap.element_bounds {
                                !point_in_rect_padded(mx, my, eb, 20)
                            } else if let Some(cr) = snap.caret_rect {
                                (my - cr.top).abs() > 80
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);

                    if transient_bounce || outside_click_redirect {
                        focus_entered = false;
                    }
                }
            }
        }

        let was_showing = self.active_editable && !self.active_password;
        self.active_focus_key = Some(new_key);
        self.active_editable = true;
        self.active_password = snap.is_password;
        self.last_status = Some(snap.status);
        if snap.fg_hwnd != 0 {
            self.last_editable_fg_hwnd = snap.fg_hwnd;
        }
        self.last_editable_key = Some(new_key);
        if snap.element_bounds.is_some() {
            self.last_editable_bounds = snap.element_bounds;
        }
        self.last_editable_status = Some(snap.status);
        self.blurred_in_same_fg_at = None;

        let resolved_rect = snap
            .caret_rect
            .filter(|r| r.is_valid())
            .or(if !focus_entered { self.last_caret } else { None });

        if focus_entered || resolved_rect.is_some() {
            self.last_caret = resolved_rect;
        }

        let should_show = (focus_entered && cfg.show_on_focus)
            || (mode_switched && cfg.show_on_mode_change);

        if should_show && let Some(rect) = resolved_rect {
            return StateAction::ShowBadge {
                status: snap.status,
                rect,
            };
        }

        if focus_entered && resolved_rect.is_none() && was_showing {
            return StateAction::FadeOutNormal;
        }

        StateAction::None
    }
}

fn bounds_nearly_equal(a: ScreenRect, b: ScreenRect, tol: i32) -> bool {
    (a.left - b.left).abs() <= tol
        && (a.top - b.top).abs() <= tol
        && (a.right - b.right).abs() <= tol
        && (a.bottom - b.bottom).abs() <= tol
}

fn point_in_rect_padded(x: i32, y: i32, r: ScreenRect, pad: i32) -> bool {
    x >= r.left - pad && x <= r.right + pad && y >= r.top - pad && y <= r.bottom + pad
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rect() -> ScreenRect {
        ScreenRect {
            left: 300,
            top: 800,
            right: 302,
            bottom: 820,
        }
    }

    fn sample_box_bounds() -> ScreenRect {
        ScreenRect {
            left: 280,
            top: 785,
            right: 900,
            bottom: 840,
        }
    }

    fn editable_snap(hwnd: isize, hash: u64, status: InputStatus) -> ProbeSnapshot {
        ProbeSnapshot {
            trigger: TriggerKind::FocusChanged,
            fg_hwnd: 5000,
            focus_hwnd: hwnd,
            element_hash: hash,
            element_bounds: Some(sample_box_bounds()),
            process_name: "notepad.exe".into(),
            is_editable: true,
            is_password: false,
            terminal_awaiting_prompt: false,
            retry_a11y_probe: false,
            caret_rect: Some(sample_rect()),
            status,
        }
    }

    #[test]
    fn pops_on_focus_enter_and_not_on_duplicate_same_focus() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();

        let a1 = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None);
        assert!(matches!(
            a1,
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                ..
            }
        ));

        // Duplicate focus event in same control with same status -> no spam
        let a2 = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None);
        assert!(matches!(a2, StateAction::None));

        // Switching to a different <input> inside the same HWND (different hash & different bounds) -> pops!
        let mut second_box = editable_snap(101, 2, InputStatus::ChineseNative);
        second_box.element_bounds = Some(ScreenRect {
            left: 280,
            top: 100,
            right: 900,
            bottom: 140,
        });
        let a3 = sm.on_snapshot(second_box, &cfg, None);
        assert!(matches!(
            a3,
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                ..
            }
        ));
    }

    #[test]
    fn suppresses_blank_space_click_auto_refocus_in_same_window() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        // 1. Initial focus on chat input pops badge
        let a1 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            None,
            t0,
        );
        assert!(matches!(a1, StateAction::ShowBadge { .. }));

        // 2. Clicking blank area in same fg_hwnd (5000) blurs momentarily -> smooth FadeOutNormal
        let mut blank = editable_snap(101, 999, InputStatus::ChineseNative);
        blank.is_editable = false;
        let a2 = sm.on_snapshot_at(
            blank.clone(),
            &cfg,
            Some((450, 250, t0 + Duration::from_millis(500))),
            t0 + Duration::from_millis(510),
        );
        assert!(matches!(a2, StateAction::FadeOutNormal));

        // 3. 45ms later app JS calls chatInput.focus() -> suppressed!
        let a3 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            Some((450, 250, t0 + Duration::from_millis(500))),
            t0 + Duration::from_millis(555),
        );
        assert!(matches!(a3, StateAction::None));

        // 4. Even 10 seconds later after sitting unfocused in the same window, clicking blank space (y=250, outside y=785..840)
        // that programmatically redirects focus to chatInput is ALSO suppressed!
        let t_blur = t0 + Duration::from_secs(2);
        let _ = sm.on_snapshot_at(blank, &cfg, None, t_blur);
        let t_blank_click = t0 + Duration::from_secs(12);
        let a4 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            Some((450, 250, t_blank_click)),
            t_blank_click + Duration::from_millis(40),
        );
        assert!(matches!(a4, StateAction::None));

        // 5. Switching to ANOTHER foreground window (fg_hwnd=6000) and coming back DOES pop!
        let mut other_win = editable_snap(202, 0, InputStatus::ChineseNative);
        other_win.fg_hwnd = 6000;
        other_win.is_editable = false;
        let _ = sm.on_snapshot_at(other_win, &cfg, None, t0 + Duration::from_secs(15));
        let a5 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            None,
            t0 + Duration::from_secs(16),
        );
        assert!(matches!(a5, StateAction::ShowBadge { .. }));
    }

    #[test]
    fn pops_on_mode_switch_within_focused_editor() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();

        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None);
        let mut probe = editable_snap(101, 1, InputStatus::ChineseAscii);
        probe.trigger = TriggerKind::ModeProbe;

        let act = sm.on_snapshot(probe, &cfg, None);
        assert!(matches!(
            act,
            StateAction::ShowBadge {
                status: InputStatus::ChineseAscii,
                ..
            }
        ));
    }

    #[test]
    fn fades_out_smoothly_on_blur_password_and_typing() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();

        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::JapaneseHiragana), &cfg, None);
        assert!(matches!(sm.on_typing_key(&cfg), StateAction::FadeOutFast));

        // Password box fades out active badge smoothly instead of abrupt flash
        let mut pwd = editable_snap(101, 9, InputStatus::EnglishLayout);
        pwd.is_password = true;
        assert!(matches!(
            sm.on_snapshot(pwd, &cfg, None),
            StateAction::FadeOutNormal
        ));

        // Leaving editable control to another window fades out smoothly
        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None);
        let mut non_edit = editable_snap(102, 0, InputStatus::EnglishLayout);
        non_edit.fg_hwnd = 9999;
        non_edit.is_editable = false;
        assert!(matches!(
            sm.on_snapshot(non_edit, &cfg, None),
            StateAction::FadeOutNormal
        ));
    }

    #[test]
    fn defers_cold_terminal_until_prompt_renders_and_tracks_late_caret_move() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        // 1. Terminal opens at t=0ms with cursor at Column 0 (prompt not printed yet)
        let mut cold_term = editable_snap(777, 42, InputStatus::ChineseNative);
        cold_term.terminal_awaiting_prompt = true;
        cold_term.caret_rect = Some(ScreenRect {
            left: 108,
            top: 120,
            right: 110,
            bottom: 138,
        });
        assert!(matches!(
            sm.on_snapshot_at(cold_term.clone(), &cfg, None, t0),
            StateAction::DeferPrompt
        ));
        assert!(sm.is_awaiting_terminal_prompt());

        // 2. At t=220ms, shell prints "PS C:\Users\admin> " -> cursor moves to X=275
        let mut ready_term = cold_term;
        ready_term.terminal_awaiting_prompt = false;
        ready_term.caret_rect = Some(ScreenRect {
            left: 275,
            top: 140,
            right: 277,
            bottom: 158,
        });
        match sm.on_snapshot_at(
            ready_term.clone(),
            &cfg,
            None,
            t0 + Duration::from_millis(220),
        ) {
            StateAction::ShowBadge { rect, .. } => assert_eq!(rect.left, 275),
            other => panic!("expected ShowBadge at prompt, got {other:?}"),
        }
        assert!(!sm.is_awaiting_terminal_prompt());

        // 3. At t=400ms (while badge is still visible), async prompt theme shifts cursor to X=340
        let mut follow = ready_term;
        follow.trigger = TriggerKind::CaretFollow;
        follow.caret_rect = Some(ScreenRect {
            left: 340,
            top: 140,
            right: 342,
            bottom: 158,
        });
        match sm.on_snapshot_at(follow, &cfg, None, t0 + Duration::from_millis(400)) {
            StateAction::RelocateBadge { rect } => assert_eq!(rect.left, 340),
            other => panic!("expected RelocateBadge, got {other:?}"),
        }
    }

    #[test]
    fn hides_instead_of_falling_back_to_mouse_click_when_caret_unavailable() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();
        let click = Some((900, 460, t0));

        // 1. Entering a window with no caret rect does NOT fall back to mouse click
        let mut no_caret = editable_snap(888, 7, InputStatus::ChineseNative);
        no_caret.caret_rect = None;
        assert!(matches!(
            sm.on_snapshot_at(no_caret.clone(), &cfg, click, t0 + Duration::from_millis(20)),
            StateAction::None
        ));

        // 2. Mode switch in that same no-caret window also does NOT show at mouse click
        let mut mode_change = no_caret.clone();
        mode_change.trigger = TriggerKind::ModeProbe;
        mode_change.status = InputStatus::ChineseAscii;
        assert!(matches!(
            sm.on_snapshot_at(mode_change, &cfg, click, t0 + Duration::from_millis(200)),
            StateAction::None
        ));

        // 3. Switching from a valid caret editor to a no-caret editor clears stale caret and fades out old badge
        let _ = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            None,
            t0 + Duration::from_secs(1),
        );
        let mut no_caret_other = no_caret;
        no_caret_other.fg_hwnd = 7777;
        no_caret_other.focus_hwnd = 7777;
        assert!(matches!(
            sm.on_snapshot_at(
                no_caret_other.clone(),
                &cfg,
                click,
                t0 + Duration::from_secs(2)
            ),
            StateAction::FadeOutNormal
        ));
        // Subsequent mode switch must NOT reuse Notepad's stale caret from step 3
        no_caret_other.trigger = TriggerKind::ModeProbe;
        no_caret_other.status = InputStatus::ChineseAscii;
        assert!(matches!(
            sm.on_snapshot_at(no_caret_other, &cfg, click, t0 + Duration::from_secs(3)),
            StateAction::None
        ));
    }

    #[test]
    fn macos_aligned_labels_distinguish_combo_and_pure_english_caps() {
        let cfg = AppConfig::default();
        assert_eq!(InputStatus::ChineseNative.display_text(&cfg), "中");
        assert_eq!(InputStatus::ChineseAscii.display_text(&cfg), "a");
        assert_eq!(InputStatus::JapaneseAlphaHalf.display_text(&cfg), "a");
        assert_eq!(InputStatus::KoreanAlpha.display_text(&cfg), "a");
        assert_eq!(InputStatus::ComboCapsLock.display_text(&cfg), "A");
        assert_eq!(InputStatus::EnglishLayout.display_text(&cfg), "EN");
        assert_eq!(InputStatus::CapsLock.display_text(&cfg), "⇪");
        assert!(InputStatus::CapsLock.is_caps_arrow());
        assert!(!InputStatus::ComboCapsLock.is_caps_arrow());
        assert_eq!(InputStatus::ComboCapsLock.badge_color(&cfg), cfg.color_caps);
        assert_eq!(InputStatus::CapsLock.badge_color(&cfg), cfg.color_caps);
    }
}
