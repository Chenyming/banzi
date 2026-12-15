use std::{env, path::PathBuf, process::Command};

fn main() {
    for input in [
        "src",
        "public",
        "tests",
        "index.html",
        "config.html",
        "package.json",
        "package-lock.json",
        "tsconfig.json",
        "vite.config.ts",
    ] {
        println!("cargo:rerun-if-changed=web/{input}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo 未设置 OUT_DIR"));
    let dist = out.join("web");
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

    for input in [
        "src",
        "tsconfig.json",
        "package.json",
        "package-lock.json",
        "package-runtime.py",
        "bundle-runtime.mjs",
        "licenses",
    ] {
        println!("cargo:rerun-if-changed=adapters/banzi-pi/{input}");
    }
    println!("cargo:rerun-if-changed=LICENSE");
    let status = Command::new("python3")
        .arg("adapters/banzi-pi/package-runtime.py")
        .arg(env::var("TARGET").expect("Cargo 未设置 TARGET"))
        .arg(&out)
        .status()
        .expect("打包 Pi 需要 Python 3");
    assert!(status.success(), "Pi 打包失败，请检查上方错误");
}
