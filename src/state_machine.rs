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
        let w = i64::from(self.right) - i64::from(self.left);
        let h = i64::from(self.bottom) - i64::from(self.top);
        w >= 0 && h >= 0 && (self.left != 0 || self.top != 0 || self.right != 0 || self.bottom != 0)
    }
}

/// Constructs an anchor rectangle around a mouse cursor hotspot `(x, y)` so the badge
/// sits cleanly beside the pointer without covering the arrow tip.
pub fn mouse_anchor_rect(x: i32, y: i32) -> ScreenRect {
    ScreenRect {
        left: x,
        top: y,
        right: x.saturating_add(12),
        bottom: y.saturating_add(20),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeAnchorMode {
    Caret,
    Mouse,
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
    pub is_fullscreen: bool,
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
        anchor_mode: BadgeAnchorMode,
        full_monitor_clamp: bool,
    },
    RelocateBadge {
        rect: ScreenRect,
        full_monitor_clamp: bool,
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
    active_fullscreen_mouse: bool,
    last_status: Option<InputStatus>,
    last_caret: Option<ScreenRect>,
    deferred_terminal_since: Option<(isize, Instant)>,

    // Tracks last observed IME status on non-editable windows so mouse-fallback modes
    // can pop on genuine ModeProbe changes without spamming on clicks or no-op Shift taps.
    last_non_editable_status: Option<(isize, InputStatus)>,

    // Same-window repeat-focus suppression (prevents blank-space click auto-refocus spam in Electron/Antigravity)
    last_editable_fg_hwnd: isize,
    last_editable_key: Option<(isize, u64)>,
    last_editable_bounds: Option<ScreenRect>,
    last_editable_status: Option<InputStatus>,
    blurred_in_same_fg_at: Option<Instant>,
}

impl Win8StateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.active_focus_key = None;
        self.active_editable = false;
        self.active_password = false;
        self.active_fullscreen_mouse = false;
        self.last_status = None;
        self.last_caret = None;
        self.deferred_terminal_since = None;
        self.last_non_editable_status = None;
        self.last_editable_fg_hwnd = 0;
        self.last_editable_key = None;
        self.last_editable_bounds = None;
        self.last_editable_status = None;
        self.blurred_in_same_fg_at = None;
    }

    /// Clears active editable tracking when the OS reports the tracked window/input disappeared
    /// (closed, hidden, minimized, or began moving/resizing) so returning later always re-pops.
    pub fn on_active_window_vanished(&mut self) {
        self.active_focus_key = None;
        self.active_editable = false;
        self.active_password = false;
        self.active_fullscreen_mouse = false;
        self.last_caret = None;
        self.deferred_terminal_since = None;
        self.last_editable_fg_hwnd = 0;
        self.last_editable_key = None;
        self.last_editable_bounds = None;
        self.last_editable_status = None;
        self.blurred_in_same_fg_at = None;
    }

    pub fn is_active_editable(&self) -> bool {
        (self.active_editable && !self.active_password) || self.active_fullscreen_mouse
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
        cursor_pos: Option<(i32, i32)>,
    ) -> StateAction {
        self.on_snapshot_at(snap, cfg, last_mouse_click, cursor_pos, Instant::now())
    }

    pub fn on_snapshot_at(
        &mut self,
        snap: ProbeSnapshot,
        cfg: &AppConfig,
        last_mouse_click: Option<(i32, i32, Instant)>,
        cursor_pos: Option<(i32, i32)>,
        now: Instant,
    ) -> StateAction {
        if !cfg.enabled {
            self.reset();
            return StateAction::HideImmediate;
        }

        if snap.trigger == TriggerKind::Preview {
            return Self::handle_preview(&snap, cfg, last_mouse_click, cursor_pos);
        }

        if cfg.is_process_blacklisted(&snap.process_name) {
            let was_showing = self.is_active_editable();
            self.reset();
            return if was_showing {
                StateAction::FadeOutNormal
            } else {
                StateAction::None
            };
        }

        if snap.is_fullscreen
            && cfg.anchor_target.allows_mouse_fallback()
            && cursor_pos.is_some()
            && snap.focus_hwnd != 0
        {
            return self.handle_fullscreen_mouse(&snap, cfg, cursor_pos);
        }

        if !snap.is_editable || snap.focus_hwnd == 0 {
            return self.handle_non_editable(&snap, cfg, cursor_pos, now);
        }

        self.active_fullscreen_mouse = false;
        self.last_non_editable_status = Some((snap.fg_hwnd, snap.status));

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
            return self.handle_caret_follow(&snap);
        }

        let new_key = (snap.focus_hwnd, snap.element_hash);
        let mut focus_entered = !self.active_editable || self.active_focus_key != Some(new_key);
        let mut mode_switched =
            self.active_editable && !focus_entered && self.last_status != Some(snap.status);

        // Defer popping up to 550ms on cold-starting terminals until the shell prompt renders
        // (skipped when anchoring directly to the live mouse cursor).
        if focus_entered
            && cfg.show_on_focus
            && snap.terminal_awaiting_prompt
            && !(cfg.anchor_target.always_mouse() && cursor_pos.is_some())
        {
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

        if focus_entered {
            self.apply_repeat_focus_suppression(
                &snap,
                new_key,
                cfg,
                last_mouse_click,
                now,
                &mut focus_entered,
                &mut mode_switched,
            );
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

        let resolved_caret = snap
            .caret_rect
            .filter(|r| r.is_valid())
            .or(if !focus_entered { self.last_caret } else { None });

        if focus_entered || resolved_caret.is_some() {
            self.last_caret = resolved_caret;
        }

        let should_show = (focus_entered && cfg.show_on_focus)
            || (mode_switched && cfg.show_on_mode_change);

        if should_show {
            if cfg.anchor_target.always_mouse() {
                if let Some((mx, my)) = cursor_pos {
                    return StateAction::ShowBadge {
                        status: snap.status,
                        rect: mouse_anchor_rect(mx, my),
                        anchor_mode: BadgeAnchorMode::Mouse,
                        full_monitor_clamp: snap.is_fullscreen,
                    };
                }
                if let Some(rect) = resolved_caret {
                    return StateAction::ShowBadge {
                        status: snap.status,
                        rect,
                        anchor_mode: BadgeAnchorMode::Caret,
                        full_monitor_clamp: snap.is_fullscreen,
                    };
                }
            } else if let Some(rect) = resolved_caret {
                return StateAction::ShowBadge {
                    status: snap.status,
                    rect,
                    anchor_mode: BadgeAnchorMode::Caret,
                    full_monitor_clamp: snap.is_fullscreen,
                };
            } else if cfg.anchor_target.allows_mouse_fallback()
                && let Some((mx, my)) = cursor_pos
            {
                return StateAction::ShowBadge {
                    status: snap.status,
                    rect: mouse_anchor_rect(mx, my),
                    anchor_mode: BadgeAnchorMode::Mouse,
                    full_monitor_clamp: snap.is_fullscreen,
                };
            }
        }

        let has_mouse_anchor = cfg.anchor_target.allows_mouse_fallback() && cursor_pos.is_some();
        if focus_entered
            && was_showing
            && (!should_show || (resolved_caret.is_none() && !has_mouse_anchor))
        {
            return StateAction::FadeOutNormal;
        }

        StateAction::None
    }

    fn handle_preview(
        snap: &ProbeSnapshot,
        cfg: &AppConfig,
        last_mouse_click: Option<(i32, i32, Instant)>,
        cursor_pos: Option<(i32, i32)>,
    ) -> StateAction {
        let (rect, anchor_mode) = if cfg.anchor_target.always_mouse()
            && let Some((mx, my)) = cursor_pos
        {
            (mouse_anchor_rect(mx, my), BadgeAnchorMode::Mouse)
        } else if let Some(r) = snap.caret_rect.filter(|r| r.is_valid()) {
            (r, BadgeAnchorMode::Caret)
        } else if let Some((mx, my)) = cursor_pos {
            (mouse_anchor_rect(mx, my), BadgeAnchorMode::Mouse)
        } else if let Some((mx, my, _)) = last_mouse_click {
            (mouse_anchor_rect(mx, my), BadgeAnchorMode::Mouse)
        } else {
            (
                ScreenRect {
                    left: 500,
                    top: 400,
                    right: 502,
                    bottom: 420,
                },
                BadgeAnchorMode::Caret,
            )
        };
        StateAction::ShowBadge {
            status: snap.status,
            rect,
            anchor_mode,
            full_monitor_clamp: snap.is_fullscreen,
        }
    }

    fn handle_fullscreen_mouse(
        &mut self,
        snap: &ProbeSnapshot,
        cfg: &AppConfig,
        cursor_pos: Option<(i32, i32)>,
    ) -> StateAction {
        if cfg.ignore_password && snap.is_password {
            let was_showing = self.is_active_editable();
            self.active_editable = true;
            self.active_password = true;
            self.active_fullscreen_mouse = false;
            self.last_status = Some(snap.status);
            self.last_caret = None;
            return if was_showing {
                StateAction::FadeOutNormal
            } else {
                StateAction::None
            };
        }

        if snap.trigger == TriggerKind::CaretFollow {
            return StateAction::None;
        }

        self.deferred_terminal_since = None;
        let fs_key = (snap.fg_hwnd, 0u64);
        let focus_entered = !self.active_fullscreen_mouse || self.active_focus_key != Some(fs_key);
        let mode_switched =
            self.active_fullscreen_mouse && !focus_entered && self.last_status != Some(snap.status);

        self.active_focus_key = Some(fs_key);
        self.active_editable = false;
        self.active_password = false;
        self.active_fullscreen_mouse = true;
        self.last_status = Some(snap.status);
        self.last_caret = None;
        self.last_non_editable_status = Some((snap.fg_hwnd, snap.status));

        let should_show = (focus_entered && cfg.show_on_focus)
            || (mode_switched && cfg.show_on_mode_change);
        if should_show && let Some((mx, my)) = cursor_pos {
            return StateAction::ShowBadge {
                status: snap.status,
                rect: mouse_anchor_rect(mx, my),
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: true,
            };
        }
        StateAction::None
    }

    fn handle_non_editable(
        &mut self,
        snap: &ProbeSnapshot,
        cfg: &AppConfig,
        cursor_pos: Option<(i32, i32)>,
        now: Instant,
    ) -> StateAction {
        self.deferred_terminal_since = None;
        let was_showing = self.is_active_editable();
        self.active_fullscreen_mouse = false;

        if snap.fg_hwnd != 0 && snap.fg_hwnd == self.last_editable_fg_hwnd {
            if self.active_editable {
                self.blurred_in_same_fg_at = Some(now);
            }
        } else {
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

        if cfg.anchor_target.allows_mouse_fallback() && snap.focus_hwnd != 0 {
            let prev_status = self
                .last_non_editable_status
                .filter(|(h, _)| *h == snap.fg_hwnd)
                .map(|(_, s)| s);
            self.last_non_editable_status = Some((snap.fg_hwnd, snap.status));

            if snap.trigger == TriggerKind::ModeProbe
                && cfg.show_on_mode_change
                && prev_status.is_some_and(|prev| prev != snap.status)
                && let Some((mx, my)) = cursor_pos
            {
                return StateAction::ShowBadge {
                    status: snap.status,
                    rect: mouse_anchor_rect(mx, my),
                    anchor_mode: BadgeAnchorMode::Mouse,
                    full_monitor_clamp: snap.is_fullscreen,
                };
            }
        } else {
            self.last_non_editable_status = None;
        }

        if was_showing {
            StateAction::HideImmediate
        } else {
            StateAction::None
        }
    }

    fn handle_caret_follow(&mut self, snap: &ProbeSnapshot) -> StateAction {
        // Reject stale in-flight CaretFollow snapshots belonging to a different HWND.
        let same_focus_hwnd = self
            .active_focus_key
            .is_some_and(|(h, _)| h == snap.focus_hwnd);
        if self.active_editable
            && !self.active_password
            && same_focus_hwnd
            && let Some(rect) = snap.caret_rect.filter(|r| r.is_valid())
        {
            let moved = self
                .last_caret
                .map(|old| {
                    (i64::from(rect.left) - i64::from(old.left)).abs() >= 3
                        || (i64::from(rect.top) - i64::from(old.top)).abs() >= 3
                })
                .unwrap_or(true);
            if moved {
                self.last_caret = Some(rect);
                return StateAction::RelocateBadge {
                    rect,
                    full_monitor_clamp: snap.is_fullscreen,
                };
            }
        }
        StateAction::None
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_repeat_focus_suppression(
        &self,
        snap: &ProbeSnapshot,
        new_key: (isize, u64),
        cfg: &AppConfig,
        last_mouse_click: Option<(i32, i32, Instant)>,
        now: Instant,
        focus_entered: &mut bool,
        mode_switched: &mut bool,
    ) {
        if !cfg.ignore_repeat_same_input
            || snap.fg_hwnd == 0
            || snap.fg_hwnd != self.last_editable_fg_hwnd
        {
            return;
        }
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
                *focus_entered = false;
                *mode_switched = true;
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
                            (i64::from(my) - i64::from(cr.top)).abs() > 80
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);

                if transient_bounce || outside_click_redirect {
                    *focus_entered = false;
                }
            }
        }
    }
}

