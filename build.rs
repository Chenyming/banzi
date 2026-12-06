use std::{env, path::PathBuf, process::Command};

fn main() {
    for input in [
        "src",
        "public",
        "tests",
        "index.html",
        "package.json",
        "package-lock.json",
        "tsconfig.json",
        "vite.config.ts",
    ] {
        println!("cargo:rerun-if-changed=web/{input}");
    }
    let dist = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo 未设置 OUT_DIR")).join("web");
    let status = Command::new("npm")
        .current_dir("web")
        .args(["run", "build", "--", "--outDir"])
        .arg(&dist)
        .arg("--emptyOutDir")
        .status()
        .expect("构建内置 Web 需要 Node.js 和 npm");
    assert!(
        status.success() && dist.join("index.html").is_file(),
        "Web 构建失败，请先在仓库根目录运行 npm --prefix web ci 并检查上方错误"
    );
}
