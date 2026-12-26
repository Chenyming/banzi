//! 方法名和通知名(客户端协议 `docs/api/README.md`)。CLI、桥接、分发、接口文档都引用这里的常量。

// ---- 握手 ----
pub const HELLO: &str = "hello";

// ---- 订阅 ----
pub const SUBSCRIBE: &str = "subscribe";
pub const UNSUBSCRIBE: &str = "unsubscribe";

// ---- 项目组 ----
pub const TEAMS_LIST: &str = "teams/list";
pub const TEAMS_GET: &str = "teams/get";
pub const TEAMS_WORKTREES: &str = "teams/worktrees";
pub const ROLES_INSTANCES: &str = "roles/instances";
pub const ROLES_RELOAD: &str = "roles/reload";
/// [补] `banzi teams check` 在 daemon 运行时用它拿引擎自检结果;daemon 没运行时 CLI 本地校验。
pub const TEAMS_CHECK: &str = "teams/check";

// ---- 任务 ----
pub const TASKS_SETTINGS: &str = "tasks/settings";
pub const TASKS_CREATE: &str = "tasks/create";
pub const TASKS_LIST: &str = "tasks/list";
pub const TASKS_GET: &str = "tasks/get";
pub const TASKS_CANCEL: &str = "tasks/cancel";
pub const TASKS_TAKE_OVER: &str = "tasks/take_over";
pub const TASKS_HAND_OVER: &str = "tasks/hand_over";
pub const TASKS_SAVE_TEMPLATE: &str = "tasks/save_template";
pub const TASKS_TRACE: &str = "tasks/trace";
pub const TASKS_EXPORT: &str = "tasks/export";
/// [补] `banzi recover <任务>`(R-REC0-4)。
pub const TASKS_RECOVER: &str = "tasks/recover";
/// [补] `banzi tasks archive`(R-WS-10)。
pub const TASKS_ARCHIVE: &str = "tasks/archive";

// ---- 编排(与 superagent 的 MCP 工具同名同参;MCP 工具名是去掉 `tasks/` 前缀的部分)----
pub const TASKS_REVIEW_DELIVERY: &str = "tasks/review_delivery";
pub const TASKS_UPDATE_CARD_BRIEF: &str = "tasks/update_card_brief";
pub const TASKS_ASSIGN: &str = "tasks/assign";
pub const TASKS_SEND_MESSAGE: &str = "tasks/send_message";
pub const TASKS_CANCEL_TOOL: &str = "tasks/cancel_tool";
pub const TASKS_CANCEL_ASSIGNMENT: &str = "tasks/cancel_assignment";
pub const TASKS_STATUS: &str = "tasks/status";
pub const TASKS_GET_RESULT: &str = "tasks/get_result";
pub const TASKS_READ_TRANSCRIPT: &str = "tasks/read_transcript";
pub const TASKS_WORKTREE_STATUS: &str = "tasks/worktree_status";
pub const TASKS_WORKTREE_CHANGES: &str = "tasks/worktree_changes";
pub const TEAMS_TOOLS: &str = "teams/tools";
pub const TEAMS_TOOL_READ: &str = "teams/tool_read";
pub const TEAMS_TOOL_WRITE: &str = "teams/tool_write";
pub const TEAMS_TOOL_CHANGES: &str = "teams/tool_changes";
pub const TEAMS_COMMIT_TOOLS: &str = "teams/commit_tools";
pub const TEAMS_META_CHANGES: &str = "teams/meta_changes";
pub const TEAMS_COMMIT_META: &str = "teams/commit_meta";
pub const TASKS_REOPEN: &str = "tasks/reopen";
pub const TASKS_ADD_REQUIREMENT: &str = "tasks/add_requirement";
pub const TASKS_PROMPT_MEMBER: &str = "tasks/prompt_member";
pub const TASKS_CHECK_ARCHIVE: &str = "tasks/check_archive";
pub const TASKS_PUBLISH_PREVIEW: &str = "tasks/publish_preview";
pub const TASKS_PUBLISH: &str = "tasks/publish";
pub const TASKS_COMMIT_WORKTREE: &str = "tasks/commit_worktree";
pub const TASKS_FINISH: &str = "tasks/finish";
pub const TASKS_FAIL: &str = "tasks/fail";

// ---- 待处理项 ----
pub const ATTENTION_LIST: &str = "attention/list";
pub const ATTENTION_ANSWER: &str = "attention/answer";

// ---- 总览 ----
pub const BOARD_GET: &str = "board/get";

// ---- 会话 ----
pub const SESSIONS_LIST: &str = "sessions/list";
pub const SESSIONS_CREATE: &str = "sessions/create";
pub const SESSIONS_GET: &str = "sessions/get";
pub const SESSIONS_HISTORY: &str = "sessions/history";
pub const SESSIONS_PROMPT: &str = "sessions/prompt";
pub const SESSIONS_CANCEL: &str = "sessions/cancel";
pub const SESSIONS_CLOSE: &str = "sessions/close";
pub const SESSIONS_REOPEN: &str = "sessions/reopen";
pub const SESSIONS_SET_MODEL: &str = "sessions/set_model";
pub const SESSIONS_SET_MODE: &str = "sessions/set_mode";
/// [补] 会话中途换思考深度(引擎有 `set_thinking` 能力时可用)。
pub const SESSIONS_SET_THINKING: &str = "sessions/set_thinking";
pub const SESSIONS_RENAME: &str = "sessions/rename";
pub const SESSIONS_TAKE_OVER: &str = "sessions/take_over";
pub const SESSIONS_HAND_BACK: &str = "sessions/hand_back";

