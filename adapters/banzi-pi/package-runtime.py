"""构建对应 Rust 目标的 Pi 运行包。仅构建机访问下载源。"""
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.request

HERE = Path(__file__).resolve().parent
CACHE = HERE.parent.parent / "tmp/pi-downloads"
NODE = "22.23.5"
MAC_SHA = "e7131995759b61a0170b646010d2ad35a5d37b4cb0d471f3e8317eac6f742f3d"
# Docker Official Image library/node，amd64 manifest 6a0bf90f61533d4e81c50cde9fef48e29ee57f96ad8c8fe55b1d2dbeb234cb5f。
LINUX_LAYERS = {
    "916b0eb93fdee80c2fba4dbe91e5d1bec47c7d8424a3a15ad7f7526b3032a30b": {
        "lib/ld-musl-x86_64.so.1": "lib/ld-musl-x86_64.so.1",
    },
    "cdf991752116e1db8f7390f74c097ce3799267df7a93b7518f48f20a9f8a1d50": {
        "usr/local/bin/node": "bin/node",
        "usr/local/LICENSE": "LICENSE-node",
        "usr/lib/libstdc++.so.6.0.34": "lib/libstdc++.so.6",
        "usr/lib/libgcc_s.so.1": "lib/libgcc_s.so.1",
    },
}


# SDK 的两项搜索工具在上游使用时按需下载。固定对应平台的可执行文件以便离线使用。
SEARCH_TOOLS = {
    "aarch64-apple-darwin": (
        "378e973289176ca0c6054054ee7f631a065874a352bf43f0fa60ef079b6ba715",
        "0570263812089120bc2a5d84f9e65cd0c25e4a4d724c80075c357239c74ae904",
    ),
    "x86_64-unknown-linux-musl": (
        "1c9297be4a084eea7ecaedf93eb03d058d6faae29bbc57ecdaf5063921491599",
        "2b6bfaae8c48f12050813c2ffe1884c61ea26e750d803df9c9114550a314cd14",
    ),
}

