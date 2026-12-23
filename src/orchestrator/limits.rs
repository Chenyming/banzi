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
