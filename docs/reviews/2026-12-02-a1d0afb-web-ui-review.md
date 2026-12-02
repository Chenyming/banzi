# Web UI 实现代码审核报告：`a1d0afb`（Banzi Web Console）

- **审核提交**：`a1d0afbbec54082f83ed70170ce9345f9a1630dd`（*Add Banzi web console*，33 个文件，+8,906 行）
- **审核日期**：2026-12-02
- **审核范围**：`web/src/` 全部源码、`web/package.json`、`web/vite.config.ts` 及与后端协议 v9（`src/api/`）、GUI 规格（`docs/gui-spec.md` v0.15）的对齐核查。
- **验证说明**：本次为静态全量代码审核；当前云端沙箱未安装 `web/node_modules`，未执行 `npm run build` / `npm test` / `npm run test:e2e`。

---

## 1. 总体评价

本次提交完成了完整的 React + TypeScript + Vite Web 控制台首版，整体工程质量与设计还原度都很高：
- **协议 v9 对接准确**：`hello` 握手版本校验、`subscribe`/`unsubscribe` 游标同步、`sessions/event` / `sessions/turn_state` / `attention/*` 增量流、结构化 `proposed_diff` 与 `QuestionOption` 均与后端契约一致。
- **视觉与交互落地扎实**：完整实现方向 A 的 One Dark / One Light 色板、Radix 非原生 `Select`（`Picker`）/`Dialog`/`Tabs`、`@tanstack/react-virtual` 虚拟滚动消息流、Unified/Split Diff 与行级批注、离线草稿持久化及 Playwright 端到端测试（`web/tests/daemon.e2e.mjs`）。

---

## 2. 审核问题与修改建议

### P1（高优先级：逻辑缺陷与安全边界）

#### 1. 断线重连 2 次失败后永久锁死在 `network` 态，网络恢复或切回前台无法自动重连
- **位置**：`web/src/protocol/connection.ts:120-126`、`213-222`；`web/src/store/index.ts:89-90`
- **现象与影响**：
  - `onclose` 在 `this.failures >= 2` 时进入 `network` 静态错误态并停止调度重连定时器。
  - `window` 的 `online` 和 `document` 的 `visibilitychange` 监听均调用 `connection.retry()`（`manual = false`），但 122 行 `if (this.phase !== 'retrying' && !(manual && this.phase === 'network')) return` 会直接拦截非手动重试。
  - 实际使用中，手机锁屏切回或 Wi-Fi 闪断超过几秒（连续 2 次握手失败）后，即使网络已恢复或用户切回标签页，页面仍永久停留在 `network` 错误横幅，必须手动点击“立即重试”。
- **修改建议**：
  - 区分“首次登录握手失败”和“已建立会话后的断线重连”；
  - 在 `online` / `visibilitychange` 回调中允许从 `network` 态触发一次温和重连（重置 `failures` 或将自动退避上限设为 30–60s），避免永久卡死。

#### 2. `applyFrames` 要求 `seq` 严格 `+1` 连续，导致流式回复被后台事件硬拆成多条气泡
- **位置**：`web/src/protocol/transcript.ts:48-72`
- **现象与影响**：
  - 流式 `assistant_delta` / `thought_delta` 合并条件写死了 `last?.frame.seq === previousCursor && frame.seq === previousCursor + 1`。
  - 只要流式输出过程中穿插了任何被 48–63 行 `continue` 跳过的非展示帧（如 `usage_updated`、`settings_changed`），下一条增量文本帧就会因 `seq` 不满足 `+1` 而被拆分为一条新的独立消息气泡。
- **修改建议**：
  - 移除 `seq === previousCursor + 1` 硬约束，改为判断：上一条可见行与当前帧类型同为 `assistant_delta` 或 `thought_delta`，且 `turn_id`、`source`、`assignment` 一致时即合并追加文本。

#### 3. `RichText` 的 Markdown 链接未显式校验 URL 协议白名单
- **位置**：`web/src/components/content.tsx:52-57`
- **现象与影响**：
  - 自定义 `a` 组件在 `pathFrom` 返回 `undefined` 后直接透传 `<a href={href} ...>`，仅隐式依赖 `react-markdown` 默认 URL 转换而未做显式协议白名单拦截；且 `target="_blank"` 仅写了 `rel="noreferrer"`。
- **修改建议**：
  - 在 `a` 组件中显式仅允许 `https:`、`http:`、`mailto:` 及页内 `#` 锚点，其余协议降级为纯文本 `<span>`；外部链接统一使用 `rel="noopener noreferrer"`。

#### 4. `AttentionCard` 存在误提交拒绝理由与带选项提问缺少自由输入的问题
- **位置**：`web/src/components/attention.tsx:82`、`155-176`
- **现象与影响**：
  - 82 行无条件组装 `{ option, text: text.trim() || undefined }`：在 `permission` / `plan_approval` 卡片中，若用户先在“拒绝理由”框填了文字后改点“允许执行 / 批准计划”，该段文字仍会随 `allow` / `approve` 一起提交并记入审计结果。
  - 173 行仅在 `(item.kind === 'question' && options.length === 0)` 时显示文本回复框；当 Agent 提问给出结构化 `options` 时，用户没有“其他 / 自定义回复”的输入入口。
