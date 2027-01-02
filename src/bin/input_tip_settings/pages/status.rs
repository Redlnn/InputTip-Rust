use crate::widgets::{ConfigStore, cls, rgb_col, section_card, switch_setting_row};
use input_tip::config::{
    DaemonRuntimeState, notify_daemon_exit, query_daemon_runtime_state, spawn_daemon_subprocess,
};
use nsh_core::{element::desktop, prelude::*};
use nsh_shadcn::{self as ui, IconName};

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
                dot_rgb: [217, 119, 6],
                label: SharedString::from("后台未运行"),
                detail: SharedString::from(
                    "托盘守护进程当前未启动，点击下方按钮可立即启动后台服务。",
                ),
            },
            DaemonRuntimeState::Paused => Self {
                state,
                dot_rgb: [148, 163, 184],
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
                dot_rgb: [34, 197, 94],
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
) -> AnyElement {
    let cfg_sig = store.cfg;
    let is_running_daemon = computed(move || daemon_status.with(|s| s.is_daemon_running()));
    let is_auto_paused = computed(move || daemon_status.with(|s| s.is_auto_paused()));

    let status_banner = view()
        .flex_row()
        .items_center()
        .gap_3()
        .p_4()
        .rounded_lg()
        .app_class(cls("border border-border bg-muted/40"))
        .child(
            view()
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(6.0))
                .bg(move || rgb_col(daemon_status.with(|s| s.dot_rgb))),
        )
        .child(
            view()
                .flex_col()
                .gap_1()
                .flex_1()
                .child(
                    text(move || daemon_status.with(|s| s.label.clone()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .app_class(cls("text-sm text-foreground")),
                )
                .child(
                    text(move || daemon_status.with(|s| s.detail.clone()))
                        .app_class(cls("text-xs text-muted-foreground")),
                ),
        );

    let action_row = dynamic(move || {
        if is_running_daemon.get() {
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(
                    ui::button("启用提示")
                        .sm()
                        .icon(IconName::CircleCheck)
                        .disabled(move || is_auto_paused.get() || cfg_sig.with(|c| c.enabled))
                        .on_press(move || {
                            store.commit(|c| c.enabled = true);
                            daemon_status
                                .set(DaemonStatusInfo::from_runtime(DaemonRuntimeState::Running));
                        }),
                )
                .child(
                    ui::button("暂停提示")
                        .outline()
                        .sm()
                        .icon(IconName::EyeOff)
                        .disabled(move || is_auto_paused.get() || cfg_sig.with(|c| !c.enabled))
                        .on_press(move || {
                            store.commit(|c| c.enabled = false);
                            daemon_status
                                .set(DaemonStatusInfo::from_runtime(DaemonRuntimeState::Paused));
                        }),
                )
                .child(
                    ui::button("退出程序")
                        .destructive()
                        .sm()
                        .icon(IconName::LogOut)
                        .on_press(|| {
                            notify_daemon_exit();
                            desktop::quit();
                        }),
                )
                .into_element()
        } else {
            view()
                .flex_row()
                .flex_wrap()
                .gap_2()
                .child(
                    ui::button("启动后台服务")
                        .sm()
                        .icon(IconName::CircleCheck)
                        .on_press(spawn_daemon_subprocess),
                )
                .child(
                    ui::button("退出设置")
                        .destructive()
                        .sm()
                        .icon(IconName::LogOut)
                        .on_press(desktop::quit),
                )
                .into_element()
        }
    });

    view()
        .flex_col()
        .gap_5()
        .child(section_card(
            "服务控制",
            Some("此处与托盘右键菜单的启用/暂停双向同步；游戏触发自动暂停期间将锁定状态切换，关闭游戏后自动恢复。"),
            None,
            view().flex_col().gap_4().child(status_banner).child(action_row).into_element(),
        ))
        .child(section_card(
            "启动项",
            None,
            None,
            switch_setting_row(
                "开机自动启动",
                Some("随 Windows 登录自动在系统托盘启动 InputTip 后台服务"),
                move || cfg_sig.with(|c| c.launch_at_startup),
                move |v| store.commit_with_autostart(|c| c.launch_at_startup = v),
            ),
        ))
        .into_element()
}