// ---- 工作区 ----
pub const WORKSPACE_BROWSE: &str = "workspace/browse";
pub const FILES_READ: &str = "files/read";

// ---- 记忆 ----
pub const MEMORY_BLOCKS: &str = "memory/blocks";
pub const MEMORY_DESCRIBE: &str = "memory/describe";
pub const MEMORY_SEARCH: &str = "memory/search";
pub const MEMORY_BROWSE: &str = "memory/browse";
pub const MEMORY_READ: &str = "memory/read";
pub const MEMORY_PUSH: &str = "memory/push";
pub const MEMORY_BRANCHES: &str = "memory/branches";
pub const MEMORY_REGISTER: &str = "memory/register";
pub const MEMORY_MOUNTS: &str = "memory/mounts";
pub const MEMORY_CONFIGURE: &str = "memory/configure";
pub const MEMORY_REVIEWS: &str = "memory/reviews";
pub const MEMORY_HISTORY: &str = "memory/history";
pub const INBOX_LIST: &str = "memory/inbox_list";
pub const INBOX_READ: &str = "memory/inbox_read";
pub const INBOX_ARCHIVE: &str = "memory/inbox_archive";
pub const INBOX_DISCARD: &str = "memory/inbox_discard";
pub const PROMPTS_PREVIEW: &str = "prompts/preview";
pub const PROMPTS_GET: &str = "prompts/get";
pub const PROMPTS_SAVE: &str = "prompts/save";
pub const SKILLS_CATALOG: &str = "skills/catalog";
pub const SKILLS_REFRESH: &str = "skills/refresh";
pub const SKILLS_READ: &str = "skills/read";

// ---- 熔断 ----
pub const BREAKERS_LIST: &str = "breakers/list";
pub const BREAKERS_RESET: &str = "breakers/reset";

// ---- [补] 设备(只允许本机 socket 调用;开发计划阶段 1“banzi 协议:…设备”)----
pub const DEVICES_ADD: &str = "devices/add";
pub const DEVICES_LIST: &str = "devices/list";
pub const DEVICES_REVOKE: &str = "devices/revoke";

// ---- 服务管理（重启仅限本机）----
/// `banzi restart [--drain]`(R-REC0-5)。
pub const DAEMON_RESTART: &str = "daemon/restart";
/// CLI 和已授权的 Web 客户端手动加载配置。
pub const DAEMON_RELOAD: &str = "daemon/reload";

// ---- 配置编辑 ----
pub const CONFIG_INDEX: &str = "config/index";
pub const CONFIG_SCHEMA: &str = "config/schema";
pub const CONFIG_READ: &str = "config/read";
pub const CONFIG_RENDER: &str = "config/render";
pub const CONFIG_SAVE: &str = "config/save";
pub const CONFIG_CHECK: &str = "config/check";
pub const CONFIG_MODELS: &str = "config/models";

// ---- [补] 工具转接(只允许 `banzi mcp` 转接程序调用;只承载 agent 对 banzi 工具的调用,方案 4.2)----
/// params: `{ "message": <MCP JSON-RPC 帧> }` → result: `{ "message": <应答帧或 null> }`。
pub const MCP_MESSAGE: &str = "mcp/message";

// ---- 通知(服务端 → 客户端)----
pub const N_SESSIONS_EVENT: &str = "sessions/event";
pub const N_SESSIONS_CHANGED: &str = "sessions/changed";
pub const N_SESSIONS_TURN_STATE: &str = "sessions/turn_state";
pub const N_ATTENTION_ADDED: &str = "attention/added";
pub const N_ATTENTION_RESOLVED: &str = "attention/resolved";
pub const N_BOARD_UPDATED: &str = "board/updated";
/// [补] 任务树变化;订阅 `task:<id>` 后收到,客户端收到后按需 `tasks/get`。
pub const N_TASKS_UPDATED: &str = "tasks/updated";
pub const N_CONFIG_CHANGED: &str = "daemon/config_changed";
pub const TASKS_CONTROL_CARD: &str = "tasks/control_card";
pub const SESSIONS_MODELS: &str = "sessions/models";

// v38 项目组私有草稿、Git 确认和管理员会话。
pub const MEMORY_INBOX_SAVE: &str = "memory/inbox_save";
pub const MEMORY_INBOX_DIFF: &str = "memory/inbox_diff";
pub const MEMORY_INBOX_PREVIEW: &str = "memory/inbox_preview";
pub const MEMORY_REFRESH_BASELINE: &str = "memory/refresh_baseline";
pub const MEMORY_FETCH: &str = "memory/fetch";
pub const MEMORY_INITIALIZE_PREVIEW: &str = "memory/initialize_preview";
pub const MEMORY_INITIALIZE: &str = "memory/initialize";
pub const MEMORY_MERGE_PREVIEW: &str = "memory/merge_preview";
pub const MEMORY_MERGE: &str = "memory/merge";
pub const MEMORY_PUSH_PREVIEW: &str = "memory/push_preview";
pub const MEMORY_RECONCILE: &str = "memory/reconcile";
pub const MEMORY_CURATOR_GET: &str = "memory/curator_get";
pub const MEMORY_CURATOR_PREVIEW: &str = "memory/curator_preview";
pub const MEMORY_CURATOR_SEND: &str = "memory/curator_send";
pub const MEMORY_CURATOR_NEW: &str = "memory/curator_new";
pub const MEMORY_CURATOR_STOP: &str = "memory/curator_stop";
pub const MEMORY_CURATOR_CLOSE: &str = "memory/curator_close";
pub const MEMORY_DREAMING: &str = "memory/dreaming";
