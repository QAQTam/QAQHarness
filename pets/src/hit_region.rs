// Alpha 网格命中区提取 + 拖动坐标钳制（纯函数，零 Wayland/X11 依赖）。
//
// 这两件事都是“桌宠能不能用”的命门，且完全可在无头环境反证：
//
// * 命中区：透明画布必须让点击穿透，但宠物本体/气泡/菜单必须接住点击；
// * 拖动：锚点必须固定为按下时的抓取点，窗口位置用“按下原点 + 增量”重算，
//   绝不把抓取点改写成当前点，否则表面随 set_margin 移动会产生剧烈来回震荡。

/// 一个输入矩形（逻辑像素，Wayland wl_region / X11 SHAPE 共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputRect {
    /// 左上角 x。
    pub x: i32,
    /// 左上角 y。
    pub y: i32,
    /// 宽（> 0）。
    pub w: i32,
    /// 高（> 0）。
    pub h: i32,
}

impl InputRect {
    /// 构造并丢弃空矩形。
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Option<Self> {
        (w > 0 && h > 0).then_some(Self { x, y, w, h })
    }

    /// 包围盒。
    pub fn union(&self, other: &Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.w).max(other.x + other.w);
        let bottom = (self.y + self.h).max(other.y + other.h);
        Self {
            x,
            y,
            w: right - x,
            h: bottom - y,
        }
    }

    /// 面积（用于合并代价评估）。
    pub fn area(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }
}

/// 默认 alpha 阈值：低于该值的像素视为“看不见”，不参与命中。
pub const ALPHA_THRESHOLD: u8 = 8;
/// 默认网格边长（逻辑像素）：8px 网格在 180px 立绘上约 23×23 格，矩形数天然可控。
pub const CELL: u32 = 8;
/// 矩形数量上限：整流器对上千碎片 wl_region 矩形会明显变慢。
pub const MAX_RECTS: usize = 48;

/// 从 Premultiplied RGBA/BGRA 像素中提取紧致命中矩形集。
///
/// pixels 必须恰好是 width * height * 4 字节，长度不符一律返回空集而不是猜。
pub fn extract_input_rects(
    pixels: &[u8],
    width: u32,
    height: u32,
    cell: u32,
    alpha_threshold: u8,
    max_rects: usize,
) -> Vec<InputRect> {
    let stride = width as usize * 4;
    if width == 0 || height == 0 || pixels.len() < stride * height as usize || cell == 0 {
        return Vec::new();
    }
    let cell = cell.max(1);
    let grid_w = width.div_ceil(cell);
    let grid_h = height.div_ceil(cell);

    let mut rects: Vec<InputRect> = Vec::new();
    // 正在向下延伸的矩形：(x0_cell, x1_cell 含, y_start_cell)
    let mut active: Vec<(u32, u32, u32)> = Vec::new();

    for row in 0..grid_h {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        let y0 = row * cell;
        let y1 = ((row + 1) * cell).min(height);
        for col in 0..grid_w {
            let x0 = col * cell;
            let x1 = ((col + 1) * cell).min(width);
            let mut occupied = false;
            'scan: for y in y0..y1 {
                let row_start = y as usize * stride;
                for x in x0..x1 {
                    if pixels[row_start + x as usize * 4 + 3] >= alpha_threshold {
                        occupied = true;
                        break 'scan;
                    }
                }
            }
            if occupied {
                match runs.last_mut() {
                    Some((_, last_end)) if *last_end + 1 == col => *last_end = col,
                    _ => runs.push((col, col)),
                }
            }
        }

        // 与上一行同起点同终点的 run 直接向下延伸，否则落盘成矩形。
        let mut next_active: Vec<(u32, u32, u32)> = Vec::with_capacity(runs.len());
        for (x0, x1) in runs {
            if let Some(pos) = active
                .iter()
                .position(|(ax0, ax1, _)| *ax0 == x0 && *ax1 == x1)
            {
                let (ax0, ax1, y_start) = active.remove(pos);
                next_active.push((ax0, ax1, y_start));
            } else {
                next_active.push((x0, x1, row));
            }
        }
        for (x0, x1, y_start) in active.drain(..) {
            push_cell_rect(&mut rects, x0, x1, y_start, row, cell, width, height);
        }
        active = next_active;
    }
    for (x0, x1, y_start) in active.drain(..) {
        push_cell_rect(&mut rects, x0, x1, y_start, grid_h, cell, width, height);
    }

    if rects.len() > max_rects {
        merge_until(&mut rects, max_rects);
    }
    rects
}

fn push_cell_rect(
    rects: &mut Vec<InputRect>,
    x0: u32,
    x1: u32,
    y_start: u32,
    y_end_exclusive: u32,
    cell: u32,
    width: u32,
    height: u32,
) {
    let x = (x0 * cell) as i32;
    let right = ((x1 + 1) * cell).min(width) as i32;
    let y = (y_start * cell) as i32;
    let bottom = (y_end_exclusive * cell).min(height) as i32;
    if let Some(rect) = InputRect::new(x, y, right - x, bottom - y) {
        rects.push(rect);
    }
}