# 这些锁定的 SDK 从编译好的 JavaScript 加载。对应目录中的 TypeScript 供开发使用。
TYPESCRIPT_SOURCE_DIRS = {
    "@anthropic-ai/sdk": {"src"},
    "@earendil-works/pi-coding-agent": {"examples"},
    "@mistralai/mistralai": {"examples", "packages", "src", "tests"},
    "openai": {"src"},
    "zod": {"src"},
}
BUILD_ARTIFACTS = (
    ".d.ts", ".d.cts", ".d.mts", ".js.map", ".mjs.map", ".cjs.map",
    ".ts.map", ".cts.map", ".mts.map",
)
# 当前 Pi 锁文件只经类型工具链引用这些包。仍保留各包的许可及其他非代码资料。
TYPE_SUPPORT_PACKAGES = {"@babel/runtime", "json-schema-to-ts", "ts-algebra"}
JAVASCRIPT = {".js", ".mjs", ".cjs"}


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as src:
        for block in iter(lambda: src.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def download(digest, url, registry=False):
    path = CACHE / digest
    if path.is_file() and sha256(path) == digest:
        return path
    req = urllib.request.Request(url)
    if registry:
        auth = "https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/node:pull"
        with urllib.request.urlopen(auth, timeout=60) as response:
            token = json.load(response)["token"]
        req.add_unredirected_header("Authorization", f"Bearer {token}")
    with tempfile.TemporaryDirectory(dir=CACHE) as staging:
        part = Path(staging) / "download"
        with urllib.request.urlopen(req, timeout=120) as response, part.open("wb") as dest:
            shutil.copyfileobj(response, dest)
        if sha256(part) != digest:
            raise ValueError(f"运行时下载校验失败 {url}")
        os.replace(part, path)
    return path


def add_file(archive, name, size, source, executable=False):
    entry = tarfile.TarInfo(name)
    entry.mode = 0o755 if executable else 0o644
    entry.size = size
    archive.addfile(entry, source)


def runtime_files(archive, source, files):
    missing = set(files)
    with tarfile.open(source, "r|gz") as upstream:
        for entry in upstream:
            if entry.name in missing:
                if not entry.isfile():
                    raise ValueError(f"运行包条目类型异常 {entry.name}")
                add_file(archive, files[entry.name], entry.size, upstream.extractfile(entry),
                         executable=bool(entry.mode & 0o111))
                missing.remove(entry.name)
                if not missing:
                    return
    raise ValueError(f"运行包缺少 {missing}")


def export_uses_dist_es(target, conditions):
    if isinstance(target, str):
        return target.startswith("./dist-es/")
    if isinstance(target, list):
        return any(export_uses_dist_es(entry, conditions) for entry in target)
    if isinstance(target, dict):
        for condition, entry in target.items():
            if condition in conditions:
                return export_uses_dist_es(entry, conditions)
    return False


def uses_aws_dist_es(package_json):
    exports = package_json.get("exports", {})
    if not isinstance(exports, dict) or not all(key.startswith(".") for key in exports):
        exports = {".": exports}
    return any(
        export_uses_dist_es(target, {"node", "node-addons", "module-sync", "default", mode})
        for target in exports.values() for mode in ("import", "require")
    )


def add_tree(archive, path, prefix, *, npm_package=None, bundled=False):
    source_dirs = TYPESCRIPT_SOURCE_DIRS.get(npm_package, ())
    omit_js = bundled or npm_package in TYPE_SUPPORT_PACKAGES
    omit_dist_es = False
    if npm_package and npm_package.startswith(("@aws-sdk/", "@smithy/")):
        metadata = json.loads((path / "package.json").read_text())
        omit_dist_es = (
            metadata.get("main") == "./dist-cjs/index.js"
            and not metadata.get("imports") and not metadata.get("bin")
            and not uses_aws_dist_es(metadata)
        )
    for root, dirs, files in os.walk(path):
        # 嵌套依赖也由 lockfile 逐个选择，避免混入构建机的原生可选模块。
        dirs[:] = sorted(d for d in dirs if d != "node_modules")
        for filename in sorted(files):
            src = Path(root) / filename
            relative = src.relative_to(path)
            if npm_package is not None and (
                filename.endswith(BUILD_ARTIFACTS)
                or (src.suffix in JAVASCRIPT and (
                    omit_js or (omit_dist_es and relative.parts[0] == "dist-es")
                ))
                or (relative.parts[0] in source_dirs and src.suffix in {".ts", ".tsx", ".mts", ".cts"})
            ):
                continue
            with src.open("rb") as stream:
                stat = os.fstat(stream.fileno())
                add_file(archive, str(prefix / relative), stat.st_size, stream,
                         executable=bool(stat.st_mode & 0o111))


def search_tools(archive, target):
    rg_hash, fd_hash = SEARCH_TOOLS[target]
    for tool, folder, release, digest, licenses in [
        ("rg", f"ripgrep-15.1.0-{target}", "BurntSushi/ripgrep/releases/download/15.1.0",
         rg_hash, ["COPYING", "LICENSE-MIT", "UNLICENSE"]),
        ("fd", f"fd-v10.3.0-{target}", "sharkdp/fd/releases/download/v10.3.0",
         fd_hash, ["LICENSE-MIT", "LICENSE-APACHE"]),
    ]:
        files = {f"{folder}/{name}": f"licenses/{tool}/{name}" for name in licenses}
        files[f"{folder}/{tool}"] = f"tools/{tool}"
        src = download(digest, f"https://github.com/{release}/{folder}.tar.gz")
        runtime_files(archive, src, files)


def package(target, out):
    CACHE.mkdir(parents=True, exist_ok=True)
    # 每次构建都使用全新的输出目录，避免已删除的入口残留在运行包。
    with tempfile.TemporaryDirectory(dir=CACHE.parent) as build:
        dist = Path(build) / "dist"
        subprocess.run(["npm", "run", "build", "--", "--outDir", str(dist)], cwd=HERE, check=True)
        bundled = Path(build) / "bundled"
        bundled_packages = set(json.loads(subprocess.check_output(
            ["node", "bundle-runtime.mjs", str(HERE), str(bundled)], cwd=HERE,
        )))
        archive_path = out / "pi.tar.gz"
        with archive_path.open("wb") as raw, \
                gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0, compresslevel=3) as gz, \
                tarfile.open(fileobj=gz, mode="w|") as archive:
            if target == "aarch64-apple-darwin":
                base = f"node-v{NODE}-darwin-arm64"
                src = download(MAC_SHA, f"https://nodejs.org/dist/v{NODE}/{base}.tar.gz")
                runtime_files(archive, src, {f"{base}/bin/node": "bin/node", f"{base}/LICENSE": "LICENSE-node"})
            elif target in ("x86_64-unknown-linux-musl", "x86_64-unknown-linux-gnu"):
                target = "x86_64-unknown-linux-musl"
                add_tree(archive, HERE / "licenses", Path("licenses"))
                with (HERE.parent.parent / "LICENSE").open("rb") as gpl:
                    add_file(archive, "licenses/GPL-3.0", os.fstat(gpl.fileno()).st_size, gpl)
                for digest, files in LINUX_LAYERS.items():
                    url = f"https://registry-1.docker.io/v2/library/node/blobs/sha256:{digest}"
                    runtime_files(archive, download(digest, url, registry=True), files)
            else:
                raise ValueError(f"尚未提供 {target} 的 Pi 运行时")
            search_tools(archive, target)
            add_tree(archive, dist, Path("dist"))
            with (HERE / "package.json").open("rb") as pkg:
                add_file(archive, "package.json", os.fstat(pkg.fileno()).st_size, pkg)
            packages = json.loads((HERE / "package-lock.json").read_text())["packages"]
            for name, meta in sorted(packages.items()):
                if not name or meta.get("dev") or meta.get("optional"):
                    continue
                path = HERE / name
                if not (path / "package.json").is_file():
                    raise ValueError(f"缺少 {name}，请运行 npm --prefix adapters/banzi-pi ci")
                add_tree(archive, path, Path(name), npm_package=name.rsplit("node_modules/", 1)[-1],
                         bundled=name in bundled_packages)
                if name in bundled_packages:
                    add_tree(archive, bundled / name, Path(name))
    (out / "pi.sha256").write_text(sha256(archive_path))


if __name__ == "__main__":
    package(sys.argv[1], Path(sys.argv[2]).resolve())
