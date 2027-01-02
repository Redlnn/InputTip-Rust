use crate::widgets::{
    ConfirmDialogKind, ConfigStore, FluentButtonStyle, ICON_PAUSE_CIRCLE_SVG, ICON_POWER_SVG, cls,
    fluent_button, fluent_card, fluent_lucide_icon, fluent_section, page_title, rgb_col, svg_icon,
    switch_setting_card,
};
use ime_cue::config::{
    DaemonRuntimeState, query_daemon_runtime_state, spawn_daemon_subprocess,
};
use nsh_core::{element::desktop, prelude::*};
use nsh_shadcn::IconName;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DaemonStatusInfo {
    pub(crate) state: DaemonRuntimeState,
    pub(crate) dot_rgb: [u8; 3],
    pub(crate) label: SharedString,
    pub(crate) detail: SharedString,
}

impl DaemonStatusInfo {
    pub(crate) fn from_runtime(state: DaemonRuntimeState) -> Self {
        match &state {
            DaemonRuntimeState::NotRunning => Self {
                state,
                dot_rgb: [245, 158, 11],
                label: SharedString::from("后台未运行"),
                detail: SharedString::from(
                    "托盘守护进程当前未启动，点击下方按钮可立即启动后台服务。",
                ),
            },
            DaemonRuntimeState::Paused => Self {
                state,
                dot_rgb: [245, 158, 11],
                label: SharedString::from("已手动暂停"),
                detail: SharedString::from(
                    "已卸载所有监听钩子并隐藏浮窗；点击“启用提示”或从托盘菜单即可恢复。",
                ),
            },
            DaemonRuntimeState::AutoPaused(ac) => Self {
                dot_rgb: [245, 158, 11],
                label: SharedString::from(format!("自动暂停中 ({ac})")),
                detail: SharedString::from(format!(
                    "检测到反作弊 {ac} 正在运行，已自动卸载全部监听钩子；关闭游戏后将自动恢复。"
                )),
                state,
            },
            DaemonRuntimeState::Running => Self {
                state,
                dot_rgb: [16, 185, 129],
                label: SharedString::from("运行中"),
                detail: SharedString::from(
                    "后台服务正在监听输入法状态，并将在可编辑输入框光标旁弹出提示。",
                ),
            },
        }
    }

    pub(crate) fn is_daemon_running(&self) -> bool {
        !matches!(self.state, DaemonRuntimeState::NotRunning)
    }

    pub(crate) fn is_auto_paused(&self) -> bool {
        matches!(self.state, DaemonRuntimeState::AutoPaused(_))
    }
}

pub(crate) fn query_daemon_status() -> DaemonStatusInfo {
    DaemonStatusInfo::from_runtime(query_daemon_runtime_state())
}

pub(crate) fn build_status_page(
    store: ConfigStore,
    daemon_status: Signal<DaemonStatusInfo>,
    confirm_dialog: Signal<Option<ConfirmDialogKind>>,
) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_running_daemon = computed(move || daemon_status.with(|s| s.is_daemon_running()));
    let is_auto_paused = computed(move || daemon_status.with(|s| s.is_auto_paused()));

    let hero_header = view()
        .flex_row()
        .items_start()
        .gap_3p5()
        .pb_4()
        .app_class(cls("border-b border-border"))
        .child(
            view()
                .w(px(12.0))
                .h(px(12.0))
                .mt_1p5()
                .rounded_full()
                .app_class(cls("shrink-0"))
                .bg(move || rgb_col(daemon_status.with(|s| s.dot_rgb))),
        )
        .child(
            view()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_w_0()
                .child(
                    text(move || daemon_status.with(|s| s.label.clone()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-[15px] text-foreground")),
                )
                .child(
                    text(move || daemon_status.with(|s| s.detail.clone()))
                        .app_class(cls("text-[13px] text-muted-foreground")),
                ),
        );

    let action_row = dynamic(move || {
        if is_running_daemon.get() {
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_2()
                .pt_4()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .child(fluent_button(
                            "启用提示",
                            Some(fluent_lucide_icon(IconName::CircleCheck, "")),
                            || FluentButtonStyle::Accent,
                            move || is_auto_paused.get() || cfg_sig.with(|c| c.enabled),
                            false,
                            move || {
                                if store.commit(|c| c.enabled = true) {
                                    daemon_status.set(DaemonStatusInfo::from_runtime(
                                        DaemonRuntimeState::Running,
                                    ));
                                }
                            },
                        ))
                        .child(fluent_button(
                            "暂停提示",
                            Some(svg_icon(ICON_PAUSE_CIRCLE_SVG, 16.0, "shrink-0")),
                            || FluentButtonStyle::Standard,
                            move || is_auto_paused.get() || cfg_sig.with(|c| !c.enabled),
                            false,
                            move || {
                                if store.commit(|c| c.enabled = false) {
                                    daemon_status.set(DaemonStatusInfo::from_runtime(
                                        DaemonRuntimeState::Paused,
                                    ));
                                }
                            },
                        )),
                )
                .child(fluent_button(
                    "退出程序",
                    Some(fluent_lucide_icon(IconName::LogOut, "")),
                    || FluentButtonStyle::DangerText,
                    || false,
                    false,
                    move || confirm_dialog.set(Some(ConfirmDialogKind::Exit)),
                ))
                .into_element()
        } else {
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_2()
                .pt_4()
                .child(fluent_button(
                    "启动后台服务",
                    Some(fluent_lucide_icon(IconName::CircleCheck, "")),
                    || FluentButtonStyle::Accent,
                    || false,
                    false,
                    spawn_daemon_subprocess,
                ))
                .child(fluent_button(
                    "退出设置",
                    Some(fluent_lucide_icon(IconName::LogOut, "")),
                    || FluentButtonStyle::DangerText,
                    || false,
                    false,
                    desktop::quit,
                ))
                .into_element()
        }
    });

    view()
        .flex_col()
        .gap_6()
        .child(page_title("状态"))
        .child(fluent_section(
            "服务控制",
            Some("游戏触发自动暂停期间将锁定状态切换，关闭游戏后恢复。"),
            None,
            fluent_card(
                "p-5",
                view()
                    .flex_col()
                    .child(hero_header)
                    .child(action_row)
                    .into_element(),
            ),
        ))
        .child(fluent_section(
            "启动项",
            None,
            None,
            switch_setting_card(
                Some(svg_icon(
                    ICON_POWER_SVG,
                    20.0,
                    "text-muted-foreground shrink-0",
                )),
                "开机自动启动",
                Some("随 Windows 登录自动在系统托盘启动 ImeCue 后台服务"),
                move || cfg_sig.with(|c| c.launch_at_startup),
                move |v| {
                    store.commit_with_autostart(|c| c.launch_at_startup = v);
                },
            ),
        ))
        .into_element()
}