/// 反复合并“包围盒面积增量最小”的一对矩形，直到数量达标。
fn merge_until(rects: &mut Vec<InputRect>, max_rects: usize) {
    while rects.len() > max_rects && rects.len() > 1 {
        let mut best = (0usize, 1usize);
        let mut best_growth = i64::MAX;
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let union = rects[i].union(&rects[j]);
                let growth = union.area() - rects[i].area() - rects[j].area();
                if growth < best_growth {
                    best_growth = growth;
                    best = (i, j);
                }
            }
        }
        let (i, j) = best;
        let merged = rects[i].union(&rects[j]);
        rects.swap_remove(j);
        rects[i] = merged;
    }
}

// 拖动状态机（红→绿反证矩阵 #4 的核心）。
//
// 两套指针坐标系必须分别建模，否则必然震荡或干脆拖不动：
//
// * **Wayland（局部增量）**：`wl_pointer.motion` 给的是表面局部坐标。表面一旦随
//   `set_margin` 移动，同一个全局位置对应的局部坐标就回落到按下时的抓取点，
//   因此只能用 "当前位置 = 当前原点 + (局部 - 抓取)" 的增量累加；
//   若改用 "按下原点 + (局部 - 抓取)" 的绝对公式，表面一移动就会被算回按下原点（回弹）。
// * **X11（根坐标绝对）**：`MotionNotify` 同时带 root_x/root_y，移动窗口不改变根坐标，
//   因此可以直接用 "按下原点 + (根 - 按下根)"，天然幂等、不漂移。
//
// 两套模型的共同不变量：抓取点永不被改写成当前点；结果永远钳制在输出范围内。

/// 指针坐标系（跨平台枚举：单个平台只会构造其中一种）。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragFrame {
    /// 表面局部坐标（Wayland），增量模型。
    SurfaceLocal,
    /// 根窗口坐标（X11），绝对模型。
    Root,
}

/// 拖动状态机。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragState {
    frame: DragFrame,
    /// 按下时的抓取点（**永不改写**）。
    grab: (f64, f64),
    /// 按下时的窗口左上角。
    press_origin: (i32, i32),
    /// 当前窗口左上角（增量模型不断推进它）。
    origin: (i32, i32),
    moved: bool,
}

/// 判定“进入拖动”的位移阈值（逻辑像素）。
///
/// 取 6px 而不是 4px：真机点击时指针常有 2~5px 手抖，阈值太低会把单击误判成拖动，
/// 用户就会觉得“点了没反应”。
pub const DRAG_THRESHOLD: f64 = 6.0;

impl DragState {
    /// 按下开始（frame 决定 update 收到的坐标含义）。
    pub fn begin(frame: DragFrame, grab: (f64, f64), press_origin: (i32, i32)) -> Self {
        Self {
            frame,
            grab,
            press_origin,
            origin: press_origin,
            moved: false,
        }
    }

    /// 是否已进入拖动（超过阈值即拎起）。
    pub fn moved(&self) -> bool {
        self.moved
    }

    /// 当前窗口左上角。
    pub fn origin(&self) -> (i32, i32) {
        self.origin
    }

    /// 指针移动：返回钳制后的窗口左上角。
    pub fn update(
        &mut self,
        pointer: (f64, f64),
        win_w: u32,
        win_h: u32,
        out_w: u32,
        out_h: u32,
    ) -> (i32, i32) {
        let dx = pointer.0 - self.grab.0;
        let dy = pointer.1 - self.grab.1;
        if dx.hypot(dy) > DRAG_THRESHOLD {
            self.moved = true;
        }
        if !self.moved {
            // 阈值内纹丝不动：单击容差里的抖动不该让桌宠漂移。
            return clamp_pos(self.origin.0, self.origin.1, win_w, win_h, out_w, out_h);
        }
        let target = match self.frame {
            // 增量：表面已经搬到 origin，指针局部坐标随之回落，累加即真实位移。
            DragFrame::SurfaceLocal => (
                self.origin.0 + dx.round() as i32,
                self.origin.1 + dy.round() as i32,
            ),
            // 绝对：根坐标与窗口位置无关，永远从按下原点重算。
            DragFrame::Root => (
                self.press_origin.0 + dx.round() as i32,
                self.press_origin.1 + dy.round() as i32,
            ),
        };
        self.origin = clamp_pos(target.0, target.1, win_w, win_h, out_w, out_h);
        self.origin
    }
}

/// 把窗口左上角钳制在输出范围内（窗口比屏幕大时贴左上）。
pub fn clamp_pos(x: i32, y: i32, win_w: u32, win_h: u32, out_w: u32, out_h: u32) -> (i32, i32) {
    let max_x = out_w.saturating_sub(win_w) as i32;
    let max_y = out_h.saturating_sub(win_h) as i32;
    (x.clamp(0, max_x.max(0)), y.clamp(0, max_y.max(0)))
}

/// 默认落位：主屏右下角，留出底栏安全边距。
pub fn default_corner(win_w: u32, win_h: u32, out_w: u32, out_h: u32, margin: i32) -> (i32, i32) {
    let x = out_w as i32 - win_w as i32 - margin;
    let y = out_h as i32 - win_h as i32 - margin;
    clamp_pos(x, y, win_w, win_h, out_w, out_h)
}
