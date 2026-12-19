# 桌面动画

新增动画时优先复用 motion.rs 的 FrameClock、缓动和 PixelGrid。每帧从窗口取得 DPI，保留浮点动画状态，只在绘制时对齐。不要把绘制坐标写回动画状态。

    let grid = super::motion::PixelGrid::new(window.scale_factor());
    let baseline = grid.snap(animated_y);
    let x = grid.slot(start_x, pitch, index);
    let slot = grid.centered(center_x, logical_width);

同一行和光效共享基线。连续缩放时，给 centered 传固定槽位尺寸，在槽位内变换内容，避免逐帧改变布局或分别取整两条边。重复元素使用固定间距，避免前一个元素的动画推动后面的元素。参考 lyrics.rs 的间奏圆点和 sweep_mask。

改动后运行 cargo test -p mono-desktop --bin mono motion，检查分数 DPI 下的移动、缩放和暂停恢复。像素对齐不能解决掉帧或播放时钟跳变，出现这类问题时检查帧耗时和时间源。