fn bounds_nearly_equal(a: ScreenRect, b: ScreenRect, tol: i32) -> bool {
    let t = i64::from(tol);
    (i64::from(a.left) - i64::from(b.left)).abs() <= t
        && (i64::from(a.top) - i64::from(b.top)).abs() <= t
        && (i64::from(a.right) - i64::from(b.right)).abs() <= t
        && (i64::from(a.bottom) - i64::from(b.bottom)).abs() <= t
}

fn point_in_rect_padded(x: i32, y: i32, r: ScreenRect, pad: i32) -> bool {
    let p = i64::from(pad);
    let xi = i64::from(x);
    let yi = i64::from(y);
    xi >= i64::from(r.left) - p
        && xi <= i64::from(r.right) + p
        && yi >= i64::from(r.top) - p
        && yi <= i64::from(r.bottom) + p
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
            is_fullscreen: false,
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

        let a1 = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None);
        assert!(matches!(
            a1,
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                anchor_mode: BadgeAnchorMode::Caret,
                ..
            }
        ));

        // Duplicate focus event in same control with same status -> no spam
        let a2 = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None);
        assert!(matches!(a2, StateAction::None));

        // Switching to a different <input> inside the same HWND (different hash & different bounds) -> pops!
        let mut second_box = editable_snap(101, 2, InputStatus::ChineseNative);
        second_box.element_bounds = Some(ScreenRect {
            left: 280,
            top: 100,
            right: 900,
            bottom: 140,
        });
        let a3 = sm.on_snapshot(second_box, &cfg, None, None);
        assert!(matches!(
            a3,
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                anchor_mode: BadgeAnchorMode::Caret,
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
            None,
            t0,
        );
        assert!(matches!(a1, StateAction::ShowBadge { .. }));

        // 2. Clicking blank area in same fg_hwnd (5000) blurs -> hides immediately
        let mut blank = editable_snap(101, 999, InputStatus::ChineseNative);
        blank.is_editable = false;
        let a2 = sm.on_snapshot_at(
            blank.clone(),
            &cfg,
            Some((450, 250, t0 + Duration::from_millis(500))),
            None,
            t0 + Duration::from_millis(510),
        );
        assert!(matches!(a2, StateAction::HideImmediate));

        // 3. 45ms later app JS calls chatInput.focus() -> suppressed!
        let a3 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            Some((450, 250, t0 + Duration::from_millis(500))),
            None,
            t0 + Duration::from_millis(555),
        );
        assert!(matches!(a3, StateAction::None));

        // 4. Even 10 seconds later after sitting unfocused in the same window, clicking blank space (y=250, outside y=785..840)
        // that programmatically redirects focus to chatInput is ALSO suppressed!
        let t_blur = t0 + Duration::from_secs(2);
        let _ = sm.on_snapshot_at(blank, &cfg, None, None, t_blur);
        let t_blank_click = t0 + Duration::from_secs(12);
        let a4 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            Some((450, 250, t_blank_click)),
            None,
            t_blank_click + Duration::from_millis(40),
        );
        assert!(matches!(a4, StateAction::None));

        // 5. Switching to ANOTHER foreground window (fg_hwnd=6000) and coming back DOES pop!
        let mut other_win = editable_snap(202, 0, InputStatus::ChineseNative);
        other_win.fg_hwnd = 6000;
        other_win.is_editable = false;
        let _ = sm.on_snapshot_at(other_win, &cfg, None, None, t0 + Duration::from_secs(15));
        let a5 = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            None,
            None,
            t0 + Duration::from_secs(16),
        );
        assert!(matches!(a5, StateAction::ShowBadge { .. }));
    }

    #[test]
    fn pops_on_mode_switch_within_focused_editor() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();

        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None);
        let mut probe = editable_snap(101, 1, InputStatus::ChineseAscii);
        probe.trigger = TriggerKind::ModeProbe;

        let act = sm.on_snapshot(probe, &cfg, None, None);
        assert!(matches!(
            act,
            StateAction::ShowBadge {
                status: InputStatus::ChineseAscii,
                anchor_mode: BadgeAnchorMode::Caret,
                ..
            }
        ));
    }

    #[test]
    fn fades_out_smoothly_on_blur_password_and_typing() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();

        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::JapaneseHiragana), &cfg, None, None);
        assert!(matches!(sm.on_typing_key(&cfg), StateAction::FadeOutFast));

        // Password box fades out active badge smoothly instead of abrupt flash
        let mut pwd = editable_snap(101, 9, InputStatus::EnglishLayout);
        pwd.is_password = true;
        assert!(matches!(
            sm.on_snapshot(pwd, &cfg, None, None),
            StateAction::FadeOutNormal
        ));

        // Leaving editable control to another window / page closes badge immediately
        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None);
        let mut non_edit = editable_snap(102, 0, InputStatus::EnglishLayout);
        non_edit.fg_hwnd = 9999;
        non_edit.is_editable = false;
        assert!(matches!(
            sm.on_snapshot(non_edit, &cfg, None, None),
            StateAction::HideImmediate
        ));
    }

    #[test]
    fn active_window_vanished_clears_focus_and_caret_follow_non_editable_hides_immediately() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();

        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None);
        assert!(sm.is_active_editable());

        // CaretFollow detecting input disappearance closes badge immediately.
        let mut gone = editable_snap(101, 999, InputStatus::ChineseNative);
        gone.trigger = TriggerKind::CaretFollow;
        gone.is_editable = false;
        gone.caret_rect = None;
        assert!(matches!(
            sm.on_snapshot(gone, &cfg, None, None),
            StateAction::HideImmediate
        ));
        assert!(!sm.is_active_editable());

        // Window vanished event clears suppression state so re-opening the same window pops again.
        let _ = sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None);
        sm.on_active_window_vanished();
        assert!(!sm.is_active_editable());
        assert!(matches!(
            sm.on_snapshot(editable_snap(101, 1, InputStatus::ChineseNative), &cfg, None, None),
            StateAction::ShowBadge { .. }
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
            sm.on_snapshot_at(cold_term.clone(), &cfg, None, None, t0),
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
        match sm.on_snapshot_at(follow, &cfg, None, None, t0 + Duration::from_millis(400)) {
            StateAction::RelocateBadge {
                rect,
                full_monitor_clamp: false,
            } => assert_eq!(rect.left, 340),
            other => panic!("expected RelocateBadge, got {other:?}"),
        }
    }

    #[test]
    fn hides_instead_of_falling_back_to_mouse_click_when_caret_unavailable() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();
        let click = Some((900, 460, t0));
        let cursor = Some((900, 460));

        // 1. Entering a window with no caret rect does NOT fall back to mouse when switch is OFF
        let mut no_caret = editable_snap(888, 7, InputStatus::ChineseNative);
        no_caret.caret_rect = None;
        assert!(matches!(
            sm.on_snapshot_at(no_caret.clone(), &cfg, click, cursor, t0 + Duration::from_millis(20)),
            StateAction::None
        ));

        // 2. Mode switch in that same no-caret window also does NOT show at mouse
        let mut mode_change = no_caret.clone();
        mode_change.trigger = TriggerKind::ModeProbe;
        mode_change.status = InputStatus::ChineseAscii;
        assert!(matches!(
            sm.on_snapshot_at(mode_change, &cfg, click, cursor, t0 + Duration::from_millis(200)),
            StateAction::None
        ));

        // 3. Switching from a valid caret editor to a no-caret editor clears stale caret and fades out old badge
        let _ = sm.on_snapshot_at(
            editable_snap(101, 1, InputStatus::ChineseNative),
            &cfg,
            None,
            cursor,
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
                cursor,
                t0 + Duration::from_secs(2)
            ),
            StateAction::FadeOutNormal
        ));
        // Subsequent mode switch must NOT reuse Notepad's stale caret from step 3
        no_caret_other.trigger = TriggerKind::ModeProbe;
        no_caret_other.status = InputStatus::ChineseAscii;
        assert!(matches!(
            sm.on_snapshot_at(no_caret_other, &cfg, click, cursor, t0 + Duration::from_secs(3)),
            StateAction::None
        ));
    }

    #[test]
    fn falls_back_to_mouse_when_switch_enabled_and_caret_unavailable() {
        let cfg = AppConfig {
            anchor_target: crate::config::AnchorTarget::CaretOrMouse,
            ..AppConfig::default()
        };
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();
        let cursor = Some((640, 360));

        // 1. Editable control with NO caret falls back to mouse position on focus & mode switch
        let mut no_caret = editable_snap(888, 7, InputStatus::ChineseNative);
        no_caret.caret_rect = None;
        match sm.on_snapshot_at(no_caret.clone(), &cfg, None, cursor, t0) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                rect,
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: false,
            } => assert_eq!(rect, mouse_anchor_rect(640, 360)),
            other => panic!("expected mouse fallback ShowBadge, got {other:?}"),
        }

        // 2. Non-editable custom window (e.g. windowed game/Java): FocusChanged does NOT spam,
        //    but ModeProbe with genuine IME status change pops at live mouse position!
        let mut custom_win = editable_snap(999, 0, InputStatus::ChineseNative);
        custom_win.fg_hwnd = 9990;
        custom_win.is_editable = false;
        custom_win.caret_rect = None;
        assert!(matches!(
            sm.on_snapshot_at(custom_win.clone(), &cfg, None, cursor, t0 + Duration::from_secs(1)),
            StateAction::HideImmediate
        ));

        // No-op ModeProbe (status unchanged) does NOT spam
        let mut noop_probe = custom_win.clone();
        noop_probe.trigger = TriggerKind::ModeProbe;
        assert!(matches!(
            sm.on_snapshot_at(noop_probe, &cfg, None, cursor, t0 + Duration::from_secs(2)),
            StateAction::None
        ));

        // Actual mode switch CN -> EN pops at live mouse position
        let mut mode_probe = custom_win;
        mode_probe.trigger = TriggerKind::ModeProbe;
        mode_probe.status = InputStatus::ChineseAscii;
        match sm.on_snapshot_at(mode_probe, &cfg, None, Some((700, 420)), t0 + Duration::from_secs(3)) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseAscii,
                rect,
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: false,
            } => assert_eq!(rect, mouse_anchor_rect(700, 420)),
            other => panic!("expected mouse ShowBadge on non-editable ModeProbe, got {other:?}"),
        }
    }

    #[test]
    fn fullscreen_without_auto_pause_anchors_and_tracks_at_mouse_when_fallback_enabled() {
        let cfg = AppConfig {
            pause_on_fullscreen: false,
            anchor_target: crate::config::AnchorTarget::CaretOrMouse,
            ..AppConfig::default()
        };
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        let mut fs_snap = editable_snap(1234, 0, InputStatus::ChineseNative);
        fs_snap.fg_hwnd = 1234;
        fs_snap.is_editable = false;
        fs_snap.is_fullscreen = true;
        fs_snap.caret_rect = None;

        // Entering fullscreen app pops at mouse with full_monitor_clamp = true
        match sm.on_snapshot_at(fs_snap.clone(), &cfg, None, Some((1000, 500)), t0) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                rect,
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: true,
            } => assert_eq!(rect, mouse_anchor_rect(1000, 500)),
            other => panic!("expected fullscreen mouse ShowBadge, got {other:?}"),
        }

        // Duplicate FocusChanged inside same fullscreen window does not spam
        assert!(matches!(
            sm.on_snapshot_at(fs_snap.clone(), &cfg, None, Some((1010, 500)), t0 + Duration::from_millis(100)),
            StateAction::None
        ));

        // Switching IME mode inside fullscreen pops at updated mouse coordinates
        let mut fs_mode = fs_snap.clone();
        fs_mode.trigger = TriggerKind::ModeProbe;
        fs_mode.status = InputStatus::ChineseAscii;
        match sm.on_snapshot_at(fs_mode, &cfg, None, Some((1200, 800)), t0 + Duration::from_secs(1)) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseAscii,
                rect,
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: true,
            } => assert_eq!(rect, mouse_anchor_rect(1200, 800)),
            other => panic!("expected fullscreen mode-switch mouse ShowBadge, got {other:?}"),
        }

        // When touch suppresses the mouse cursor (`cursor_pos == None`), fullscreen mouse fallback
        // pauses automatically (fades out previously shown fullscreen mouse badge) instead of
        // popping at an invisible cursor.
        let mut fs_touch = fs_snap;
        fs_touch.trigger = TriggerKind::ModeProbe;
        fs_touch.status = InputStatus::ChineseNative;
        assert!(matches!(
            sm.on_snapshot_at(fs_touch, &cfg, None, None, t0 + Duration::from_secs(2)),
            StateAction::HideImmediate
        ));
    }

    #[test]
    fn touch_suppressed_cursor_pauses_mouse_fallback_but_keeps_real_caret_working() {
        let cfg = AppConfig {
            anchor_target: crate::config::AnchorTarget::CaretOrMouse,
            ..AppConfig::default()
        };
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        // 1. Editable control with NO caret + cursor suppressed by touch (`cursor_pos == None`):
        //    mouse fallback is automatically paused.
        let mut no_caret = editable_snap(501, 1, InputStatus::ChineseNative);
        no_caret.caret_rect = None;
        assert!(matches!(
            sm.on_snapshot_at(no_caret, &cfg, None, None, t0),
            StateAction::None
        ));

        // 2. Editable control WITH a real caret + cursor suppressed by touch (`cursor_pos == None`):
        //    still shows normally at the text caret!
        let with_caret = editable_snap(502, 2, InputStatus::ChineseNative);
        assert!(matches!(
            sm.on_snapshot_at(with_caret, &cfg, None, None, t0 + Duration::from_secs(1)),
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                anchor_mode: BadgeAnchorMode::Caret,
                ..
            }
        ));

        // 3. Moving from a shown real-caret control into a caret-less control while touch still
        //    suppresses the mouse cursor (`cursor_pos == None`) must fade out the old badge
        //    instead of leaving it stuck at the previous control!
        let mut next_no_caret = editable_snap(503, 3, InputStatus::ChineseNative);
        next_no_caret.caret_rect = None;
        assert!(matches!(
            sm.on_snapshot_at(
                next_no_caret,
                &cfg,
                None,
                None,
                t0 + Duration::from_secs(2)
            ),
            StateAction::FadeOutNormal
        ));
    }

    #[test]
    fn stable_runtime_id_prevents_repop_when_moving_caret_in_repositioned_textarea() {
        let cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        // 1. Initial click into a code editor whose hidden <textarea> moves on every click,
        //    but retains the same stable UIA RuntimeId hash.
        let mut click_line_10 = editable_snap(900, 0xCAFE_BABE, InputStatus::EnglishLayout);
        click_line_10.element_bounds = Some(ScreenRect {
            left: 200,
            top: 200,
            right: 220,
            bottom: 220,
        });
        click_line_10.caret_rect = Some(ScreenRect {
            left: 200,
            top: 200,
            right: 202,
            bottom: 220,
        });
        assert!(matches!(
            sm.on_snapshot_at(click_line_10, &cfg, None, None, t0),
            StateAction::ShowBadge {
                status: InputStatus::EnglishLayout,
                ..
            }
        ));

        // 2. Clicking another line moves both element_bounds and caret_rect, while keeping the
        //    same (focus_hwnd, element_hash): must NOT re-pop on click, yet must silently refresh
        //    last_caret so a subsequent mode toggle pops at the new line.
        let line_76_caret = ScreenRect {
            left: 420,
            top: 680,
            right: 422,
            bottom: 700,
        };
        let mut click_line_76 = editable_snap(900, 0xCAFE_BABE, InputStatus::EnglishLayout);
        click_line_76.element_bounds = Some(ScreenRect {
            left: 420,
            top: 680,
            right: 440,
            bottom: 700,
        });
        click_line_76.caret_rect = Some(line_76_caret);
        assert!(matches!(
            sm.on_snapshot_at(click_line_76, &cfg, None, None, t0 + Duration::from_secs(2)),
            StateAction::None
        ));

        // 3. Switching IME mode right after clicking line 76 pops at line 76's caret.
        let mut mode_toggle = editable_snap(900, 0xCAFE_BABE, InputStatus::ChineseNative);
        mode_toggle.trigger = TriggerKind::ModeProbe;
        mode_toggle.caret_rect = None;
        match sm.on_snapshot_at(mode_toggle, &cfg, None, None, t0 + Duration::from_secs(3)) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                rect,
                anchor_mode: BadgeAnchorMode::Caret,
                ..
            } => assert_eq!(rect, line_76_caret),
            other => panic!("expected ShowBadge at refreshed line 76 caret, got {other:?}"),
        }

        // 4. Focusing a different input in the same window (e.g. Find box, different RuntimeId)
        //    still pops normally.
        let find_box = editable_snap(900, 0xDEAD_BEEF, InputStatus::ChineseNative);
        assert!(matches!(
            sm.on_snapshot_at(find_box, &cfg, None, None, t0 + Duration::from_secs(4)),
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                ..
            }
        ));
    }

    #[test]
    fn caret_follow_rejects_wrong_hwnd_preserves_fullscreen_clamp_and_fades_when_show_on_focus_off()
    {
        let mut cfg = AppConfig::default();
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        let mut fs_edit = editable_snap(300, 1, InputStatus::ChineseNative);
        fs_edit.is_fullscreen = true;
        assert!(matches!(
            sm.on_snapshot_at(fs_edit.clone(), &cfg, None, None, t0),
            StateAction::ShowBadge {
                full_monitor_clamp: true,
                ..
            }
        ));

        // Stale CaretFollow from a different focus_hwnd must be ignored
        let mut stale_follow = fs_edit.clone();
        stale_follow.trigger = TriggerKind::CaretFollow;
        stale_follow.focus_hwnd = 999;
        stale_follow.caret_rect = Some(ScreenRect {
            left: 500,
            top: 500,
            right: 502,
            bottom: 520,
        });
        assert!(matches!(
            sm.on_snapshot_at(stale_follow, &cfg, None, None, t0 + Duration::from_millis(50)),
            StateAction::None
        ));

        // Valid CaretFollow on fullscreen editor carries `full_monitor_clamp: true`
        let mut valid_follow = fs_edit;
        valid_follow.trigger = TriggerKind::CaretFollow;
        valid_follow.caret_rect = Some(ScreenRect {
            left: 360,
            top: 800,
            right: 362,
            bottom: 820,
        });
        assert!(matches!(
            sm.on_snapshot_at(valid_follow, &cfg, None, None, t0 + Duration::from_millis(100)),
            StateAction::RelocateBadge {
                full_monitor_clamp: true,
                ..
            }
        ));

        // With `show_on_focus = false`, switching to a different editable box fades out the old badge
        cfg.show_on_focus = false;
        let next_box = editable_snap(400, 2, InputStatus::ChineseNative);
        assert!(matches!(
            sm.on_snapshot_at(next_box, &cfg, None, None, t0 + Duration::from_millis(200)),
            StateAction::FadeOutNormal
        ));
    }

    #[test]
    fn always_mouse_mode_anchors_to_cursor_even_when_real_caret_exists() {
        let cfg = AppConfig {
            anchor_target: crate::config::AnchorTarget::AlwaysMouse,
            ..AppConfig::default()
        };
        let mut sm = Win8StateMachine::new();
        let t0 = Instant::now();

        // 1. Editable box WITH a valid text caret still anchors to mouse cursor in AlwaysMouse mode.
        let edit = editable_snap(101, 1, InputStatus::ChineseNative);
        match sm.on_snapshot_at(edit.clone(), &cfg, None, Some((820, 440)), t0) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseNative,
                rect,
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: false,
            } => assert_eq!(rect, mouse_anchor_rect(820, 440)),
            other => panic!("expected AlwaysMouse ShowBadge, got {other:?}"),
        }

        // 2. Mode switch within the same editor updates at the latest mouse cursor position.
        let mut mode = edit;
        mode.trigger = TriggerKind::ModeProbe;
        mode.status = InputStatus::ChineseAscii;
        match sm.on_snapshot_at(
            mode,
            &cfg,
            None,
            Some((910, 520)),
            t0 + Duration::from_millis(200),
        ) {
            StateAction::ShowBadge {
                status: InputStatus::ChineseAscii,
                rect,
                anchor_mode: BadgeAnchorMode::Mouse,
                full_monitor_clamp: false,
            } => assert_eq!(rect, mouse_anchor_rect(910, 520)),
            other => panic!("expected AlwaysMouse mode-switch ShowBadge, got {other:?}"),
        }

        // 3. When touch suppresses the mouse cursor (`cursor_pos == None`), fall back to real caret.
        let edit_touch = editable_snap(102, 2, InputStatus::EnglishLayout);
        assert!(matches!(
            sm.on_snapshot_at(edit_touch, &cfg, None, None, t0 + Duration::from_secs(1)),
            StateAction::ShowBadge {
                status: InputStatus::EnglishLayout,
                anchor_mode: BadgeAnchorMode::Caret,
                ..
            }
        ));
    }
}
