//! 熔断(方案第 10 节;R-BRK-1…3;阶段 2b)。达到阈值即停止、通知我、等我手动重置;
//! 不做冷却、试探、退避,不自动转派,不做卡住检测。
//!
//! | 对象 | 触发 | 熔断后 |
//! |---|---|---|
//! | 成员进程 | 时间窗内多次崩溃(默认 10 分钟 3 次)或启动失败 | 不再启动该成员;派给它的分派排队并注明原因 |
//! | 命令工具 | 时间窗内多次失败(默认 30 分钟 3 次;非零退出、超时) | 后续调用立即返回 `BreakerOpen` |
//!
//! 每次熔断:写 `BreakerOpened` 事件、`breakers` 表、`BreakerOpened` 待处理项、通知我一次、
//! 唤醒 superagent 一次(由它决定等待、改派或 ask_me)。
//! 失败次数从 `events` 表按时间窗数(`InstanceExited` / `ToolStateChanged`),不另存计数器。

use crate::config::BreakerWindow;
use crate::ids::TeamId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BreakerTarget {
    Member { team: TeamId, member: String },
    Tool { team: TeamId, tool: String },
}

impl BreakerTarget {
    /// `breakers.target` 列和 CLI `breakers reset <对象>` 的写法。
    pub fn key(&self) -> String {
        match self {
            BreakerTarget::Member { team, member } => format!("member:{team}/{member}"),
            BreakerTarget::Tool { team, tool } => format!("tool:{team}/{tool}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakerInfo {
    pub target: String,
    pub reason: String,
    pub opened_at: String,
}

/// 时间窗内的失败次数是否达到阈值。
pub fn should_open(window: &BreakerWindow, failures_in_window: u32) -> bool {
    failures_in_window >= window.count
}

impl super::Orchestrator {
    pub(super) fn member_failed(
        &self,
        task: &super::ops::TaskInfo,
        member: &str,
        reason: &str,
        startup: bool,
    ) -> crate::Result<()> {
        use crate::store::{
            Store,
            events::{Actor, BusinessEvent, EventKind},
        };
        use rusqlite::params;
        use serde_json::json;
        let window = self.config.current().global.breakers.member_crash;
        let target = format!("member:{}/{}", task.team, member);
        let since = (chrono::Utc::now() - chrono::Duration::minutes(window.window_minutes as i64))
            .to_rfc3339();
        let mut event = BusinessEvent::new(EventKind::InstanceExited, Actor::System);
        event.team = Some(task.team.clone());
        event.task = Some(task.id.clone());
        event.data = json!({"member":member,"failed":true,"startup":startup,"reason":reason});
        let opened=self.mutate(event,|tx|{
            let count:u32=tx.query_row("SELECT count(*) FROM events WHERE kind='instance_exited' AND team=? AND ts>=? AND json_extract(data,'$.member')=? AND json_extract(data,'$.failed')=1 AND seq>coalesce((SELECT max(seq) FROM events WHERE kind='breaker_reset' AND json_extract(data,'$.target')=?),0)",params![task.team.as_str(),since,member,target],|r|r.get(0))?;
            if !startup && !should_open(&window,count+1){return Ok(false);}
            let inserted=tx.execute("INSERT OR IGNORE INTO breakers(target,reason,opened_at) VALUES(?,?,?)",params![target,reason,chrono::Utc::now().to_rfc3339()])?>0;
            if inserted { let mut event=BusinessEvent::new(EventKind::BreakerOpened,Actor::System);event.team=Some(task.team.clone());event.task=Some(task.id.clone());event.data=json!({"target":target,"reason":reason});Store::append_event_on(tx,&event)?; }
            Ok(inserted)
        })?;
        if opened {
            self.task_attention(
                task,
                crate::router::attention::AttentionKind::BreakerOpened,
                "成员熔断",
                json!({"target":target,"reason":reason}),
                &[("reset", "重置")],
            )?;
        }
        Ok(())
    }
    pub(super) fn member_breaker(
        &self,
        team: &TeamId,
        member: &str,
    ) -> crate::Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .store
            .conn()
            .query_row(
                "SELECT reason FROM breakers WHERE target=?",
                [format!("member:{team}/{member}")],
                |r| r.get(0),
            )
            .optional()?)
    }
}
