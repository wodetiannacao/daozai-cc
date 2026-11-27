use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/daozai-cc.manifest");
    println!("cargo:rerun-if-changed=../../packaging/app.rc");
    println!("cargo:rerun-if-changed=../../assets/app.ico");
    if env::var_os("CARGO_FEATURE_EMBED_MANIFEST").is_none() {
        return;
    }
    if env::var("HOST").unwrap_or_default().contains("windows") {
        let package =
            PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../packaging");
        let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("daozai-cc.res");
        let status = Command::new("rc.exe")
            .current_dir(package)
            .arg("/nologo")
            .arg("/fo")
            .arg(&output)
            .arg("app.rc")
            .status()
            .expect("找不到 rc.exe，请使用 packaging/Build-Setup.ps1 设置 SDK 工具路径");
        assert!(status.success(), "Windows 资源编译失败");
        println!("cargo:rustc-link-arg={}", output.display());
    } else {
        // cargo check 不链接，不需要 Windows SDK；正式带 manifest 的 EXE 由 Windows 构建。
        println!(
            "cargo:warning=Linux 类型检查不嵌入 EXE 资源；请在 Windows 使用打包脚本生成发布文件"
        );
    }
}

// 编号：1：新增
// 主要修改内容：将 EXE manifest/图标嵌入与类型检查解耦。
// 修改目的：Linux 可检查全部 Windows 源码，Windows 发布构建仍带 DPI/asInvoker 声明。

// 编号：2：修改
// 主要修改内容：资源编译报错指向新的 Setup 构建脚本。
// 修改目的：发布 EXE 的构建指引不再要求 MSIX。
// 完成后简述：保持 Linux 类型检查与 Windows SDK 解耦。
