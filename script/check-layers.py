#!/usr/bin/env python3
"""检查模块依赖顺序(src/lib.rs 文档里的那张表)。

每个模块只能依赖排在它前面的模块(同一行内从左到右)。测试代码和注释不算。
用法:python3 script/check-layers.py   # 有违反时以非零状态退出
"""
import glob
import os
import re
import sys

ORDER = [
    ["error", "ids", "paths", "wire"],
    ["config", "event"],
    ["store"],
    ["engine"],
    ["records", "workspace", "skills", "memory", "notify"],
    ["host"],
    ["router"],
    ["orchestrator"],
    ["tools"],
    ["api"],
    ["gateway", "daemon"],
    ["acp_bridge", "cli"],
]
RANK = {name: index for index, name in enumerate(m for row in ORDER for m in row)}

root = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "src")
violations = []
unknown = set()
for path in sorted(glob.glob(os.path.join(root, "**", "*.rs"), recursive=True)):
    rel = os.path.relpath(path, root)
    module = rel.split(os.sep)[0].removesuffix(".rs")
    with open(path, encoding="utf-8") as file:
        full_source = file.read()
    if rel != "acp_bridge.rs" and re.search(r"\bagent_client_protocol_schema\b", full_source):
        violations.append(f"{rel}: ACP schema 只能由 acp_bridge 导入")
    if module in ("lib", "main"):
        continue
    if module not in RANK:
        unknown.add(module)
        continue
    source = full_source.split("#[cfg(test)]")[0]
    code = "\n".join(
        line for line in source.splitlines() if not line.lstrip().startswith("//")
    )
    for dep in sorted(set(re.findall(r"crate::([a-z_]+)", code))):
        if dep in RANK and dep != module and RANK[dep] > RANK[module]:
            violations.append(f"{rel}: {module} 不能依赖 {dep}")

for module in sorted(unknown):
    violations.append(f"模块 {module} 不在依赖顺序表里:请同时更新 src/lib.rs 和本脚本")
for line in violations:
    print(line)
sys.exit(1 if violations else 0)
