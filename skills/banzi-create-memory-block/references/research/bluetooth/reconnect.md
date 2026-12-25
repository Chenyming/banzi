---
tags: [蓝牙, 重连]
scope: "demo-firmware 的 release/2.x 分支"
public_evidence: "示例提交 a1b2c3d 的 src/bt/link.c"
---

# 蓝牙重连入口

> 虚构示例，仓库、提交、符号和结论均用于演示。

示例维护线在收到唤醒事件后，由 `resume_link` 判断是否触发重连。

- 示例依据为 2026-12-15 核对的提交 `a1b2c3d`，文件 `src/bt/link.c` 中的 `resume_link`。
- 仅核对了静态调用关系，重连成功率和主线行为尚未验证。
