# 记忆工作台排障

先记录项目组、实际接收岗位、时间和现象。按需补充任务及工作轮次、会话及投递轮次、块名和相对键、草稿 ID 及修订号。以下示例使用项目组 `demo`、块 `research`、条目 `bluetooth/reconnect.md`。替换示例值，沿用已确认的配置和数据目录。

## 查不到块、条目或注入记录

先区分查询入口。会话工具 `memory_list` 列出当前岗位可见的块，CLI 的 `banzi memory blocks demo` 查项目组挂载，`banzi memory list demo` 查本组草稿箱。以下命令用 `jq` 只显示定位信息，避免贴出完整正文、仓库地址或主机目录。

```sh
banzi --json memory blocks demo | jq '{mounted,drafts,unresolved}'
banzi --json memory describe demo research | jq '{backend,branch,readable,propose,missing_rules,match_enabled,match_error,error}'
banzi --json memory search demo '重连' --block research --prefix bluetooth/ | jq '{total,incomplete,next_cursor}'
banzi --json memory read demo research bluetooth/reconnect | jq '{key,entry_version,commit,banzi_archived}'
```

- **整块缺失**　先区分已登记、已挂载和岗位可见。项目组省略清单时默认挂载 `team:demo`、`tasks:demo`、`global`，显式列表替换默认值，`[]` 禁用。对照本轮 `memory_list`、岗位 `memory_blocks`、任务创建时的模板上限与当前任务设置。分派按接收方检查。不可见和不存在都可能返回 `-32003`。
- **登记或重载失败**　用 `banzi config check` 查磁盘配置，核对最近一次重载及 `broken_teams`。检查来源之间的真实路径、配置和私有目录、提示词文件、Git 管理目录和 `authority` 是否重叠。配置目录内只允许显式相对路径登记独立的只读资料子目录。核对 Git 地址、短分支名和父目录链接，不修改缓存指向。
- **搜不到条目**　看 `incomplete` 和分页游标。`--archived` 只查已废弃条目。`missing_rules` 表示缺说明或说明不可读。`search_only` 默认只给简介。单篇超过 256 KiB 时可能返回 `too_large`，没有全文读取凭据。
- **编号未命中**　直接按键试读，再查说明的 `match.patterns`、`match.lookup` 及 `match_enabled`。来源绑定或声明改变后由用户重新核对版本。目录引用须以 `/` 结尾，带空格的条目用 `@memory:{research/蓝牙 回连.md}`。转义、行内代码和围栏中的例子不展开。

普通会话可按会话 ID 查最近的参考事件。过滤结果为空时先核对历史分页、会话和当前轮次。

```sh
banzi --json sessions log s_19 | jq '.entries[] | select(.event.type=="memory_reference") | {seq,turn_id,ref:(.event | {action,coverage,block,key,entry_version,delivery_id,call_id})}'
```

同轮同版本的重复注入可能合并。只有本轮同一条目版本的 `injected` 或 `read` 且 `coverage=full` 才能作为 Agent 修订基线。`memory_describe`、标题、摘录、前一轮或用户在 CLI 的读取都不算。若工具提示须完整读取，先查本轮投递状态和条目版本，必要时由当前 Agent 用 `memory_read` 重新核对。引用事件不能证明模型采用了内容。

## 草稿、基线和共享发布

```sh
banzi --json memory list demo | jq '{total,items:[.items[]|{proposal_id,revision,status,sensitive}]}'
banzi --json memory list demo --status discarded | jq '{total,next_cursor}'
```

- **投稿缺失**　带队人没有 `memory_propose`，目录块和任务记录只读。核对可提议目标、用户本轮明确要求或本次工作轮次的实际分派。用 `banzi memory list demo --task t_7 --cycle 2` 限定来源。待审稿只在本组可见，正式检索不会返回它。
- **修改冲突**　用 `banzi memory draft demo <草稿ID>` 查当前修订。`revision_changed` 表示草稿已变，`entry_changed` 需核对正式条目与同键候选。`banzi memory diff demo <草稿ID> <修订号>` 比较原基线、最新正式正文和候选。查看差异不会推进基线。由用户处理冲突后再更新基线、重新预览。`binding_changed` 先核对来源，`preview_stale` 不沿用旧凭据。
- **字段未清空**　编辑同一稿时省略 `content`、`tags`、`scope`、`public_evidence` 会沿用原值。清除标签传 `[]`，清除范围或公开依据传空串。`discarded` 只留操作记录，工作台按保留的来源、编号和丢弃时间查找，不能再按块、键或条目版本筛选。
- **发布出现提醒**　草稿的 `sensitive` 可命中私有依据。对照归档预览的 `publication.files[].sensitive` 检查最终公开内容。疑似凭据仅提示，未命中也不能保证安全。共享正文、路径、索引和 YAML 中的本组私有引用或内部路径仍会阻止发布。

## 管理员会话与手动 Dreaming

```sh
banzi --json memory curator demo | jq '{configured,session,turn,last_seq,stopping,archive_error}'
banzi --json memory reviews demo research bluetooth/reconnect | jq 'map({key,entry_version,checked,verified})'
```

- `curator` 查询不会启动会话。首次发送若仅核准部分材料，原稿仍留在发起窗口。状态刷新失败时先重试读取，确认 `session` 后再发送。真实跨窗口切换时保留旧输入，不能自动转发到新会话。
- 只订阅活动的 `memory_curator:<组>:<会话>`。若 `-32602` 明确提示游标超过末尾，核对同一实例后点「重试」，从 0 重读，避免拼接旧展示内容。已结束的管理员会话不重订。检查本组草稿和脱敏档案，避免重发。
- 手动 Dreaming 核对本批选择的权限、版本与 `progress`。`authority` 仅在用户选用后生效。示例条目对应独立快照 `bluetooth/reconnect.json`，其 `key` 为 `bluetooth/reconnect`，需含版本和依据。检查过期、疑似凭据、来源与版本是否匹配，Git 块还要核对远端同步。检查过不等于已核实。

## 归档中断与 Git 同步

1. 用 `banzi --json memory describe demo research` 在本机核对 `binding`、`commit`、`pending` 和 `sync`。没有本地副本时确认远端实际状态。`can_initialize` 只表示可申请预览，远端失联或曾同步的分支消失时不初始化。
2. `memory blocks` 的 `unresolved` 或管理员的 `archive_error` 非空时先保留现场。经用户授权，用 `banzi memory request reconcile '{"team":"demo"}'` 核对本组记忆发布和管理员档案。它可能补齐已落地的回执，不重发消息、不重写工作树、不重置暂存区或推送。
3. 分支已推进、文件或索引不一致时，记下报告的块、分支、预期提交和相对路径。先备份其他改动，在正确仓库用 `git diff <提交> -- <路径>` 和 `git diff --cached <提交> -- <路径>` 分别核对。由维护者处理差异后再核对，避免整库重置。任务成果发布中断另查 `tasks check-archive`，先核实公共目标和同目录的 `.banzi-publish-` 保留文件。
4. `archived` 只确认本地归档。另查 `push_state` 和 `sync.sync_state`。`memory fetch` 可能快进工作树，先征得授权。分叉时预览合并并核实双方提交。推送预览覆盖同分支全部待推历史，包括后来删除的内容。`sensitive=null` 表示未完成检查。推送须由用户单独确认，不自动强推或重放整批操作。
