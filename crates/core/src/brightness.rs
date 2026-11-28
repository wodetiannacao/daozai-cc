//! 显示器接口/WMI 实例规范化；唯一实例兜底严格限制在已确认内屏。
pub fn normalize(path: &str) -> String {
    path.to_lowercase()
        .replace('#', "\\")
        .trim_start_matches("\\\\?\\")
        .split("\\{")
        .next()
        .unwrap_or("")
        .to_string()
}
pub fn wmi_name(name: &str) -> String {
    let name = normalize(name);
    name.rsplit_once('_')
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
        .map(|(name, _)| name)
        .unwrap_or(&name)
        .to_owned()
}
pub fn select(names: &[String], target: &str, internal: bool) -> Option<usize> {
    names
        .iter()
        .position(|name| *name == normalize(target))
        .or_else(|| (internal && names.len() == 1).then_some(0))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn monitor_formats_and_unique_internal_fallback_never_target_another_screen() {
        let path = r"\\?\DISPLAY#ABC123#4&000&UID1#{guid}";
        let name = wmi_name(r"DISPLAY\ABC123\4&000&UID1_0");
        assert_eq!(normalize(path), name);
        assert_eq!(select(std::slice::from_ref(&name), path, true), Some(0));
        assert_eq!(
            select(std::slice::from_ref(&name), "different", true),
            Some(0)
        );
        assert_eq!(
            select(std::slice::from_ref(&name), "different", false),
            None
        );
        assert_eq!(
            select(&[name.clone(), "other".into()], "different", true),
            None
        );
        assert_eq!(wmi_name("DISPLAY\\ABC_name"), "display\\abc_name");
    }
}
// 编号：1：新增
// 主要修改内容：监视器路径规范化、WMI 配对选择的纯逻辑和回归。
// 修改目的：唯一实例兜底不能误调外屏对应的内屏背光。
// 完成后简述：Linux 覆盖接口格式/多实例歧义，硬件仍待实机。