- **修改建议**：
  - `permission` / `plan_approval` 仅在 `deny` / `reject` 时附带拒绝理由；
  - 带 `options` 的 `question` 提供可选的自定义文本回复框，提交自由文本时确保不传 `option`（传 `undefined`），契合后端协议 v9 中 `option` 优先于 `text` 的规则。

---

### P2（中优先级：性能、状态边界与设计对齐）

#### 5. `SourceCode` 按行逐行高亮：跨行语法错乱且大文件切换软换行阻塞主线程
- **位置**：`web/src/components/content.tsx:82-93`
- **现象与影响**：
  - 对文件 `split('\n')` 后在渲染循环内逐行调用 `highlight.highlight(line, { language })`，会导致多行注释（`/* ... */`）、多行字符串与 Rust 原始字符串高亮失效；
  - 高亮结果未放入 `useMemo`，每次切换“软换行”或组件重渲染时，最高 1MB 的文件都会同步重跑数千次语法高亮，造成主线程明显卡顿。
- **修改建议**：
  - 使用 `useMemo(..., [text, language])` 缓存高亮结果，并优先对整段源码做一次高亮后再按行切分渲染（或至少按块缓存）。

#### 6. `ExecutionTree` 终态仍每秒全树重渲染；多处 Zustand selector 内联 `Date.now()`
- **位置**：`web/src/pages/task.tsx:31-35`、`146`；`web/src/App.tsx:203`；`web/src/pages/board.tsx:52, 123`
- **现象与影响**：
  - `ExecutionTree` 无论任务是否已终态，均无条件运行 `setInterval(..., 1000)` 触发整棵执行树每秒重渲染；
  - 4 处 `useData(useShallow(... Date.now() - Date.parse(item.resolution.at) < 120_000))` 在无新事件推送时不会到点自动清除 120 秒前的已处理项，而在高频 `sessions/event` 推送时每次 store 更新都会重复扫描 `Object.values(s.attention)`。
- **修改建议**：
  - `ExecutionTree` 仅在存在非终态分派或运行中工具请求时启动 1s 定时器；
  - 已处理待办的 120 秒保留期统一在 store 中按定时/懒清理维护，避免在组件 selector 内直接调用 `Date.now()`。

#### 7. `SessionPanel` 草稿未随 `draftKey` 同步，模块级滚动位置缓存无上限
- **位置**：`web/src/components/session.tsx:17`、`149-150`
- **现象与影响**：
  - `draft` 仅在组件挂载时通过 `useState(() => getDraft(draftKey))` 初始化，若 `serverId` 变更或未触发重新挂载会导致草稿错位；
  - `scrollPositions = new Map<string, number>()` 在长时间多任务切换中只增不减。
- **修改建议**：
  - 增加 `useEffect(() => setDraft(getDraft(draftKey)), [draftKey])`，并对 `scrollPositions` 增加简单容量上限（如保留最近 100 条）。

#### 8. 与 `docs/gui-spec.md` v0.15 的功能缺口（待确认排期）
- **会话 Fork 入口未接入**：`web/src/protocol/types.ts:165` 已声明 `capabilities.fork`，但 `SessionPanel` 未提供 Fork 操作按钮。
- **驱动切换仅支持 `me` ↔ `collab`**：`web/src/pages/task.tsx:218` 与 `web/src/pages/forms.tsx:76-81` 未暴露 `superagent` 全托管选项（仅模板可隐式指定）。
- **`Changes` 续接分派定位**：`web/src/components/changes.tsx:97-98` 按 `branch` 去重保留最新分派，若从外部带旧分派 ID（`initialAssignment`）进入，会匹配失败并回退到 `eligible[0]`。

---

### P3（低优先级：交互与工程细节）

#### 9. “任务操作”使用原生 `<details>` 下拉，选择操作或点击空白处不会自动收起
- **位置**：`web/src/pages/task.tsx:176-184`
- **说明**：其余下拉均已统一使用 Radix `Select`（`Picker`），但“任务操作”仍使用 `<details className="task-operations">`，点击菜单项打开 Modal 后 `<details>` 仍保持展开，且无法通过 `Esc` 或点击外部关闭。建议改为 Radix DropdownMenu/Popover 或在点击按钮时主动关闭。

#### 10. Tailwind CSS v4 依赖精简评估
- **位置**：`web/package.json`、`web/src/styles/app.css:1`
- **说明**：引入了 `tailwindcss` v4 与 `@tailwindcss/vite`，但组件几乎全部使用 `app.css` 中的自定义语义类名而非 Tailwind utility class；若仅用作 Preflight reset，可评估移除以精简构建依赖。

---

## 3. 建议补充的测试（`web/tests/protocol.test.ts`）

1. **`applyFrames` 增量合并回归**：在连续两帧 `assistant_delta` 之间插入 `usage_updated` / `settings_changed`，验证合并为单条消息而非拆成两条。
2. **`Connection` 断线重连状态机**：模拟已建立连接后连续 2 次握手失败进入 `network`，随后触发 `online` / `visibilitychange`，验证能够自动恢复重连。
3. **`AttentionCard` 提交流程**：验证 `permission` 先填拒绝理由再点 `allow` 时不附带拒绝理由，以及带选项 `question` 的自定义文本回复不携带 `option`。
