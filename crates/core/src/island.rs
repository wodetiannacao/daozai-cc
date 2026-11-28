use crate::layout::Rect;
/// 展开仍跟随；只剔除已经不可见/缩至退场尺寸/离开工作区的矩形。
pub fn visible_rect(rect: Rect, work: Rect, dpi: u32) -> bool {
    rect.w as i64 * 96 >= 16 * dpi.max(96) as i64
        && rect.h as i64 * 96 >= 8 * dpi.max(96) as i64
        && rect.intersects(work)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expanded_and_collapsed_are_visible_without_settling_delay() {
        let work = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        for (w, h) in [(410, 40), (700, 280), (410, 40)] {
            assert!(visible_rect(Rect { x: 400, y: 0, w, h }, work, 96));
        }
        assert!(!visible_rect(
            Rect {
                x: -32000,
                y: -32000,
                w: 410,
                h: 40
            },
            work,
            96
        ));
        assert!(!visible_rect(
            Rect {
                x: 400,
                y: 0,
                w: 1,
                h: 1
            },
            work,
            96
        ));
        assert!(!visible_rect(
            Rect {
                x: 400,
                y: 0,
                w: 20,
                h: 10
            },
            work,
            192
        ));
        assert!(visible_rect(
            Rect {
                x: -10,
                y: 0,
                w: 410,
                h: 40
            },
            work,
            96
        ));
    }
}
// 编号：1：新增（历史：0.1.1 曾用展开门控）。
// 编号：2：修改
// 主要修改内容：按 0.1.3 决定删除展开/收回稳定门控，改为最小可见尺寸和工作区判定。
// 修改目的：展开不隐藏，也不等待 400ms；仅岛整体不可见时隐藏尾巴。
// 完成后简述：旧 compact_max_* 配置兼容保留但不再参与跟随。
