//! 只在成员首次上报时写 Git。重启核对与用户确认都只读工作树。
use super::assignment::AssignmentState as AS;
use super::db::{id, name};
use super::*;
use crate::Error;
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use crate::workspace::{git, worktree};
use rusqlite::params;
use serde_json::{Value, json};

impl Orchestrator {
    pub(super) async fn commit_report(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        generation: i64,
        report: &ReportParams,
        state: AS,
    ) -> Result<(i64, Option<String>)> {
        let card = self
            .board_plan(&task.id)?
            .published
            .into_iter()
            .find(|c| c.assignment.as_ref() == Some(&a.id))
            .ok_or_else(|| Error::InvalidState("执行已被替换".into()))?;
        let cwd = self.assignment_cwd(a)?;
        let message = decision::commit_message(&task.id, a, &card, report, &name(&state)?);
        let before = git::run_ok(&cwd, &["rev-parse", "HEAD"]).await;
        let data = json!({"task":task.id,"assignment":a.id,"session":a.session,"generation":generation,
            "card":card.card.key,"version":card.version,"branch":a.branch,"before":before.as_ref().ok().map(|s|s.trim()),
            "message":message,"report":report,"state":state});
        let intent = self.intent("auto_commit", data)?;
        let result = async {
            before?;
            if a.branch.as_deref() != Some(git::current_branch(&cwd).await?.as_str()) {
                return Err(Error::InvalidState("成员工作树分支发生变化".into()));
            }
            worktree::auto_commit(&cwd, &message).await
        }
        .await;
        match result {
            Ok(sha) => Ok((intent, sha)),
            Err(error) => {
                let reason = format!("自动提交失败，已保留报告与工作树。{error}");
                self.mutate(self.event(&Caller::System,task,Some(a.id.clone()),EK::AssignmentStateChanged,
                    json!({"state":"interrupted","reason":reason,"report":report})),|tx|{
                    if tx.execute("UPDATE assignments SET state='interrupted',ended_at=?,wait_reason=?,report=? WHERE id=? AND state='running' AND session_id=?",
                        params![chrono::Utc::now().to_rfc3339(),reason,serde_json::to_string(report)?,id(a.id.as_str(),"a_")?,a.session.as_ref().map(|s|id(s.as_str(),"s_")).transpose()?])?!=1 {
                        return Err(Error::InvalidState("提交期间执行已变化".into()));
                    }
                    Ok(())
                })?;
                self.release_lease(a)?;
                self.commit_notice(task, &a.id, intent, &reason)?;
                if let Some(s) = &a.session
                    && self.host.is_running(s)
                {
                    self.host.stop(s).await?;
                }
                Err(error)
            }
        }
    }

    fn commit_notice(
        &self,
        task: &TaskInfo,
        aid: &AssignmentId,
        intent: i64,
        reason: &str,
    ) -> Result<()> {
        if !self
            .router
            .attention
            .open_items()?
            .iter()
            .any(|i| i.payload["commit_intent"] == intent)
        {
            self.task_attention(
                task,
                AK::TaskWaiting,
                reason,
                json!({"assignment":aid,"commit_intent":intent}),
                &[("confirm_commit", "已手动核对，按原报告结算")],
            )?;
        }
        Ok(())
    }

