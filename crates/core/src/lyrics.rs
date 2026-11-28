//! 有界 LRC 时间轴；以毫秒整数调度下一句，不需要逐帧查询播放器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub at_ms: u64,
    pub text: String,
}
pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_LINES: usize = 4096;
pub fn parse(lrc: &str) -> Vec<Line> {
    if lrc.len() > MAX_BYTES {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut text_bytes = 0;
    let mut offset = 0i64;
    for raw in lrc.lines().take(MAX_LINES) {
        if let Some(value) = raw
            .trim()
            .strip_prefix("[offset:")
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.parse::<i64>().ok())
        {
            offset = value.clamp(-3_600_000, 3_600_000);
            continue;
        }
        let mut text = raw.trim();
        let mut stamps = Vec::new();
        while let Some(tail) = text.strip_prefix('[') {
            let Some((tag, rest)) = tail.split_once(']') else {
                break;
            };
            if let Some((minutes, seconds)) = tag.split_once(':')
                && let (Ok(m), Ok(s)) = (minutes.parse::<u64>(), seconds.parse::<f64>())
                && m <= 1440
                && s.is_finite()
                && (0.0..60.0).contains(&s)
            {
                stamps.push(m * 60_000 + (s * 1000.).round() as u64);
            }
            text = rest;
            if stamps.len() >= 32 {
                break;
            }
        }
        let text: String = text.trim().chars().take(1000).collect();
        // 空行保留：在纯音乐间奏清除上一句。
        for at in stamps {
            if lines.len() < MAX_LINES && text_bytes + text.len() <= MAX_BYTES {
                text_bytes += text.len();
                lines.push(Line {
                    at_ms: at,
                    text: text.clone(),
                });
            }
        }
    }
    for line in &mut lines {
        line.at_ms = (line.at_ms as i64).saturating_add(offset).max(0) as u64;
    }
    lines.sort_by_key(|l| l.at_ms);
    lines.dedup_by(|a, b| a.at_ms == b.at_ms && a.text == b.text);
    lines
}
pub fn current(lines: &[Line], position_ms: u64) -> (String, String) {
    let next = lines.partition_point(|l| l.at_ms <= position_ms.saturating_add(250));
    (
        next.checked_sub(1)
            .and_then(|i| lines.get(i))
            .map(|l| l.text.clone())
            .unwrap_or_default(),
        lines.get(next).map(|l| l.text.clone()).unwrap_or_default(),
    )
}
pub fn next_delay(lines: &[Line], position_ms: u64, rate: f64) -> Option<u64> {
    if !rate.is_finite() || rate <= 0. {
        return None;
    }
    let index = lines.partition_point(|l| l.at_ms <= position_ms.saturating_add(250));
    lines.get(index).map(|l| {
        ((l.at_ms.saturating_sub(position_ms.saturating_add(250))) as f64 / rate)
            .ceil()
            .max(1.) as u64
    })
}

pub fn url_encode(value: &str) -> String {
    let mut s = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            s.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(s, "%{b:02X}");
        }
    }
    s
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_timestamps_cannot_amplify_memory_without_bound() {
        let row = format!("{}{}\n", "[00:01]".repeat(32), "中".repeat(1000));
        let lrc = row.repeat(60);
        assert!(lrc.len() <= MAX_BYTES);
        let lines = parse(&lrc);
        assert!(lines.len() <= MAX_LINES);
        assert!(lines.iter().map(|l| l.text.len()).sum::<usize>() <= MAX_BYTES);
    }
    #[test]
    fn lrc_tags_offset_seek_pause_and_bounds() {
        let lines = parse(
            "[ar:test]\n[00:01.00][00:03.5]第一句\n[00:05.00]\n[offset:-100]\n[00:06.00]下一句",
        );
        assert_eq!(lines[0].at_ms, 900);
        assert!(current(&lines, 0).0.is_empty());
        assert_eq!(current(&lines, 1000).0, "第一句");
        assert_eq!(current(&lines, 5000).0, "");
        assert_eq!(next_delay(&lines, 1000, 1.), Some(2150));
        assert_eq!(next_delay(&lines, 1000, 0.), None);
        assert!(parse(&"x".repeat(MAX_BYTES + 1)).is_empty());
        assert!(parse("[00:NaN]bad\n[00:60]bad").is_empty());
        assert_eq!(url_encode("a b&中"), "a%20b%26%E4%B8%AD");
    }
}
// 编号：1：新增
// 主要修改内容：多时间戳/offset/空行 LRC、二分选句和下一句一次性期限。
// 修改目的：同步歌词无需 520ms 轮询，解析与缓存有上限。
// 完成后简述：暂停/变速/seek 可重建期限，不写曲目日志。
