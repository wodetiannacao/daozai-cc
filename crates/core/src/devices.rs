#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Wifi,
    Bluetooth,
    Audio,
}
impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi 网络",
            Self::Bluetooth => "已配对的蓝牙设备",
            Self::Audio => "声音输出设备",
        }
    }
    pub fn settings(self) -> &'static str {
        match self {
            Self::Wifi => "ms-settings:network-wifi",
            Self::Bluetooth => "ms-settings:bluetooth",
            Self::Audio => "ms-settings:sound",
        }
    }
}
#[derive(Debug, Default, Clone, Copy)]
pub struct Selection {
    pub kind: Option<Kind>,
    pub epoch: u64,
}
impl Selection {
    pub fn select(&mut self, kind: Option<Kind>) -> u64 {
        self.kind = kind;
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch
    }
    pub fn accepts(self, kind: Kind, epoch: u64) -> bool {
        self.kind == Some(kind) && self.epoch == epoch
    }
}
pub const MAX_ROWS: usize = 64;
pub const VISIBLE_ROWS: usize = 7;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secondary_page_close_and_switch_reject_late_results() {
        let mut s = Selection::default();
        let first = s.select(Some(Kind::Wifi));
        assert!(s.accepts(Kind::Wifi, first));
        s.select(None);
        assert!(!s.accepts(Kind::Wifi, first));
        let next = s.select(Some(Kind::Wifi));
        assert!(!s.accepts(Kind::Wifi, first));
        assert!(s.accepts(Kind::Wifi, next));
        s.select(Some(Kind::Audio));
        assert!(!s.accepts(Kind::Wifi, next));
    }
}
// 编号：1：新增
// 主要修改内容：二级页类型、容量和代次门控。
// 修改目的：关闭/换页后不采纳迟到列表或旧设备操作。
// 完成后简述：Windows 后台与 UI 共用规则，Linux 可测试。
