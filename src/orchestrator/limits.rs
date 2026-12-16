//! 任务卡在首次进入看板时计数，绑定执行人不重复计数。
use crate::{Error, Result};
use rusqlite::Connection;

pub(super) fn validate(turns: u32, cards: u32) -> Result<()> {
    if turns == 0 || cards == 0 {
        return Err(Error::InvalidParams("轮次和卡片上限必须大于零".into()));
    }
    Ok(())
}

pub(super) fn check_new_card(tx: &Connection, task: i64) -> Result<()> {
    let (used, max): (u32, u32) = tx.query_row(
        "SELECT used,max_cards FROM card_counts JOIN tasks USING(id) WHERE id=?",
        [task],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if used >= max {
        return Err(Error::LimitExceeded(format!(
            "任务卡已达上限 {max}，请在任务设置中提高上限"
        )));
    }
    Ok(())
}

pub fn effective_turn_limit(task: u32, card: Option<u32>) -> u32 {
    card.map_or(task, |value| value.min(task))
}

impl super::Orchestrator {
    pub(super) fn notify_card_limit(&self, id: &crate::ids::TaskId) {
        // 通知失败不能让已持久化的卡片被调用方误判为未受理。
        if let Ok(task) = self.task_info(id)
            && task.card_count == task.max_cards
            && let Err(e) = self.task_attention(
                &task,
                crate::router::attention::AttentionKind::TaskWaiting,
                "任务卡已达上限，可在任务设置中调整。已受理的卡片继续执行。",
                serde_json::json!({"max_cards":task.max_cards}),
                &[("ack", "已读")],
            )
        {
            tracing::warn!(%e,"任务上限通知失败");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_limit_cannot_raise_task_default() {
        assert_eq!(effective_turn_limit(50, None), 50);
        assert_eq!(effective_turn_limit(50, Some(10)), 10);
        assert_eq!(effective_turn_limit(12, Some(20)), 12);
        assert!(validate(0, 20).is_err());
    }
}
