-- banzi 的 SQLite 结构,版本 1(方案第 8、9 节;方向第 2 节“存储”)。
-- 约定:
--   * 时间一律是 UTC 的 RFC 3339 文本;
--   * 运行时对象的对外 ID = 前缀 + 自增主键(t_ a_ s_ r_ n_ d_),见 src/ids.rs;
--   * 状态列存 serde 的 snake_case 名,与 orchestrator 里的枚举一一对应;
--   * 结构变化时新增 migrations(src/store/mod.rs 的 MIGRATIONS),不改已发布的版本。

CREATE TABLE devices (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL UNIQUE,
    token_hash  TEXT NOT NULL,            -- 只存哈希(N-SEC-1)
    created_at  TEXT NOT NULL,
    last_seen   TEXT,
    revoked_at  TEXT
);

CREATE TABLE tasks (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    team          TEXT NOT NULL,
    title         TEXT NOT NULL,
    prompt        TEXT NOT NULL,
    template      TEXT,
    driver        TEXT NOT NULL,          -- me | collab | superagent;默认 me,可切换(R-TASK-14)
    state         TEXT NOT NULL,          -- orchestrator::task::TaskState
    wait_reason   TEXT,                   -- 进入“等待我”的原因
    plan_approval INTEGER NOT NULL,
    plan_approved INTEGER NOT NULL DEFAULT 0,
    base_branches TEXT NOT NULL DEFAULT '{}',  -- JSON:路径名 → 任务创建时记录的基准分支(方案 5.3)
    overrides     TEXT NOT NULL DEFAULT '{}',  -- JSON:本次任务的临时配置修改(R-TEAM-6)
    wakeups       INTEGER NOT NULL DEFAULT 0,
    cost_usd      REAL NOT NULL DEFAULT 0,
    summary       TEXT,                   -- finish 的总结或 fail 的原因
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL,
    ended_at      TEXT
);
CREATE INDEX tasks_team_state ON tasks(team, state);

CREATE TABLE sessions (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    team              TEXT NOT NULL,
    member            TEXT NOT NULL,      -- 成员 ID;superagent 为 'superagent'
    instance          INTEGER,            -- 实例序号
    role              TEXT NOT NULL,      -- superagent | member | direct
    task_id           INTEGER REFERENCES tasks(id),
    engine            TEXT NOT NULL,
    engine_session_id TEXT,               -- 引擎自己的会话 ID,resume 用
    cwd               TEXT NOT NULL,
    title             TEXT,
    taken_over        INTEGER NOT NULL DEFAULT 0,  -- 会话级接管(R-AUTH-6)
    last_seq          INTEGER NOT NULL DEFAULT 0,
    activity          TEXT,               -- 当前活动:最近工具调用标题等(R-API-6)
    mcp_token_hash    TEXT,               -- `banzi mcp` 转接程序的会话凭据(方案 4.2)
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    closed_at         TEXT
);
CREATE INDEX sessions_task ON sessions(task_id);

-- 会话快照,按条目存(R-REC-1)。一个条目是合并后的一条 SessionEvent(同一消息的多个 chunk 合并)。
CREATE TABLE snapshot_entries (
    session_id INTEGER NOT NULL REFERENCES sessions(id),
    seq        INTEGER NOT NULL,          -- 条目最后一个事件的 seq
    event      TEXT NOT NULL,             -- JSON:event::SessionEvent
    PRIMARY KEY (session_id, seq)
) WITHOUT ROWID;

CREATE TABLE assignments (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       INTEGER NOT NULL REFERENCES tasks(id),
    member        TEXT NOT NULL,
    instance      INTEGER,                -- 排队时为空,分到实例后填
    session_id    INTEGER REFERENCES sessions(id),
    continue_of   INTEGER REFERENCES assignments(id),
    created_by    TEXT NOT NULL,          -- me | superagent
    state         TEXT NOT NULL,          -- orchestrator::assignment::AssignmentState
    wait_reason   TEXT,
    params        TEXT NOT NULL,          -- JSON:orchestrator::ops::AssignParams 原文
    workdir       TEXT,                   -- 路径名
    mode          TEXT,                   -- read | worktree | direct
    branch        TEXT,
    turns         INTEGER NOT NULL DEFAULT 0,
    report        TEXT,                   -- JSON:最后一次 report 的结构化结果
    commit_sha    TEXT,                   -- 自动提交(R-WS-3)
    merged_at     TEXT,
    created_at    TEXT NOT NULL,
    started_at    TEXT,
    ended_at      TEXT
);
CREATE INDEX assignments_task ON assignments(task_id);

