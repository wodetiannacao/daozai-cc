use std::collections::VecDeque;

/// 同时限制条目和字节的 LRU；超过单项预算的对象不进入缓存。
pub struct Cache<K, V> {
    entries: VecDeque<(K, V, usize)>,
    count_limit: usize,
    byte_limit: usize,
    bytes: usize,
}
impl<K: PartialEq, V> Cache<K, V> {
    pub fn new(count_limit: usize, byte_limit: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            count_limit,
            byte_limit,
            bytes: 0,
        }
    }
    pub fn get(&mut self, key: &K) -> Option<&V> {
        let index = self.entries.iter().position(|(k, _, _)| k == key)?;
        let entry = self.entries.remove(index)?;
        self.entries.push_back(entry);
        self.entries.back().map(|(_, value, _)| value)
    }
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.entries
            .iter()
            .find(|(k, _, _)| k == key)
            .map(|(_, value, _)| value)
    }
    pub fn entries(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(key, value, _)| (key, value))
    }
    pub fn insert(&mut self, key: K, value: V, cost: usize) {
        if let Some(index) = self.entries.iter().position(|(k, _, _)| k == &key) {
            self.bytes -= self.entries.remove(index).unwrap().2;
        }
        if cost > self.byte_limit || self.count_limit == 0 {
            return;
        }
        while self.entries.len() >= self.count_limit
            || self.bytes.saturating_add(cost) > self.byte_limit
        {
            if let Some((_, _, cost)) = self.entries.pop_front() {
                self.bytes -= cost;
            } else {
                break;
            }
        }
        self.bytes += cost;
        self.entries.push_back((key, value, cost));
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.entries.retain(|(key, _, _)| keep(key));
        self.bytes = self.entries.iter().map(|(_, _, cost)| cost).sum();
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn count_bytes_lru_and_oversize_are_bounded() {
        let mut cache = Cache::new(2, 10);
        cache.insert(1, "a", 4);
        cache.insert(2, "b", 4);
        assert_eq!(cache.get(&1), Some(&"a"));
        cache.insert(3, "c", 4);
        assert!(cache.get(&2).is_none());
        cache.insert(4, "large", 9);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.bytes(), 9);
        cache.insert(5, "too large", 11);
        assert_eq!(cache.len(), 1);
        cache.insert(4, "replace", 2);
        assert_eq!(cache.bytes(), 2);
        cache.retain(|_| false);
        assert!(cache.is_empty());
        assert_eq!(cache.bytes(), 0);
    }
}

// 编号：1：新增
// 主要修改内容：提供数量/字节双预算 LRU，涵盖替换、淘汰及清理。
// 修改目的：约束 CPU/GPU 图标缓存，避免长时间运行内存增长。
// 完成后简述：命中更新最近使用顺序，插入始终先执行硬预算校验。
