use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub id: u64,
    pub app_id: String,
    pub app_name: String,
    pub created: i64,
    pub title: String,
    pub body: String,
}
impl Notice {
    pub fn key(&self) -> (String, u64, i64) {
        (self.app_id.clone(), self.id, self.created)
    }
}
#[derive(Debug, Clone)]
pub struct Banner {
    pub notice: Notice,
    pub remaining_ms: Option<u64>,
}
#[derive(Default)]
pub struct NotificationQueue {
    known: HashMap<(String, u64, i64), Notice>,
    initialized: bool,
    pub pending: VecDeque<Notice>,
    pub visible: Vec<Banner>,
    clock_ms: u64,
    queued_at: HashMap<(String, u64, i64), u64>,
}
impl NotificationQueue {
    /// 第一次快照仅建立基线；不重放历史，不因本地卡片消失删除系统通知。
    pub fn snapshot(&mut self, mut notices: Vec<Notice>) {
        notices.sort_by_key(|n| std::cmp::Reverse(n.created));
        notices.truncate(256);
        let fresh: HashMap<_, _> = notices.into_iter().map(|n| (n.key(), n)).collect();
        if self.initialized {
            let mut added: Vec<_> = fresh
                .iter()
                .filter(|(key, _)| !self.known.contains_key(*key))
                .map(|(_, n)| n.clone())
                .collect();
            added.sort_by_key(|n| n.created);
            for notice in added {
                self.queued_at.insert(notice.key(), self.clock_ms);
                self.pending.push_back(notice);
            }
        }
        self.pending.retain(|n| fresh.contains_key(&n.key()));
        self.visible.retain(|b| fresh.contains_key(&b.notice.key()));
        for banner in &mut self.visible {
            if let Some(n) = fresh.get(&banner.notice.key()) {
                banner.notice = n.clone();
            }
        }
        self.known = fresh;
        self.initialized = true;
        while self.pending.len() > 64 {
            self.pending.pop_front();
        }
        self.queued_at
            .retain(|key, _| self.pending.iter().any(|n| &n.key() == key));
    }
    pub fn tick(
        &mut self,
        elapsed_ms: u64,
        hovered: Option<usize>,
        duration_ms: u64,
        capacity: usize,
    ) {
        self.clock_ms = self.clock_ms.saturating_add(elapsed_ms);
        // 突发积压或岛下无空间时最多等待 30 秒，避免几分钟前的消息仍标成“刚刚”。
        self.pending.retain(|n| {
            self.queued_at
                .get(&n.key())
                .is_some_and(|at| self.clock_ms.saturating_sub(*at) <= 30_000)
        });
        for (i, banner) in self.visible.iter_mut().enumerate() {
            if hovered != Some(i)
                && let Some(ms) = &mut banner.remaining_ms
            {
                *ms = ms.saturating_sub(elapsed_ms);
            }
        }
        self.visible.retain(|b| b.remaining_ms != Some(0));
        let capacity = capacity.min(5);
        self.visible.truncate(capacity);
        while self.visible.len() < capacity {
            let Some(notice) = self.pending.pop_front() else {
                break;
            };
            self.queued_at.remove(&notice.key());
            self.visible.push(Banner {
                notice,
                remaining_ms: (duration_ms != 0).then_some(duration_ms),
            });
        }
        self.queued_at
            .retain(|key, _| self.pending.iter().any(|n| &n.key() == key));
    }
    /// 无工作返回 None；悬停唯一一张卡片时无需继续唤醒。
    pub fn next_deadline_ms(&self, hovered: Option<usize>) -> Option<u64> {
        self.visible
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != hovered)
            .filter_map(|(_, banner)| banner.remaining_ms.map(|ms| ms.clamp(1, 86_400_000)))
            .chain(self.queued_at.values().map(|at| {
                30_001u64
                    .saturating_sub(self.clock_ms.saturating_sub(*at))
                    .max(1)
            }))
            .min()
    }
    pub fn dismiss(&mut self, index: usize) {
        if index < self.visible.len() {
            self.visible.remove(index);
        }
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn n(id: u32) -> Notice {
        Notice {
            id: id.into(),
            app_id: "test".into(),
            app_name: "测试".into(),
            created: id as i64,
            title: id.to_string(),
            body: "内容".into(),
        }
    }
    #[test]
    fn persistent_and_huge_banners_do_not_overflow_or_spin() {
        let mut q = NotificationQueue::default();
        q.snapshot(vec![]);
        q.snapshot(vec![n(1)]);
        q.tick(0, None, 0, 3);
        q.tick(u64::MAX, None, 0, 3);
        assert_eq!(q.visible.len(), 1);
        assert_eq!(q.next_deadline_ms(None), None);
        q.dismiss(0);
        assert!(q.visible.is_empty());
        q.snapshot(vec![n(2)]);
        q.tick(0, None, u64::MAX, 3);
        assert_eq!(q.next_deadline_ms(None), Some(86_400_000));
        q.tick(5000, Some(0), u64::MAX, 3);
        assert_eq!(q.visible[0].remaining_ms, Some(u64::MAX));
    }
    #[test]
    fn source_reset_does_not_replay_history_and_ids_keep_64_bits() {
        let mut q = NotificationQueue::default();
        q.snapshot(vec![n(1)]);
        let mut wide = n(2);
        wide.id = u32::MAX as u64 + 2;
        q.snapshot(vec![n(1), wide.clone()]);
        q.tick(0, None, 5000, 3);
        assert_eq!(q.visible[0].notice.id, wide.id);
        q.reset();
        q.snapshot(vec![wide.clone()]);
        q.tick(0, None, 5000, 3);
        assert!(q.visible.is_empty());
        q.snapshot(vec![wide, n(3)]);
        q.tick(0, None, 5000, 3);
        assert_eq!(q.visible[0].notice.id, 3);
    }
    #[test]
    fn baseline_dedup_update_dismiss_and_removal() {
        let mut q = NotificationQueue::default();
        q.snapshot(vec![n(1)]);
        assert!(q.pending.is_empty());
        q.snapshot(vec![n(1), n(2)]);
        q.tick(0, None, 5000, 3);
        assert_eq!(q.visible.len(), 1);
        let mut changed = n(2);
        changed.title = "更新".into();
        q.snapshot(vec![n(1), changed]);
        assert_eq!(q.visible[0].notice.title, "更新");
        assert!(q.pending.is_empty());
        q.dismiss(0);
        q.snapshot(vec![n(1), n(2)]);
        assert!(q.pending.is_empty());
        q.snapshot(vec![n(3)]);
        q.tick(0, None, 5000, 3);
        q.snapshot(vec![]);
        assert!(q.visible.is_empty());
    }
    #[test]
    fn hover_pauses_and_backlog_is_bounded() {
        let mut q = NotificationQueue::default();
        q.snapshot(vec![]);
        q.snapshot((1..100).map(n).collect());
        assert_eq!(q.pending.len(), 64);
        q.tick(0, None, 5000, 3);
        q.tick(3000, Some(0), 5000, 3);
        assert_eq!(q.visible[0].remaining_ms, Some(5000));
        q.tick(3000, Some(0), 5000, 3);
        assert_eq!(q.visible[0].notice.id, 36);
        assert!(
            q.visible
                .iter()
                .skip(1)
                .all(|b| b.remaining_ms == Some(5000))
        );
    }
    #[test]
    fn no_space_does_not_replay_stale_backlog() {
        let mut q = NotificationQueue::default();
        q.snapshot(vec![]);
        q.snapshot(vec![n(1)]);
        q.tick(31_000, None, 5000, 0);
        q.tick(0, None, 5000, 3);
        assert!(q.visible.is_empty());
        assert!(q.pending.is_empty());
        q.snapshot(vec![n(1)]);
        assert!(q.pending.is_empty());
    }
    #[test]
    fn deadlines_sleep_when_empty_or_hovered_and_lists_have_caps() {
        let mut q = NotificationQueue::default();
        assert_eq!(q.next_deadline_ms(None), None);
        q.snapshot(vec![]);
        q.snapshot(vec![n(1)]);
        q.tick(0, None, 5000, 3);
        assert_eq!(q.next_deadline_ms(None), Some(5000));
        assert_eq!(q.next_deadline_ms(Some(0)), None);
        q.tick(2000, None, 5000, 3);
        assert_eq!(q.next_deadline_ms(None), Some(3000));
        q.snapshot((1..2000).map(n).collect());
        q.tick(0, None, 5000, 999);
        assert!(q.known.len() <= 256);
        assert!(q.pending.len() <= 64);
        assert!(q.visible.len() <= 5);
        q.tick(40_000, None, 5000, 0);
        assert!(q.queued_at.is_empty());
    }
}

// 编号：1：新增
// 主要修改内容：实现通知基线、去重、更新、移除、有界队列和悬停计时。
// 修改目的：防止历史重放、无限积压及本地关闭误删系统通知。

// 编号：2：修改
// 主要修改内容：限制快照 256 条和可见 5 张，提供下一到期时间并及时清理过期索引。
// 修改目的：通知按到期事件唤醒，不靠高频 tick，同时约束长期内存。
// 完成后简述：空队列和纯悬停状态无需定时器，上限和计时由 Linux 测试覆盖。

// 编号：3：修改
// 主要修改内容：通知 ID 扩展为 64 位，保留通知库完整行标识。
// 修改目的：避免 SQLite ID 截断碰撞，同时保持原有有界队列与基线。
// 完成后简述：WinRT ID 无损提升，两条来源切换另行重建基线。

// 编号：4：修改
// 主要修改内容：剩余时长用 Option 表达永久卡片，超长期限按日分段挂计时器。
// 修改目的：0 秒不闪退，大值不溢出；保留悬停与队列上限。
// 完成后简述：永久卡片无到期唤醒，手动关闭或源移除仍有效。