CREATE TABLE tool_requests (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id       INTEGER NOT NULL REFERENCES tasks(id),
    assignment_id INTEGER NOT NULL REFERENCES assignments(id),
    tool          TEXT NOT NULL,
    args          TEXT NOT NULL,          -- JSON
    command       TEXT NOT NULL,          -- 实际执行的命令全文(转义后)
    state         TEXT NOT NULL,          -- queued | running | done | failed | timed_out | cancelled | interrupted
    exit_code     INTEGER,
    log_path      TEXT,
    created_at    TEXT NOT NULL,
    started_at    TEXT,
    ended_at      TEXT
);
CREATE INDEX tool_requests_assignment ON tool_requests(assignment_id);

-- 待处理项(R-API-5)。id 同时是 attention 资源的订阅游标来源之一。
CREATE TABLE attention (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    kind          TEXT NOT NULL,          -- router::attention::AttentionKind
    team          TEXT,
    task_id       INTEGER REFERENCES tasks(id),
    assignment_id INTEGER REFERENCES assignments(id),
    session_id    INTEGER REFERENCES sessions(id),
    payload       TEXT NOT NULL,          -- JSON:完整工具输入、问题文本、合并列表等
    options       TEXT NOT NULL,          -- JSON:可选项
    created_at    TEXT NOT NULL,
    resolved_at   TEXT,
    resolved_by   TEXT,                   -- 设备名、superagent 或 system(如会话结束自动失效)
    answer        TEXT                    -- JSON
);
CREATE INDEX attention_open ON attention(resolved_at) WHERE resolved_at IS NULL;

-- 业务事件表,追加式(R-REC-3、N-SEC-3)。seq 是 board / task:<id> / attention 资源的订阅游标。
CREATE TABLE events (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    ts            TEXT NOT NULL,
    kind          TEXT NOT NULL,          -- records::events::EventKind 的 snake_case 名
    actor         TEXT NOT NULL,          -- me | superagent | member | system
    team          TEXT,
    task_id       INTEGER,
    assignment_id INTEGER,
    session_id    INTEGER,
    data          TEXT NOT NULL           -- JSON
);
CREATE INDEX events_task ON events(task_id, seq);

-- 实例进程记录:重启后按进程号和启动时间清理残留(方案第 9 节恢复步骤 2)。
CREATE TABLE instances (
    team        TEXT NOT NULL,
    member      TEXT NOT NULL,
    idx         INTEGER NOT NULL,
    pid         INTEGER,
    started_at  TEXT,
    port_base   INTEGER,
    session_id  INTEGER REFERENCES sessions(id),
    PRIMARY KEY (team, member, idx)
) WITHOUT ROWID;

-- 直接写入的独占租约(方案 5.4,阶段 2b)。
CREATE TABLE leases (
    root_path     TEXT PRIMARY KEY,       -- 规范化后的绝对路径,跨项目组、跨任务唯一
    assignment_id INTEGER NOT NULL REFERENCES assignments(id),
    checkpoint    TEXT,                   -- 开始检查点(tree 对象)
    acquired_at   TEXT NOT NULL
) WITHOUT ROWID;

-- 熔断(方案第 10 节,阶段 2b)。只记录处于熔断状态的对象;手动重置即删除。
CREATE TABLE breakers (
    target      TEXT PRIMARY KEY,         -- member:<项目组>/<成员> 或 tool:<项目组>/<工具>
    reason      TEXT NOT NULL,
    opened_at   TEXT NOT NULL
) WITHOUT ROWID;

-- 意图日志:副作用按“先记录意图,再执行”(R-REC0-2)。执行完删除;重启后剩下的就是要核对的。
CREATE TABLE intents (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT NOT NULL,            -- worktree_add | auto_commit | merge | worktree_remove | prompt | …
    data        TEXT NOT NULL,            -- JSON
    created_at  TEXT NOT NULL
);