    pub(super) async fn confirm_commit(&self, intent: i64) -> Result<()> {
        let _launch = self.launching.lock().await;
        let data: Value = self.store.conn().query_row(
            "SELECT data FROM intents WHERE id=? AND kind='auto_commit'",
            [intent],
            |r| db::decode(r.get(0)?),
        )?;
        let task: TaskId = serde_json::from_value(data["task"].clone())?;
        if !self
            .check_commit(&self.task_info(&task)?, intent, &data, true)
            .await?
        {
            return Err(Error::InvalidState(
                "无法核对该提交，请检查成员工作树和当前卡片".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn check_commit(
        &self,
        task: &TaskInfo,
        intent: i64,
        data: &Value,
        manual: bool,
    ) -> Result<bool> {
        let aid: AssignmentId = serde_json::from_value(data["assignment"].clone())?;
        let a = self.assignment_info(&aid)?;
        let card = self
            .board_plan(&task.id)?
            .published
            .into_iter()
            .find(|c| c.assignment.as_ref() == Some(&aid));
        let current = card.as_ref().is_some_and(|c| {
            data.get("version")
                .is_none_or(|v| v == c.version && data["card"] == c.card.key)
        });
        if !current
            || task.state.is_terminal()
            || !matches!(
                a.state,
                AS::Running | AS::Waiting | AS::Blocked | AS::Interrupted
            )
        {
            if manual {
                return Err(Error::InvalidState("提交意图已失效".into()));
            }
            return Ok(true);
        }
        let report: ReportParams = serde_json::from_value(data["report"].clone())?;
        let state: AS = serde_json::from_value(data["state"].clone())?;
        if !matches!(
            (state, &report.status),
            (AS::Done, ReportStatus::Done) | (AS::Failed, ReportStatus::Failed)
        ) || report.request_id != a.request
            || a.task != task.id
        {
            return Err(Error::InvalidState("待核对报告与分派不匹配".into()));
        }
        let proof = async {
            let cwd = self.assignment_cwd(&a)?;
            if a.branch.as_deref() != Some(git::current_branch(&cwd).await?.as_str())
                || !git::is_clean(&cwd).await?
            {
                return Err(Error::InvalidState("工作树尚有改动或分支已变化".into()));
            }
            if let Some(req) = &a.request
                && !matches!(
                    super::capabilities::request_on(&self.store.conn(), req)?.state,
                    CapabilityRequestState::Assigned | CapabilityRequestState::Interrupted
                )
            {
                return Err(Error::InvalidState("协助请求已结束".into()));
            }
            let log = git::run_ok(&cwd, &["log", "-1", "--format=%H%x00%P%x00%B"]).await?;
            let mut fields = log.splitn(3, '\0');
            let commit = fields.next().unwrap_or_default();
            let parent = fields.next().unwrap_or_default();
            let message = fields.next().unwrap_or_default();
            let expected = decision::commit_message(
                &task.id,
                &a,
                card.as_ref()
                    .ok_or_else(|| Error::InvalidState("提交来源已失效".into()))?,
                &report,
                &name(&state)?,
            );
            if !manual
                && !(data.get("version").is_some()
                    && expected == message.trim_end()
                    && a.session.as_ref().is_some_and(|s| {
                        data["session"] == s.as_str()
                            && data["generation"]
                                .as_i64()
                                .is_some_and(|g| self.router.is_current_generation(s, g))
                    })
                    && data["branch"] == json!(a.branch)
                    && data["before"] == parent
                    && data["message"] == message.trim_end())
            {
                return Err(Error::InvalidState("无法确认 Git 提交归属".into()));
            }
            Ok((data["before"] != commit).then(|| commit.to_owned()))
        }
        .await;
        let commit = match proof {
            Ok(hash) => hash,
            Err(e) if manual => return Err(e),
            Err(e) => {
                self.commit_notice(
                    task,
                    &aid,
                    intent,
                    &format!("请核对原报告和提交，重启不会代为提交。{e}"),
                )?;
                return Ok(false);
            }
        };
        let seq = id(aid.as_str(), "a_")?;
        self.mutate(self.event(&Caller::System,task,Some(aid.clone()),EK::AssignmentReported,
            json!({"report":report,"state":state,"commit":commit,"recovered":true,"manual":manual,"generation":data["generation"]})),|tx|{
            if tx.execute("UPDATE assignments SET report=?,state=?,commit_sha=?,ended_at=?,wait_reason=NULL WHERE id=? AND state=? AND EXISTS(SELECT 1 FROM board_cards WHERE current=1 AND assignment_id=assignments.id) AND EXISTS(SELECT 1 FROM intents WHERE id=?)",
                params![serde_json::to_string(&report)?,name(&state)?,commit,chrono::Utc::now().to_rfc3339(),seq,name(&a.state)?,intent])?!=1 {
                return Err(Error::InvalidState("待确认分派已变化".into()));
            }
            tx.execute("DELETE FROM intents WHERE id=?",[intent])?;
            if state==AS::Done {
                tx.execute("UPDATE task_boards SET hold=manual_hold,reason=manual_reason,revision=revision+1 WHERE task_id=? AND hold='interrupted' AND NOT EXISTS(SELECT 1 FROM current_interruptions i WHERE i.task_id=task_boards.task_id)",[id(task.id.as_str(),"t_")?])?;
            }
            Ok(())
        })?;
        Ok(true)
    }
}
