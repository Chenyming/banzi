//! 从 SQLite 的同一个一致性视图生成任务入口和离线档案。文件失败不回滚已生效的操作。
use super::{db::id, *};
use crate::{
    Error,
    records::redact,
    workspace::{
        archive::{self, Files, Manifest},
        shared, worktree,
    },
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;

/// 历史职责只取自当时的业务事件。档案重建不再依赖当前配置，也不从历史恢复任何授权。
pub(super) fn roster(config: &crate::config::Config, team: &crate::config::TeamConfig) -> Value {
    Value::Array(
        team.members.iter().filter(|member| member.role.is_none())
            .map(|member| json!({"id":member.id, "description":config.global.description_of(member)}))
            .collect()
    )
}

struct Material {
    revision: i64,
    previous: Manifest,
    interrupted: Manifest,
    snapshot: Value,
    events: Vec<Value>,
    conversations: BTreeMap<String, Vec<Value>>,
    boundaries: HashSet<(String, i64)>,
    logs: Files,
}

fn snapshot(conn: &Connection, dirs: &Dirs, task: &TaskId, recheck: bool) -> Result<Material> {
    let tid = id(task.as_str(), "t_")?;
    let info = db::task_on(conn, dirs, task)?;
    let (revision, previous, interrupted, writing): (i64, Manifest, Manifest, bool) = conn
        .query_row(
            "SELECT revision,manifest,planned,writing FROM task_archives WHERE task_id=?",
            [tid],
            |r| {
                Ok((
                    r.get(0)?,
                    db::decode(r.get(1)?)?,
                    db::decode(r.get(2)?)?,
                    r.get(3)?,
                ))
            },
        )?;
    if !recheck && (writing || info.archive.error.is_some()) {
        return Err(Error::InvalidState("档案写入中断，请显式核对".into()));
    }
    let (prompt, template): (String, Option<String>) =
        conn.query_row("SELECT prompt,template FROM tasks WHERE id=?", [tid], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let assignments = conn
        .prepare("SELECT id FROM assignments WHERE task_id=? ORDER BY id")?
        .query_map([tid], |r| r.get::<_, i64>(0))?
        .map(|n| db::assignment_on(conn, &AssignmentId::from_seq(n?)))
        .collect::<Result<Vec<_>>>()?;
    let delegations = conn
        .prepare("SELECT * FROM delegation_status WHERE task_id=? ORDER BY id")?
        .query_map([tid], delegation::read_request)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let sessions=conn.prepare("SELECT id,cycle,member,role,title,created_at,closed_at,last_seq FROM sessions WHERE task_id=? ORDER BY id")?
        .query_map([tid],|r| Ok(json!({"session_id":SessionId::from_seq(r.get(0)?),"cycle":r.get::<_,u32>(1)?,
            "member":r.get::<_,String>(2)?,"role":r.get::<_,String>(3)?,"title":r.get::<_,Option<String>>(4)?,
            "created_at":r.get::<_,String>(5)?,"closed_at":r.get::<_,Option<String>>(6)?,"last_seq":r.get::<_,i64>(7)?})))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut boundaries = HashSet::new();
    let mut events=conn.prepare("SELECT seq,ts,kind,actor,assignment_id,session_id,data,cycle FROM events WHERE task_id=? ORDER BY seq")?
        .query_map([tid],|r|Ok(json!({"seq":r.get::<_,i64>(0)?,"ts":r.get::<_,String>(1)?,
            "kind":r.get::<_,String>(2)?,"actor":r.get::<_,String>(3)?,"task":task,
            "assignment":r.get::<_,Option<i64>>(4)?.map(AssignmentId::from_seq),
            "session":r.get::<_,Option<i64>>(5)?.map(SessionId::from_seq),
            "data":db::decode::<Value>(r.get(6)?)?,"cycle":r.get::<_,u32>(7)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut conversations = BTreeMap::<String, Vec<Value>>::new();
    let mut cursors = BTreeMap::new();
    let mut query=conn.prepare("SELECT s.member,o.session_id,o.seq,e.event,o.boundary OR (s.closed_at IS NOT NULL AND s.last_seq=o.seq) FROM archive_order o
        JOIN sessions s ON s.id=o.session_id AND s.task_id=o.task_id
        JOIN session_events e ON e.session_id=o.session_id AND e.seq=o.seq WHERE o.task_id=? ORDER BY o.id")?;
    let mut rows = query.query([tid])?;
    while let Some(row) = rows.next()? {
        let member: String = row.get(0)?;
        let session = SessionId::from_seq(row.get(1)?).to_string();
        let seq: i64 = row.get(2)?;
        if row.get::<_, bool>(4)? {
            boundaries.insert((session.clone(), seq));
        }
        let mut value: Value = serde_json::from_str(
            row.get_ref(3)?
                .as_str()
                .map_err(|_| Error::InvalidState("会话事件不是文本".into()))?,
        )?;
        let cursor = cursors.entry(session.clone()).or_insert(0i64);
        if seq != *cursor + 1 || value["session"] != session || value["seq"] != seq {
            return Err(Error::InvalidState(format!(
                "会话 {session} 的事件序号不连续，请核对"
            )));
        }
        *cursor = seq;
        if let Some(obj) = value.as_object_mut() {
            obj.remove("session");
            obj.insert("session_id".into(), session.into());
        }
        conversations.entry(member).or_default().push(value);
    }
    if sessions.iter().any(|s| {
        cursors
            .get(s["session_id"].as_str().unwrap_or_default())
            .copied()
            .unwrap_or(0)
            != s["last_seq"].as_i64().unwrap_or(-1)
    }) {
        return Err(Error::InvalidState("会话事件缺失，不能确认对话档案".into()));
    }
    let logs=conn.prepare("SELECT id,checked_output FROM tool_requests WHERE task_id=? AND checked_output IS NOT NULL ORDER BY id")?
        .query_map([tid], |r|Ok((format!(".banzi/tools/r_{}.log",r.get::<_,i64>(0)?),r.get::<_,String>(1)?.into_bytes())))?
        .collect::<rusqlite::Result<Files>>()?;
    let mut snapshot = serde_json::to_value(&info)?;
    if let Some(map) = snapshot.as_object_mut() {
        for key in ["archive", "task_dir", "recovery_available"] {
            map.remove(key);
        }
    }
    snapshot["schema_version"] = json!(1);
    snapshot["workspace"] = json!({"mode":"independent","branch":crate::paths::task_branch(task)});
    snapshot["members"] = events
        .iter()
        .rev()
        .find(|e| {
            matches!(
                e["kind"].as_str(),
                Some("task_created" | "task_state_changed" | "config_changed")
            ) && e["data"]["members"].is_array()
        })
        .map(|e| e["data"]["members"].clone())
        .ok_or_else(|| Error::InvalidState("任务档案缺少成员记录，请核对创建事件".into()))?;
    snapshot["prompt"] = json!(prompt);
    snapshot["template"] = json!(template);
    snapshot["requirements"] = json!(reopen::requirements_on(conn, tid)?);
    snapshot["completion_history"] = json!(reopen::completions_on(conn, tid)?);
    snapshot["board"] = json!(board::read_plan(conn, tid)?);
    snapshot["deliverables"] = json!(
        assignments
            .iter()
            .filter_map(|a| a.report.as_ref())
            .flat_map(|r| &r.artifacts)
            .collect::<Vec<_>>()
    );
    snapshot["assignments"] = json!(assignments);
    snapshot["delegations"] = json!(delegations);
    snapshot["sessions"] = json!(sessions);
    snapshot["last_event_seq"] = events.last().map(|e| e["seq"].clone()).unwrap_or(json!(0));
    snapshot["publications"] = json!(
        events
            .iter()
            .filter(|e| e["kind"] == "outcome_published")
            .map(|e| &e["data"])
            .collect::<Vec<_>>()
    );
    snapshot["memory_events"] = json!(
        events
            .iter()
            .filter(|e| e["kind"].as_str().is_some_and(|s| s.starts_with("memory_")))
            .map(|e| {
                let proposal = if e["kind"] == "memory_proposed" {
                    &e["data"]["id"]
                } else {
                    &e["data"]["proposal"]
                };
                json!({"seq":e["seq"], "cycle":e["cycle"], "kind":e["kind"],
                    "proposal":proposal, "accept":e["data"]["accept"]})
            })
            .collect::<Vec<_>>()
    );
    events.shrink_to_fit();
    Ok(Material {
        revision,
        previous,
        interrupted,
        snapshot,
        events,
        conversations,
        boundaries,
        logs,
    })
}

fn entry(s: &Value) -> String {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let mut doc = format!(
        "<!-- banzi:task={} -->\n# {}\n\n## 任务信息\n任务 {} · 项目组 {} · 分支 {}\n\n第 {} 次工作 · {} · 驱动 {} · 创建于 {}\n\n## 原始需求\n{}\n\n## 补充需求与验收标准\n",
        text(&s["id"]),
        text(&s["title"]),
        text(&s["id"]),
        text(&s["team"]),
        text(&s["workspace"]["branch"]),
        s["cycle"],
        text(&s["state"]),
        text(&s["driver"]),
        text(&s["created_at"]),
        text(&s["prompt"])
    );
    for item in s["requirements"].as_array().into_iter().flatten() {
        let _ = writeln!(
            doc,
            "- 第 {} 次工作 · {} {}",
            item["cycle"],
            text(&item["text"]),
            text(&item["done_criteria"])
        );
    }
    doc.push_str("\n## 成员与分工\n- superagent 负责协调和核对材料，无私有工作目录。\n");
    for m in s["members"].as_array().into_iter().flatten() {
        let _ = writeln!(
            doc,
            "- {} · homes/{}/ · {}",
            text(&m["id"]),
            text(&m["id"]),
            text(&m["description"])
        );
    }
    let _ = writeln!(doc, "\n## 目录规则\n{}\n\n## 看板", shared::task_rules());
    if s["board"]["paused"] == true {
        doc.push_str("看板已暂停，单独放行的卡片仍可执行。\n");
    }
    for a in s["assignments"].as_array().into_iter().flatten() {
        let _ = write!(
            doc,
            "- 第 {} 次工作 · {} · {} · {} · {}",
            a["cycle"],
            text(&a["id"]),
            text(&a["member"]),
            text(&a["state"]),
            text(&a["brief"])
        );
        if let Some(criteria) = a["done_criteria"].as_str().filter(|s| !s.is_empty()) {
            let _ = write!(doc, " · 完成标准 {criteria}");
        }
        doc.push('\n');
    }
    // 待分派的协作请求还没有 assignment。派出后只引用实际分派，不复用已被改写的原说明。
    for request in s["delegations"].as_array().into_iter().flatten() {
        let _ = write!(
            doc,
            "- 第 {} 次工作 · {} · 来自 {} · ",
            request["cycle"],
            text(&request["id"]),
            text(&request["requester"])
        );
        if let Some(a) = request["assignment"].as_str() {
            let _ = write!(doc, "已关联 {a}");
        } else if request["state"] == "pending" {
            let _ = write!(doc, "待分派 · {}", text(&request["envelope"]["brief"]));
        } else {
            doc.push_str(&text(&request["state"]));
        }
        for file in request["envelope"]["refs"].as_array().into_iter().flatten() {
            let _ = write!(doc, " · {}", text(file));
        }
        doc.push('\n');
    }
    doc.push_str("\n## 交付成果（当前内容）\n");
    for file in s["deliverables"].as_array().into_iter().flatten() {
        let _ = writeln!(doc, "- {}", text(file));
    }
    doc.push_str("\n## 任务总结\n");
    for item in s["completion_history"].as_array().into_iter().flatten() {
        let _ = writeln!(
            doc,
            "- 第 {} 次工作 · {} · {}",
            item["cycle"],
            text(&item["ended_at"]),
            text(&item["summary"])
        );
    }
    if s["state"] != "done" {
        let _ = writeln!(
            doc,
            "{}",
            s["summary"].as_str().unwrap_or("本轮尚无最终结论。")
        );
    }
    doc
}

fn lines(rows: &[Value]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for row in rows {
        serde_json::to_writer(&mut bytes, row)?;
        bytes.push(b'\n');
    }
    Ok(bytes)
}

impl Orchestrator {
    /// 只更新仍在工作的任务。配置文件在 daemon 停止期间也可能变化。
    pub(super) fn refresh_rosters(&self) -> Result<()> {
        use crate::store::events::{Actor, BusinessEvent, EventKind};
        let config = self.config.current();
        let mut changed = Vec::new();
        {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let active = tx.prepare(
                "SELECT t.id,t.team,t.cycle,(
                    SELECT json_extract(data,'$.members') FROM events
                    WHERE task_id=t.id AND kind IN ('task_created','task_state_changed','config_changed')
                      AND json_type(data,'$.members')='array' ORDER BY seq DESC LIMIT 1)
                 FROM tasks t WHERE t.workspace_mode='independent' AND t.ended_at IS NULL
                   AND NOT EXISTS(SELECT 1 FROM intents WHERE kind='task_dir' AND json_extract(data,'$.task')='t_'||t.id)"
            )?.query_map([], |row| Ok((
                TaskId::from_seq(row.get(0)?), TeamId::from(row.get::<_,String>(1)?),
                row.get::<_,u32>(2)?, row.get::<_, Option<String>>(3)?
            )))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let mut pushes = Vec::new();
            for (task, team, cycle, previous) in active {
                let Ok(settings) = config.team(&team) else {
                    continue;
                };
                let members = roster(&config, settings);
                if previous
                    .as_deref()
                    .map(serde_json::from_str::<Value>)
                    .transpose()?
                    .as_ref()
                    == Some(&members)
                {
                    continue;
                }
                let mut event = BusinessEvent::new(EventKind::ConfigChanged, Actor::System);
                event.task = Some(task.clone());
                event.team = Some(team);
                event.data = json!({"cycle":cycle,"members":members});
                let seq = Store::append_event_on(&tx, &event)?;
                pushes.push(crate::router::Push::TaskUpdated {
                    task: task.clone(),
                    seq,
                });
                changed.push(task);
            }
            self.router.commit_with_pushes(tx, pushes)?;
        }
        for task in changed {
            self.archive_changed(&task);
        }
        Ok(())
    }

    pub(super) fn archive_changed(&self, task: &TaskId) {
        if let Err(error) = self.refresh_archive(task) {
            tracing::warn!(%task,%error,"档案待核对，保留已生效的数据库操作");
        }
    }

    pub(super) fn refresh_archive(&self, task: &TaskId) -> Result<()> {
        self.project_archive(task, false)
    }

    pub fn check_archive(&self, caller: Caller, task: TaskId) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let _workspace = self
            .workspace_ops
            .try_lock()
            .map_err(|_| Error::InvalidState("请等待工作区操作完成后再核对档案".into()))?;
        self.project_archive(&task, true)?;
        self.store.conn().execute(
            "DELETE FROM intents WHERE kind='task_dir' AND json_extract(data,'$.task')=?",
            [task.as_str()],
        )?;
        if let Err(error) = self.check_publication(&caller, &task) {
            self.archive_error(&task, &error.to_string())?;
            return Err(error);
        }
        self.task_info(&task)
    }

    pub(super) fn archive_error(&self, task: &TaskId, message: &str) -> Result<()> {
        self.store.conn().execute(
            "UPDATE task_archives SET error=? WHERE task_id=?",
            params![message, id(task.as_str(), "t_")?],
        )?;
        self.archive_notice(task)
    }

    pub(super) fn verify_archive(&self, task: &TaskInfo) -> Result<Manifest> {
        let _guard = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = worktree::task_root(&self.dirs, &task.team, &task.id)?;
        let manifest:Manifest=self.store.conn().query_row("SELECT manifest FROM task_archives WHERE task_id=? AND NOT writing AND error IS NULL",
            [id(task.id.as_str(),"t_")?], |r|db::decode(r.get(0)?)).map_err(|_|Error::InvalidState("档案待核对，请先检查档案".into()))?;
        let result = archive::verify(&self.dirs, &root, &manifest);
        if let Err(error) = &result {
            self.archive_error(&task.id, &error.to_string())?;
        }
        result.map(|_| manifest)
    }

    fn archive_notice(&self, task: &TaskId) -> Result<()> {
        self.router.push(crate::router::Push::TaskUpdated {
            task: task.clone(),
            seq: self.store.last_event_seq()?,
        });
        Ok(())
    }

    /// 会话增量和审批可能没有同一时刻的编排事件。只消费新的版本，不重试写入失败的档案。
    pub(crate) fn flush_archives(&self) -> Result<()> {
        let tasks = self
            .store
            .conn()
            .prepare(
                "SELECT task_id FROM task_archives WHERE revision<>saved
            AND NOT writing AND error IS NULL AND NOT EXISTS(SELECT 1 FROM intents
              WHERE kind='task_dir' AND json_extract(data,'$.task')='t_'||task_id)",
            )?
            .query_map([], |r| r.get::<_, i64>(0).map(TaskId::from_seq))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for task in tasks {
            self.archive_changed(&task);
        }
        Ok(())
    }

    fn project_archive(&self, task: &TaskId, recheck: bool) -> Result<()> {
        let _guard = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tid = id(task.as_str(), "t_")?;
        let info = self.task_info(task)?;
        if info.workspace_mode != "independent" {
            if recheck {
                return Err(Error::InvalidState("旧工作树请先迁移".into()));
            }
            return Ok(());
        }
        if !recheck && !info.archive.pending {
            return Ok(());
        }
        if !recheck && let Some(error) = info.archive.error {
            return Err(Error::InvalidState(error));
        }
        let result = self.write_archive(&info, tid, recheck);
        if let Err(error) = &result {
            self.store.conn().execute(
                "UPDATE task_archives SET error=?,writing=0 WHERE task_id=?",
                params![error.to_string(), tid],
            )?;
        }
        self.archive_notice(task)?;
        result
    }

    fn write_archive(&self, info: &TaskInfo, tid: i64, recheck: bool) -> Result<()> {
        let root = worktree::task_root(&self.dirs, &info.team, &info.id)?;
        let mut data = snapshot(&self.store.conn(), &self.dirs, &info.id, recheck)?;
        let mut files = data.logs;
        let mut pending = false;
        let mut warning = files
            .values()
            .any(|text| text.starts_with(redact::MASK.as_bytes()));
        for (member, rows) in data.conversations {
            let output = redact::conversation(rows, &data.boundaries)?;
            pending |= output.pending;
            warning |= output.warning;
            for row in &output.rows {
                if let Some(s) = data.snapshot["sessions"]
                    .as_array_mut()
                    .and_then(|sessions| {
                        sessions
                            .iter_mut()
                            .find(|s| s["session_id"] == row["session_id"])
                    })
                {
                    s["archive_seq"] = row["seq"].clone();
                }
            }
            files.insert(
                format!(".banzi/conversations/{member}.ndjson"),
                lines(&output.rows)?,
            );
        }
        warning |= redact::fields(&mut data.snapshot);
        for e in &mut data.events {
            warning |= redact::fields(e);
        }
        files.insert(".banzi/events.ndjson".into(), lines(&data.events)?);
        files.insert("AGENTS.md".into(), entry(&data.snapshot).into_bytes());
        let mut body = serde_json::to_vec_pretty(&data.snapshot)?;
        body.push(b'\n');
        files.insert(".banzi/task.json".into(), body);
        if files
            .values()
            .any(|bytes| redact::sensitive(&String::from_utf8_lossy(bytes)))
        {
            return Err(Error::Denied(
                "档案完整内容复核发现疑似凭据，暂停写入".into(),
            ));
        }
        let manifest = serde_json::to_string(&archive::manifest(&files))?;
        archive::save(
            &self.dirs,
            &root,
            &files,
            &data.previous,
            &data.interrupted,
            recheck,
            |verified| {
                // 所有旧字节验证后再替换中断计划。如果补写再次中断，仍可识别混合版本。
                self.store.conn().execute(
                    "UPDATE task_archives SET writing=1,manifest=?,planned=? WHERE task_id=?",
                    params![serde_json::to_string(verified)?, manifest, tid],
                )?;
                Ok(())
            },
        )?;
        self.store.conn().execute("UPDATE task_archives SET manifest=?,planned='{}',writing=0,saved=?,error=NULL,warning=?,pending=? WHERE task_id=?",
            params![manifest,data.revision,warning.then_some("部分敏感、跨轮、超限或不完整的输出已脱敏"),pending,tid])?;
        Ok(())
    }
}
