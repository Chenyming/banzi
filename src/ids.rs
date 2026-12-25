//! 各种 ID 的新类型,避免把任务 ID 当成分派 ID 传。
//!
//! 运行时对象的 ID 是 `前缀 + SQLite 自增序号`(如 `t_12`、`a_7`、`s_42`),短、可读、
//! 能在 CLI 里手敲。配置对象(项目组、成员、路径、工具)的 ID 就是配置里写的名字。

use crate::error::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

pub fn parse_seq(value: &str, prefix: &str) -> Result<i64> {
    value
        .strip_prefix(prefix)
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|n| *n > 0 && value == format!("{prefix}{n}"))
        .ok_or_else(|| Error::InvalidParams(format!("无效 ID: {value}")))
}

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }
        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }
    };
    ($(#[$doc:meta])* $name:ident, $prefix:literal) => {
        string_id!($(#[$doc])* $name);
        impl $name {
            pub const PREFIX: &'static str = $prefix;
            /// 由 SQLite 自增序号生成。
            pub fn from_seq(seq: i64) -> Self {
                Self(format!("{}{}", $prefix, seq))
            }
        }
    };
}

string_id!(
    /// 项目组名(配置里的 `name`)。
    TeamId
);
string_id!(
    /// 成员 ID(配置里 `[[members]]` 的 `id`),如 `server-dev`。superagent 固定为 `superagent`。
    MemberId
);
string_id!(
    /// 登记路径的名字(`[roots.<名字>]`)。
    RootId
);
string_id!(
    /// 任务。
    TaskId,
    "t_"
);
string_id!(
    /// 分派:驱动方交给某个成员实例的子任务。
    AssignmentId,
    "a_"
);
string_id!(
    /// banzi 会话(不是引擎自己的会话 ID,后者存在 `sessions.engine_session_id` 里供 resume)。
    SessionId,
    "s_"
);
string_id!(
    /// 命令工具请求。
    ToolRequestId,
    "r_"
);
string_id!(
    /// 成员发给驱动方的委派请求。
    DelegationId,
    "c_"
);
string_id!(
    /// 待处理项(App 中的“需要我处理”)。
    AttentionId,
    "n_"
);
string_id!(
    /// 设备。
    DeviceId,
    "d_"
);

impl MemberId {
    pub const CURATOR: &'static str = "memory_curator";
    pub const SUPERAGENT: &'static str = "superagent";

    pub fn superagent() -> Self {
        Self(Self::SUPERAGENT.to_owned())
    }
}

/// Host 内部进程标识。普通成员固定使用一个槽位，superagent 按任务区分槽位。
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub struct InstanceId {
    pub member: MemberId,
    /// 普通成员固定为 1，superagent 从 1 开始分配。
    pub index: u32,
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.member == MemberId::superagent() {
            write!(f, "{}-{}", self.member, self.index)
        } else {
            self.member.fmt(f)
        }
    }
}
