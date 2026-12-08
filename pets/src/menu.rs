//! 跨平台自绘紧凑右键菜单：只描述“有哪些项 + 当前选中态 + 命中几何”，
//! 视觉绘制在 canvas.rs，平台层只负责把菜单矩形并进输入区域。
//!
//! 删除 Win32 CreatePopupMenu / TrackPopupMenu 与 GTK/Qt 菜单后，Linux 与 Windows
//! 的菜单行为与视觉由同一份代码产出（宪法 #1 高质量发展）。

use crate::config::{PetConfig, PetLayer};
use crate::state::Pose;

/// 菜单外框宽度（逻辑像素）。
pub const MENU_WIDTH: f32 = 208.0;
/// 单项行高（逻辑像素）。
pub const MENU_ROW_H: f32 = 26.0;
/// 菜单内边距。
pub const MENU_PAD: f32 = 6.0;

/// 菜单项动作。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuAction {
    /// 打开主界面（qaqh --desktop 或自定义 shell_exe）。
    OpenDesktop,
    /// 刷新余额。
    RefreshBalance,
    /// 开关余额徽章。
    ToggleBalance,
    /// 锁定姿态。
    SetPose(Option<Pose>),
    /// 循环切换缩放。
    CycleScale,
    /// 循环切换置顶层。
    CycleLayer,
    /// 复位到右下角。
    ResetCorner,
    /// 重载皮肤包。
    ReloadPack,
    /// 退出桌宠。
    Quit,
}

/// 菜单项。
#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem {
    /// 展示文案（含当前值）。
    pub label: String,
    /// 动作。
    pub action: MenuAction,
    /// 是否处于选中态（画勾）。
    pub checked: bool,
}

/// 展开中的右键菜单。
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    /// 菜单项。
    pub items: Vec<MenuItem>,
    /// 悬停项下标。
    pub hovered: Option<usize>,
    /// 打开锚点（窗口内逻辑坐标，通常是右键点击点）。
    pub anchor: (f32, f32),
    /// 渲染层回填的实际外框 (x, y, w, h)；未排版前为 None。
    pub frame: Option<(f32, f32, f32, f32)>,
}

impl Menu {
    /// 按当前配置/锁定态生成菜单。
    pub fn build(config: &PetConfig, locked: Option<Pose>) -> Self {
        let mut items = Vec::with_capacity(13);
        items.push(item("打开主界面", MenuAction::OpenDesktop, false));
        items.push(item("刷新余额", MenuAction::RefreshBalance, false));
        items.push(item(
            if config.show_balance {
                "余额徽章：开"
            } else {
                "余额徽章：关"
            },
            MenuAction::ToggleBalance,
            config.show_balance,
        ));
        let poses: [(Option<Pose>, &str); 5] = [
            (None, "姿态：自动跟随"),
            (Some(Pose::Idle), "姿态：待机"),
            (Some(Pose::Gaming), "姿态：摸鱼掌机"),
            (Some(Pose::Working), "姿态：干活"),
            (Some(Pose::Doze), "姿态：打瞌睡"),
        ];
        for (pose, label) in poses {
            items.push(item(label, MenuAction::SetPose(pose), locked == pose));
        }
        items.push(item(
            &format!(
                "缩放：{}% ▸",
                (config.clamped_scale() * 100.0).round() as i32
            ),
            MenuAction::CycleScale,
            false,
        ));
        items.push(item(
            &format!("层级：{} ▸", config.layer.label()),
            MenuAction::CycleLayer,
            config.layer != PetLayer::Top,
        ));
        items.push(item("复位到右下角", MenuAction::ResetCorner, false));
        items.push(item("重载皮肤包", MenuAction::ReloadPack, false));
        items.push(item("退出桌宠", MenuAction::Quit, false));
        Self {
            items,
            hovered: None,
            anchor: (0.0, 0.0),
            frame: None,
        }
    }

    /// 内容尺寸（宽, 高），不含锚点坐标。
    pub fn content_size(&self) -> (f32, f32) {
        (
            MENU_WIDTH,
            MENU_PAD * 2.0 + MENU_ROW_H * self.items.len() as f32,
        )
    }

    /// 把菜单外框摆进窗口：以锚点为左上，整体钳制在窗口内。
    ///
    /// 返回 (x, y)，并按窗口尺寸回填 frame。
    pub fn place(&mut self, window_w: f32, window_h: f32) -> (f32, f32) {
        let (width, height) = self.content_size();
        let max_x = (window_w - width).max(0.0);
        let max_y = (window_h - height).max(0.0);
        let x = self.anchor.0.clamp(0.0, max_x);
        let y = self.anchor.1.clamp(0.0, max_y);
        self.frame = Some((x, y, width, height));
        (x, y)
    }

    /// 某一项的矩形（窗口内逻辑坐标，仅内容区）。
    pub fn row_rect(&self, index: usize) -> Option<(f32, f32, f32, f32)> {
        let (x, y, width, _height) = self.frame?;
        if index >= self.items.len() {
            return None;
        }
        Some((
            x + MENU_PAD,
            y + MENU_PAD + MENU_ROW_H * index as f32,
            width - MENU_PAD * 2.0,
            MENU_ROW_H,
        ))
    }

    /// 命中测试：命中项下标。
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        (0..self.items.len()).find(|index| {
            self.row_rect(*index)
                .is_some_and(|(rx, ry, rw, rh)| x >= rx && x < rx + rw && y >= ry && y < ry + rh)
        })
    }

    /// 命中项的动作。
    pub fn action_at(&self, x: f32, y: f32) -> Option<MenuAction> {
        self.hit(x, y).map(|index| self.items[index].action)
    }
}

fn item(label: &str, action: MenuAction, checked: bool) -> MenuItem {
    MenuItem {
        label: label.to_string(),
        action,
        checked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 菜单必须始终落在窗口内（越界会让 wl_region / SHAPE 矩形飞出表面）。
    #[test]
    fn menu_frame_is_clamped_into_window() {
        let mut menu = Menu::build(&PetConfig::default(), None);
        menu.anchor = (10_000.0, 10_000.0);
        let (x, y) = menu.place(300.0, 380.0);
        let (width, height) = menu.content_size();
        assert!(x + width <= 300.0 + f32::EPSILON);
        assert!(y + height <= 380.0 + f32::EPSILON);

        menu.anchor = (-40.0, -40.0);
        let (x, y) = menu.place(300.0, 380.0);
        assert_eq!((x, y), (0.0, 0.0));
    }

    /// 命中测试必须只落在项上，空白处返回 None。
    #[test]
    fn menu_hit_tests_rows() {
        let mut menu = Menu::build(&PetConfig::default(), Some(Pose::Working));
        menu.anchor = (0.0, 0.0);
        menu.place(300.0, 380.0);
        let (rx, ry, rw, rh) = menu.row_rect(0).expect("首项矩形");
        assert_eq!(menu.hit(rx + rw * 0.5, ry + rh * 0.5), Some(0));
        assert_eq!(menu.hit(rx + rw * 0.5, ry - 2.0), None);
        assert_eq!(
            menu.action_at(rx + 1.0, ry + 1.0),
            Some(MenuAction::OpenDesktop)
        );
        // 锁定态必须回勾到对应姿态行。
        assert!(menu.items.iter().any(|item| item.checked
            && item.action == MenuAction::SetPose(Some(Pose::Working))));
    }
}
