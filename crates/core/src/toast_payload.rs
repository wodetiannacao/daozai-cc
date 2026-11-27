//! 通知库载荷的有界解码；XML 本身交给 Windows XML DOM（禁止 DTD/外部解析）。
pub const MAX_PAYLOAD: usize = 64 * 1024;

pub fn decode(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > MAX_PAYLOAD {
        return None;
    }
    let utf16 = bytes.starts_with(&[0xff, 0xfe])
        || bytes.starts_with(&[0xfe, 0xff])
        || bytes.starts_with(&[b'<', 0])
        || bytes.starts_with(&[0, b'<']);
    let text = if utf16 {
        let big = bytes.starts_with(&[0xfe, 0xff]) || bytes.starts_with(&[0, b'<']);
        let bytes = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
            &bytes[2..]
        } else {
            bytes
        };
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| {
                if big {
                    u16::from_be_bytes([b[0], b[1]])
                } else {
                    u16::from_le_bytes([b[0], b[1]])
                }
            })
            .collect();
        String::from_utf16(&units).ok()?
    } else {
        std::str::from_utf8(bytes)
            .ok()?
            .trim_start_matches('\u{feff}')
            .to_owned()
    };
    Some(text.trim_end_matches('\0').to_owned())
}

pub fn fallback_name(app_id: &str) -> String {
    let name = app_id
        .split('!')
        .next()
        .unwrap_or(app_id)
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(app_id);
    let name = name
        .strip_prefix("electron.app.")
        .or_else(|| name.strip_prefix("Windows.SystemToast."))
        .unwrap_or(name);
    if name.is_empty() {
        "系统通知".into()
    } else {
        name.chars().take(200).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn payload_encodings_and_limits() {
        let xml = "<toast><text>消息😀</text></toast>";
        assert_eq!(decode(xml.as_bytes()).as_deref(), Some(xml));
        for big in [false, true] {
            let mut bytes = if big {
                vec![0xfe, 0xff]
            } else {
                vec![0xff, 0xfe]
            };
            for unit in xml.encode_utf16() {
                bytes.extend(if big {
                    unit.to_be_bytes()
                } else {
                    unit.to_le_bytes()
                });
            }
            assert_eq!(decode(&bytes).as_deref(), Some(xml));
            assert_eq!(decode(&bytes[2..]).as_deref(), Some(xml));
        }
        assert!(decode(&[0xff, 0xfe, 0]).is_none());
        assert!(decode(&[255]).is_none());
        assert!(decode(&vec![b'x'; MAX_PAYLOAD + 1]).is_none());
        assert_eq!(decode(b"<toast/>\0").as_deref(), Some("<toast/>"));
    }
    #[test]
    fn handler_names_are_bounded_and_keep_identity_separate() {
        assert_eq!(fallback_name("electron.app.Example"), "Example");
        assert_eq!(fallback_name("Package_id!App"), "Package_id");
        assert_eq!(fallback_name(""), "系统通知");
        assert_eq!(fallback_name(&"x".repeat(1000)).len(), 200);
    }
}

// 编号：1：新增
// 主要修改内容：实现 UTF-8/UTF-16 有界载荷解码及应用名回退，覆盖无效编码和体积限制。
// 修改目的：适配 Windows 通知库格式，不将任意数据库内容无限复制到 UI。
// 完成后简述：XML 由禁止外部解析的系统 DOM 处理，解码和名称策略可在 Linux 验证。
